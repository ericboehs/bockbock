#![allow(dead_code)]
use serde_json::Value;
use std::{
    fs::{self, File, Permissions},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Output, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    thread::sleep,
    time::{Duration, Instant},
};

pub const BIN: &str = env!("CARGO_BIN_EXE_bock");
static NEXT: AtomicUsize = AtomicUsize::new(0);
fn next() -> usize {
    NEXT.fetch_add(1, Ordering::Relaxed)
}

pub fn until(ok: impl FnMut() -> bool) {
    until_named("condition", ok)
}
pub fn until_named(name: &str, mut ok: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ok() {
        assert!(
            start.elapsed() < Duration::from_secs(60),
            "timed out after one minute waiting for {name}"
        );
        sleep(Duration::from_millis(20));
    }
}
pub fn private(path: &Path, mode: u32) {
    fs::set_permissions(path, Permissions::from_mode(mode)).unwrap()
}
pub fn write(path: &Path, data: &str) {
    fs::write(path, data).unwrap();
    private(path, 0o600)
}
// Only the two relays belong to ssh's group. A disconnect closes both pipes
// without signalling the peer or a keeper that hasn't detached yet.
pub fn ssh_peer(far: &Home) {
    write(
        &far.root.join("peer"),
        r#"use strict;
use warnings;
defined(my $recv = open(my $from, '-|')) or die $!;
if ($recv) {
    open STDIN, '<&', $from or die $!;
    exec 'cat' or die $!;
}
defined(my $send = open(my $to, '|-')) or die $!;
if ($send) {
    open STDOUT, '>&', $to or die $!;
    exec 'cat' or die $!;
}
setpgrp or die $!;
defined(my $peer = fork) or die $!;
if (!$peer) {
    open my $ids, '>>', "$ENV{FAR}/peers" or die $!;
    print $ids "$$\n";
    close $ids;
    exec @ARGV or die $!;
}
close STDIN;
close STDOUT;
close STDERR;
# Even a stopped peer must go on fixture teardown. As group leader we
# pin this number; never signal a group looked up from a stale pid file.
$SIG{ALRM} = sub {
    kill 'KILL', -$$ unless -d $ENV{FAR};
    alarm 1;
};
alarm 1;
while (waitpid($peer, 0) < 0 && $!{EINTR}) {}
"#,
    );
}
pub fn signal(pid: i32, sig: i32) {
    assert!(pid > 1);
    // SAFETY: positive child PID from our own handle or isolated queue.
    assert_eq!(unsafe { libc::kill(pid, sig) }, 0);
}
pub fn live(pid: i32) -> bool {
    let out = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    let state = String::from_utf8_lossy(&out.stdout);
    if !out.status.success() {
        assert_eq!(out.status.code(), Some(1), "{out:?}");
        assert!(out.stderr.is_empty() && state.is_empty(), "{out:?}");
        return false;
    }
    assert!(!state.trim().is_empty());
    !state.trim().starts_with('Z')
}

pub struct Home {
    pub root: PathBuf,
    pub state: PathBuf,
}
impl Home {
    pub fn new() -> Self {
        let root = std::env::temp_dir().join(format!("bock-{}-{}", std::process::id(), next()));
        fs::create_dir(&root).unwrap();
        let state = root.join("state");
        fs::create_dir(&state).unwrap();
        private(&state, 0o700);
        let h = Self { root, state };
        h.room(6, 8);
        h
    }
    pub fn room(&self, cpu: u32, mem: u32) {
        let temp = self.root.join("new-room");
        write(&temp, &format!("cpu={cpu}\nmem_gb={mem}\n"));
        private(&temp, 0o644);
        fs::rename(temp, self.state.join("room.toml")).unwrap();
    }
    pub fn cmd(&self) -> Command {
        let mut c = Command::new(BIN);
        let minute = self.root.join("minute");
        if minute.exists() {
            c.env("BOCK_TEST_MINUTE", minute);
        }
        c.current_dir(&self.root)
            .env("BOCK_HOME", &self.state)
            .env_remove("BOCK_JOB")
            .env_remove("BOCK_LABEL")
            .env("BOCK_TEST_FREE_GB", "1000")
            .env("BOCK_TEST_LOOK_MS", "40")
            .env("BOCK_TEST_LEASE_MS", "1600")
            .env("BOCK_TEST_PATIENCE_MS", "350")
            .env("BIN", BIN);
        c
    }
    pub fn call(&self, args: &[&str], code: i32) -> Output {
        let o = self.cmd().args(args).output().unwrap();
        assert_eq!(o.status.code(), Some(code), "{o:?}");
        o
    }
    pub fn status(&self) -> Value {
        serde_json::from_slice(&self.call(&["status", "--json"], 0).stdout).unwrap()
    }
    pub fn queue(&self) -> Value {
        fs::read(self.state.join("queue.json"))
            .map(|b| serde_json::from_slice(&b).unwrap())
            .unwrap_or(Value::Null)
    }
    pub fn find(&self, what: &str) -> Value {
        let mut job = Value::Null;
        until(|| {
            if let Some(e) = self.queue()["jobs"]
                .as_array()
                .and_then(|a| a.iter().find(|j| j["what"] == what))
            {
                job = e.clone();
                true
            } else {
                false
            }
        });
        job
    }
    pub fn spawn(&self, what: &str, opts: &[&str], script: &str) -> Run {
        let log = self.root.join(format!("stderr-{}", next()));
        let mut c = self.cmd();
        if what.starts_with("load-") {
            c.env("BOCK_TEST_LEASE_MS", "30000")
                .env("BOCK_TEST_LOOK_MS", "180");
        }
        let child = c
            .args(["run", "--what", what])
            .args(opts)
            .args(["--", "sh", "-c", script])
            .stderr(File::create(&log).unwrap())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        Run { child, log }
    }
    pub fn pid(&self, name: &str) -> i32 {
        let path = self.root.join(name);
        let read = || {
            fs::read_to_string(&path)
                .ok()
                .and_then(|s| s.trim().parse().ok())
        };
        until(|| read().is_some());
        read().unwrap()
    }
    pub fn empty(&self) -> bool {
        let s = self.status();
        ["running", "waiting"]
            .iter()
            .all(|k| s[k].as_array().unwrap().is_empty())
    }
}
impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

pub struct Stopped(pub i32);
impl Stopped {
    pub fn new(pid: i32) -> Self {
        signal(pid, libc::SIGSTOP);
        Self(pid)
    }
    pub fn kill(self) {
        signal(self.0, libc::SIGKILL);
        std::mem::forget(self);
    }
}
impl Drop for Stopped {
    fn drop(&mut self) {
        // SAFETY: resume only the test's stopped process.
        unsafe {
            libc::kill(self.0, libc::SIGCONT);
        }
    }
}

pub struct Run {
    pub child: Child,
    log: PathBuf,
}
impl Run {
    pub fn wait(&mut self) -> ExitStatus {
        until(|| self.child.try_wait().unwrap().is_some());
        self.child.wait().unwrap()
    }
    pub fn end(&mut self, code: i32) {
        let got = self.wait();
        let log = fs::read_to_string(&self.log).unwrap();
        assert_eq!(got.code(), Some(code), "{log}");
        let line = log.lines().last().unwrap();
        assert!(
            line.starts_with("bock: ") && line.ends_with(&format!("({code})")),
            "{line}"
        );
    }
}
impl Drop for Run {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            // SAFETY: our unreaped child cannot have its PID reused.
            unsafe {
                libc::kill(self.child.id() as i32, libc::SIGTERM);
            }
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(4) {
                if !matches!(self.child.try_wait(), Ok(None)) {
                    return;
                }
                sleep(Duration::from_millis(20));
            }
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}
