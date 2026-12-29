mod common;
use common::*;
use std::fs;

#[test]
fn dead_waiter_does_not_block_line() {
    let h = Home::new();
    let mut holder = h.spawn("holder", &["--alone"], "echo $$ > ready; exec sleep 120");
    h.pid("ready");
    let mut waiter = h.spawn("waiter", &["--now"], "exit 1");
    let job = h.find("waiter");
    let id = job["id"].as_str().unwrap();
    let dir = h.state.join("jobs").join(id);
    fs::create_dir(dir.join("result.tmp")).unwrap();
    h.call(&["cancel", id], 0);
    waiter.end(76);
    let mut next = h.spawn("next", &[], "exit 0");
    h.find("next");
    let status = h.status();
    assert_eq!(status["waiting"][0]["what"], "next");
    assert_eq!(
        status["waiting"][1]["why"],
        "keeper lost, cannot save result"
    );
    h.call(&["cancel", h.find("holder")["id"].as_str().unwrap()], 0);
    holder.end(143);
    next.end(0);
    assert_eq!(h.status()["waiting"][0]["id"], id);
    fs::remove_dir(dir.join("result.tmp")).unwrap();
    assert!(h.empty());
    assert!(dir.join("result.json").is_file());
}

#[cfg(target_os = "linux")]
#[test]
fn cancel_while_keeper_waits_for_lock() {
    let h = Home::new();
    let _holder = h.spawn("holder", &["--alone"], "echo $$ > ready; exec sleep 60");
    h.pid("ready");
    let mut waiting = h.spawn("waiting", &["--cpu", "4"], "touch ran");
    let job = h.find("waiting");
    let path = h.state.join("lock");
    let lock = fs::File::open(&path).unwrap();
    lock.lock().unwrap();
    // An open descriptor while we own the lock puts the keeper inside look().
    let fds = format!("/proc/{}/fd", job["keeper"]);
    until(|| {
        fs::read_dir(&fds)
            .unwrap()
            .flatten()
            .any(|fd| fs::read_link(fd.path()).is_ok_and(|target| target == path))
    });
    let dir = h.state.join("jobs").join(job["id"].as_str().unwrap());
    write(&dir.join("cancel"), "");
    // Without a fresh check this turn would reject the job with 2 instead.
    h.room(2, 8);
    drop(lock);
    waiting.end(143);
    assert!(!h.root.join("ran").exists());
}

use std::{
    io::{self, Read},
    os::fd::AsRawFd,
    process::Stdio,
    time::{Duration, Instant},
};

fn stalled(merged: bool) {
    let h = Home::new();
    let (mut reader, writer) = io::pipe().unwrap();
    let mut c = h.cmd();
    c.stdout(writer.try_clone().unwrap());
    if merged {
        c.stderr(writer.try_clone().unwrap());
    } else {
        c.stderr(Stdio::piped());
    }
    let mut child = c
        .args([
            "run",
            "--",
            "sh",
            "-c",
            "dd if=/dev/zero bs=1048576 count=2 2>/dev/null; echo $$ > ready; exec sleep 60",
        ])
        .spawn()
        .unwrap();
    drop(c);
    let pid = h.pid("ready");
    let mut fd = libc::pollfd {
        fd: writer.as_raw_fd(),
        events: libc::POLLOUT,
        revents: 0,
    };
    // SAFETY: writer stays open and fd describes one pollfd.
    until(|| unsafe { libc::poll(&mut fd, 1, 0) == 0 });
    drop(writer);
    let start = Instant::now();
    if merged {
        signal(child.id() as i32, libc::SIGINT);
        until(|| child.try_wait().unwrap().is_some() || start.elapsed() > Duration::from_secs(10));
    } else {
        let job = h.find("sh");
        let stopped = Stopped::new(job["keeper"].as_i64().unwrap() as i32);
        signal(job["guard"]["pid"].as_i64().unwrap() as i32, libc::SIGKILL);
        stopped.kill();
        // No status calls here: only the caller can recover the job.
        until(|| !live(pid) || start.elapsed() > Duration::from_secs(10));
    }
    let recovered = if merged {
        child.try_wait().unwrap().is_some()
    } else {
        !live(pid)
    };
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(recovered, "caller made no progress until pipe drained");
    assert_eq!(out.status.code(), Some(if merged { 143 } else { 76 }));
    if !merged {
        assert_eq!(bytes.len(), 2097152);
        assert!(out.stderr.ends_with(b"(76)\n"));
    }
    assert!(!live(pid));
}

#[test]
fn full_pipe_recovers_dead_supervisors() {
    stalled(false)
}

#[test]
fn full_merged_pipe_does_not_block_interrupt() {
    stalled(true)
}

#[test]
fn status_preserves_project_turns() {
    let h = Home::new();
    let _holder = h.spawn(
        "holder",
        &["--alone", "--project", "a\tb"],
        "echo $$ > ready; exec sleep 60",
    );
    h.pid("ready");
    let _old = h.spawn("old", &["--project", "a\tb"], "true");
    h.find("old");
    let _new = h.spawn("new", &["--project", "a b"], "true");
    h.find("new");
    let waiting = &h.status()["waiting"];
    assert_eq!(waiting[0]["what"], "new");
    assert_eq!(waiting[0]["why"], "a b: holder runs alone");
    assert_eq!(waiting[1]["why"], "waits for a b: new");
    let text = String::from_utf8(h.call(&["status"], 0).stdout).unwrap();
    assert!(
        text.lines()
            .any(|l| l.starts_with("NEXT") && l.contains("new"))
    );
    assert!(!text.contains('\t'));
}

#[test]
fn relative_gitdir_uses_worktree_root() {
    let h = Home::new();
    let side = h.root.join("shop/side");
    let sub = side.join("src");
    fs::create_dir_all(&sub).unwrap();
    std::os::unix::fs::symlink(&h.state, side.join("link")).unwrap();
    for prefix in ["..", "link/../.."] {
        write(
            &side.join(".git"),
            &format!("gitdir: {prefix}/.git/worktrees/side\n"),
        );
        let o = h
            .cmd()
            .current_dir(&sub)
            .args(["run", "--", "true"])
            .output()
            .unwrap();
        assert!(o.status.success(), "{o:?}");
    }
    let history = fs::read_to_string(h.state.join("history.jsonl")).unwrap();
    assert_eq!(history.lines().count(), 2);
    for line in history.lines() {
        let entry: serde_json::Value = serde_json::from_str(line).unwrap();
        assert_eq!(entry["job"]["project"], "shop");
    }
}
