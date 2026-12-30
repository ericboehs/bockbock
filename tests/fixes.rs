mod common;
use common::*;
use serde_json::json;
use std::{
    fs,
    io::Read,
    os::unix::{ffi::OsStrExt, fs::symlink, process::CommandExt},
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant, SystemTime},
};

#[test]
fn private_home_accepts_editor_files_not_links() {
    let h = Home::new();
    fs::write(h.state.join(".DS_Store"), "ignored").unwrap();
    symlink(&h.root, h.state.join(".swap")).unwrap();
    h.call(&["status"], 0);
    let room = h.state.join("room.toml");
    let other = h.root.join("other");
    fs::rename(&room, &other).unwrap();
    for link in [false, true] {
        if link {
            symlink(&other, &room).unwrap()
        } else {
            fs::hard_link(&other, &room).unwrap()
        }
        let o = h.call(&["status"], 2);
        assert!(String::from_utf8_lossy(&o.stderr).contains("room.toml"));
        fs::remove_file(&room).unwrap();
    }
}
#[test]
fn bad_room_preserves_waiters() {
    let h = Home::new();
    let mut a = h.spawn("a", &["--alone"], "echo $$ > ready; sleep 60");
    h.pid("ready");
    let mut b = h.spawn("b", &[], "touch ran");
    h.find("b");
    fs::write(h.state.join("room.toml"), "cpu =").unwrap();
    for args in [&["status"][..], &["run", "--", "true"]] {
        assert!(String::from_utf8_lossy(&h.call(args, 2).stderr).contains("room.toml"));
    }
    signal(a.child.id() as i32, libc::SIGTERM);
    a.end(143);
    b.end(0);
    assert!(h.root.join("ran").exists());
}
#[test]
fn nested_in_new_group() {
    if let Ok(id) = std::env::var("INNER_EXPECTED") {
        let o = Command::new(BIN)
            .args(["run", "--", "sh", "-c", "echo $BOCK_JOB"])
            .process_group(0)
            .output()
            .unwrap();
        assert_eq!(o.stdout.trim_ascii(), id.as_bytes());
        return;
    }
    let h = Home::new();
    let o = h
        .cmd()
        .env("TEST_EXE", std::env::current_exe().unwrap())
        .args([
            "run",
            "--alone",
            "--limit",
            "5s",
            "--",
            "sh",
            "-c",
            r#"INNER_EXPECTED=$BOCK_JOB exec "$TEST_EXE" --exact nested_in_new_group"#,
        ])
        .output()
        .unwrap();
    until(|| h.empty());
    assert!(o.status.success(), "{o:?}");
    assert_eq!(h.queue()["counter"], 2);
}
#[test]
fn stdout_for_information() {
    let h = Home::new();
    for flag in ["--help", "-h", "--version", "status"] {
        let o = h.call(&[flag], 0);
        assert!(o.stderr.is_empty() && !o.stdout.is_empty() && !o.stdout.starts_with(b"bock:"));
    }
}
#[test]
fn before_registration_is_usage_error() {
    let h = Home::new();
    h.call(&["cancel", "abcdef12"], 2);
    fs::remove_file(h.state.join("lock")).unwrap();
    fs::create_dir(h.state.join("lock")).unwrap();
    for args in [&["status"][..], &["cancel", "abc"], &["run", "--", "true"]] {
        h.call(args, 2);
    }
}

fn renewed(dir: &Path) -> SystemTime {
    fs::metadata(dir.join("lease")).unwrap().modified().unwrap()
}

fn shadow(h: &Home) -> (Home, Run, serde_json::Value) {
    let run = h.spawn("anchor", &[], "echo $$ > ready; exec sleep 60");
    h.pid("ready");
    let q = h.queue();
    let shadow = Home::new();
    shadow.call(&["status"], 0);
    let dir = shadow
        .state
        .join("jobs")
        .join(q["jobs"][0]["id"].as_str().unwrap());
    fs::create_dir(&dir).unwrap();
    private(&dir, 0o700);
    write(&dir.join("alive"), "");
    (shadow, run, q)
}
#[test]
fn earlier_boot_skips_matching_group() {
    let h = Home::new();
    let (other, _run, mut q) = shadow(&h);
    q["jobs"][0]["boot"] = json!("previous");
    write(&other.state.join("queue.json"), &q.to_string());
    assert!(other.empty());
    assert!(live(h.pid("ready")));
    let id = q["jobs"][0]["id"].as_str().unwrap();
    fs::remove_dir_all(other.state.join("jobs").join(id)).unwrap();
    write(&other.state.join("queue.json"), &q.to_string());
    assert!(other.empty(), "a deleted folder must not hold a place");
}
#[test]
fn interrupted_first_use_recovers() {
    let h = Home::new();
    let blocker = h.state.join("queue.tmp");
    fs::create_dir(&blocker).unwrap();
    h.call(&["status"], 2);
    fs::remove_dir(blocker).unwrap();
    h.call(&["status"], 0);
}
#[test]
fn full_nonblocking_output_is_no_cancel() {
    let h = Home::new();
    let (ours, theirs) = std::os::unix::net::UnixStream::pair().unwrap();
    theirs.set_nonblocking(true).unwrap();
    let mut c = h
        .cmd()
        .args(["run", "--", "sh", "-c"])
        .arg("dd if=/dev/zero bs=1048576 count=1 2>/dev/null; echo $$ > ready")
        .stdout(Stdio::from(std::os::fd::OwnedFd::from(theirs)))
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    h.pid("ready");
    let start = Instant::now();
    until(|| start.elapsed() > Duration::from_millis(500));
    let mut all = vec![];
    (&ours).read_to_end(&mut all).unwrap();
    assert_eq!(c.wait().unwrap().code(), Some(0));
    assert_eq!(all.len(), 1048576);
}
#[test]
fn wrong_start_is_not_signalled() {
    let h = Home::new();
    let (other, mut run, mut q) = shadow(&h);
    write(
        &other.state.join("room.toml"),
        "cpu=6\nmem_gb=8\n[things]\nsimulator=1",
    );
    q["version"] = json!(2);
    q["jobs"][0]["uses"] = json!({"simulator":1});
    q["jobs"][0]["warm"] = json!("shop-12345678");
    let group = q["jobs"][0]["guard"]["pid"].clone();
    for who in ["command", "guard"] {
        q["jobs"][0][who]["start"] = json!(0);
    }
    write(&other.state.join("queue.json"), &q.to_string());
    let status = other.status();
    assert_eq!(status["running"][0]["held"], true);
    let entry = &q["jobs"][0];
    assert_eq!(
        status["running"][0],
        json!({"id":entry["id"],"project":entry["project"],"what":"anchor","since":entry["since"],"cpu":3,"mem_gb":4,"priority":"normal","alone":false,"held":true,"group":group,"warm":"shop-12345678","uses":{"simulator":1}})
    );
    let mut next = other.spawn("next", &["--use", "simulator"], "test $BOCK_SIMULATOR = 1");
    other.find("next");
    assert!(
        other.status()["waiting"][0]["why"]
            .as_str()
            .unwrap()
            .contains("simulator")
    );
    let o = other.call(&["status"], 0);
    let text = String::from_utf8(o.stdout).unwrap();
    assert!(text.contains("HELD") && text.contains(&format!("group {group}")));
    assert!(live(h.pid("ready")));
    signal(run.child.id() as i32, libc::SIGTERM);
    run.end(143);
    next.end(0);
    until(|| other.empty());
}
#[test]
fn unread_pipe_renews_and_interrupts() {
    for interrupt in [false, true] {
        let h = Home::new();
        let script = r#"dd if=/dev/zero bs=1048576 count=2 2>/dev/null
            echo $$ > ready
            if test -n "$HOLD"; then sleep 60; else sleep 3; fi"#;
        let mut c = h
            .cmd()
            .args(["run", "--", "sh", "-c", script])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("HOLD", if interrupt { "yes" } else { "" })
            .spawn()
            .unwrap();
        h.pid("ready");
        let start = Instant::now();
        until(|| start.elapsed() > Duration::from_secs(2));
        if interrupt {
            signal(c.id() as i32, libc::SIGINT);
            let start = Instant::now();
            until(|| c.try_wait().unwrap().is_some() || start.elapsed() > Duration::from_secs(5));
            let exited = c.try_wait().unwrap().is_some();
            drop(c.stdout.take());
            assert_eq!(c.wait().unwrap().code(), Some(143));
            assert!(exited);
        } else {
            let o = c.wait_with_output().unwrap();
            assert_eq!(o.stdout.len(), 2097152);
            assert!(o.stdout.iter().all(|&b| b == 0));
            assert!(o.status.success(), "{:?}", o.stderr);
        }
    }
}
#[test]
fn ignored_hup_and_keeper_term() {
    let h = Home::new();
    let mut cmd = h.cmd();
    // SAFETY: only async-signal-safe changes in the fork child.
    unsafe {
        cmd.pre_exec(|| {
            libc::signal(libc::SIGHUP, libc::SIG_IGN);
            libc::signal(libc::SIGTERM, libc::SIG_IGN);
            Ok(())
        });
    }
    let mut c = cmd
        .args(["run", "--", "sh", "-c", "echo $$ > ready; sleep 60"])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    h.pid("ready");
    let job = h.find("sh");
    signal(c.id() as i32, libc::SIGHUP);
    let dir = h.state.join("jobs").join(job["id"].as_str().unwrap());
    let later = SystemTime::now() + Duration::from_millis(600);
    until(|| dir.join("cancel").exists() || renewed(&dir) > later);
    assert!(!dir.join("cancel").exists());
    signal(job["keeper"].as_i64().unwrap() as i32, libc::SIGTERM);
    until(|| c.try_wait().unwrap().is_some());
    assert_eq!(c.wait().unwrap().code(), Some(143));
}
#[test]
fn stopped_keeper_resumed_on_drop() {
    let h = Home::new();
    let mut r = h.spawn("stop", &[], "echo $$ > ready; sleep 60");
    h.pid("ready");
    let stopped = Stopped::new(h.find("stop")["keeper"].as_i64().unwrap() as i32);
    signal(r.child.id() as i32, libc::SIGTERM);
    drop(stopped);
    r.end(143);
}

#[test]
fn worktree_uses_main_project() {
    let h = Home::new();
    write(
        &h.root.join(".git"),
        "gitdir: /src/shop/.git/worktrees/side\n",
    );
    let _r = h.spawn("side", &[], "sleep 60");
    assert_eq!(h.find("side")["project"], "shop");
}
#[test]
fn inherited_pipe_closes_with_caller() {
    let h = Home::new();
    let mut cmd = h.cmd();
    // SAFETY: duplicate the new stdout pipe within this test's child only.
    unsafe {
        cmd.pre_exec(|| {
            if libc::dup2(1, 9) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut c = cmd
        .args(["run", "--", "sh", "-c", "echo $$ > ready; sleep 60"])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    h.pid("ready");
    c.kill().unwrap();
    c.wait().unwrap();
    assert_eq!(c.stdout.take().unwrap().read(&mut [0]).unwrap(), 0);
    let alive = live(h.pid("ready"));
    until(|| h.empty());
    assert!(alive);
}
#[test]
fn odd_room_rounds_down() {
    let h = Home::new();
    h.room(5, 1);
    assert_eq!(
        h.call(&["run", "--", "sh", "-c", "echo $BOCK_CPU $BOCK_MEM_GB"], 0)
            .stdout,
        b"2 1\n"
    );
}
#[test]
fn expire_abandoned_not_unknown_files() {
    let h = Home::new();
    h.call(&["status"], 0);
    for extra in [false, true] {
        let dir = h
            .state
            .join("jobs")
            .join(if extra { "abcdef12" } else { "abcdef13" });
        fs::create_dir(&dir).unwrap();
        private(&dir, 0o700);
        write(&dir.join("request.json"), "{}");
        if extra {
            write(&dir.join("unrelated"), "keep");
        }
        fs::File::open(&dir)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(90000))
            .unwrap();
        h.call(&["status"], 0);
        assert!(!dir.join("request.json").exists());
        assert_eq!(dir.exists(), extra);
        assert_eq!(dir.join("unrelated").exists(), extra);
    }
}
#[test]
fn reject_bad_paths_and_arguments() {
    let h = Home::new();
    let bad = std::ffi::OsStr::from_bytes(b"bad\xff");
    #[cfg(target_os = "linux")]
    let dir = {
        let dir = h.root.join(bad);
        fs::create_dir(&dir).unwrap();
        dir
    };
    for cmd in [
        h.cmd().arg("run").arg(bad),
        #[cfg(target_os = "linux")]
        h.cmd().current_dir(&dir).args(["run", "--", "true"]),
        h.cmd().env("BOCK_HOME", "relative").arg("status"),
    ] {
        let o = cmd.output().unwrap();
        assert_eq!(o.status.code(), Some(2));
        assert!(o.stderr.starts_with(b"bock: "));
    }
}
#[test]
fn active_prefix_wins() {
    let h = Home::new();
    let mut r = h.spawn("live", &[], "echo $$ > ready; sleep 60");
    h.pid("ready");
    let job = h.find("live");
    let id = job["id"].as_str().unwrap();
    let old = format!("{}{}", &id[..7], if id.ends_with('0') { 1 } else { 0 });
    let dir = h.state.join("jobs").join(&old);
    fs::create_dir(&dir).unwrap();
    private(&dir, 0o700);
    write(&dir.join("result.json"), "{}");
    h.call(&["cancel", &id[..7]], 0);
    r.end(143);
    assert!(String::from_utf8_lossy(&h.call(&["cancel", id], 0).stderr).contains("already over"));
}
#[test]
fn readable_sanitized_status() {
    let h = Home::new();
    assert!(
        String::from_utf8_lossy(&h.call(&["status"], 0).stdout)
            .contains("Nothing runs, nothing waits.")
    );
    let _a = h.spawn(
        "a\nrun",
        &["--alone", "--project", "sh\top"],
        "echo $$ > ready; sleep 60",
    );
    h.pid("ready");
    let _b = h.spawn("b", &[], "true");
    h.find("b");
    let _c = h.spawn("c", &[], "true");
    h.find("c");
    let text = String::from_utf8(h.call(&["status"], 0).stdout).unwrap();
    for expected in [
        "RUNS",
        "NEXT",
        "WAITS",
        "3 of 6 processors",
        "sh op",
        "a run",
        "waits for",
    ] {
        assert!(text.contains(expected), "{text}");
    }
    assert_eq!(h.status()["running"][0]["what"], "a run");
}
#[test]
fn missing_queue_is_not_empty() {
    let h = Home::new();
    h.call(&["status"], 0);
    let path = h.state.join("queue.json");
    fs::remove_file(&path).unwrap();
    let o = h.call(&["status"], 2);
    assert!(String::from_utf8_lossy(&o.stderr).contains("queue.json"));
    assert!(!path.exists());
}
#[test]
fn one_bad_job_keeps_its_place_only() {
    let h = Home::new();
    let (other, _run, mut q) = shadow(&h);
    let dir = other
        .state
        .join("jobs")
        .join(q["jobs"][0]["id"].as_str().unwrap());
    fs::remove_file(dir.join("alive")).unwrap();
    q["jobs"][0]["guard"] = json!(null);
    q["jobs"][0]["command"] = json!(null);
    write(&other.state.join("queue.json"), &q.to_string());
    other.call(&["run", "--", "true"], 0);
    assert_eq!(other.status()["used"]["cpu"], 3);
    write(&dir.join("alive"), "");
    fs::create_dir(dir.join("result.json")).unwrap();
    assert_eq!(other.status()["used"]["cpu"], 3);
    fs::remove_dir(dir.join("result.json")).unwrap();
    assert!(other.empty());
}
#[test]
fn failed_looks_retry() {
    let h = Home::new();
    let _a = h.spawn("a", &["--alone"], "echo $$ > ready; sleep 60");
    h.pid("ready");
    let mut b = h.spawn("b", &[], "touch bad");
    let job = h.find("b");
    let path = h.state.join("queue.json");
    let saved = h.state.join("saved");
    fs::rename(&path, &saved).unwrap();
    let dir = h.state.join("jobs").join(job["id"].as_str().unwrap());
    write(&dir.join("cancel"), "");
    let later = SystemTime::now() + Duration::from_millis(600);
    until(|| renewed(&dir) > later || b.child.try_wait().unwrap().is_some());
    fs::rename(saved, path).unwrap();
    b.end(143);
    assert!(!h.root.join("bad").exists());
}
#[test]
fn nested_exec_error_keeps_stderr() {
    let h = Home::new();
    let o = h.call(
        &[
            "run",
            "--",
            "sh",
            "-c",
            r#""$BIN" run -- ./missing 2> diagnostic"#,
        ],
        127,
    );
    assert!(o.stdout.is_empty());
    assert!(
        fs::read_to_string(h.root.join("diagnostic"))
            .unwrap()
            .starts_with("bock: can't start ./missing:")
    );
}
#[test]
fn exec_errors_are_not_command_output() {
    let h = Home::new();
    write(&h.root.join("blocked"), "bad");
    for (name, code) in [("./missing", 127), ("./blocked", 126)] {
        let o = h.call(&["run", "--", name], code);
        assert!(o.stdout.is_empty());
        let log = String::from_utf8(o.stderr).unwrap();
        let (start, msg) = log.split_once('\n').unwrap();
        assert!(start.starts_with("bock: started "), "{log}");
        assert!(
            msg.starts_with(&format!("bock: can't start {name}: "))
                && msg.trim().ends_with(&format!("({code})")),
            "{msg}"
        );
    }
}
