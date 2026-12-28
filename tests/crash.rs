mod common;
use common::*;
use serde_json::json;
use std::{
    fs,
    os::unix::process::CommandExt,
    process::Command,
    time::{Duration, Instant},
};

// Even a deliberately broken supervisor must leave no sleeper after a failed assertion.
struct Sleeper(i32);
impl Drop for Sleeper {
    fn drop(&mut self) {
        until(|| !live(self.0))
    }
}

#[test]
fn waiting_deaths() {
    let h = Home::new();
    let mut holder = h.spawn("holder", &["--alone"], "echo $$ > ready; sleep 25");
    h.pid("ready");
    for (i, keeper) in [true, false].into_iter().enumerate() {
        let name = format!("wait{i}");
        let mut r = h.spawn(&name, &[], "touch bad");
        let entry = h.find(&name);
        assert_eq!(entry["running"], false);
        if keeper {
            signal(entry["keeper"].as_i64().unwrap() as i32, libc::SIGKILL);
            r.end(76);
        } else {
            r.child.kill().unwrap();
            r.wait();
        }
        until(|| h.status()["waiting"].as_array().unwrap().is_empty());
        let path = h
            .state
            .join("jobs")
            .join(entry["id"].as_str().unwrap())
            .join("result.json");
        let result: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
        assert_eq!(result["code"], if keeper { 76 } else { 143 });
    }
    signal(holder.child.id() as i32, libc::SIGTERM);
    holder.end(143);
    assert!(!h.root.join("bad").exists());
}

fn crash(target: &str, ignore: bool) {
    let h = Home::new();
    let trap = if ignore { "trap '' TERM;" } else { "" };
    let mut run = h.spawn(
        "victim",
        &["--alone"],
        &format!("{trap} sleep 8 & echo $! > child; wait"),
    );
    let child = Sleeper(h.pid("child"));
    let entry = h.find("victim");
    let cmd = Sleeper(entry["command"]["pid"].as_i64().unwrap() as i32);
    let keeper = entry["keeper"].as_i64().unwrap() as i32;
    let guard = entry["guard"]["pid"].as_i64().unwrap() as i32;
    let start = Instant::now();
    match target {
        "caller" => {
            run.child.kill().unwrap();
            run.wait();
        }
        "keeper" => signal(keeper, libc::SIGKILL),
        "guard" => signal(guard, libc::SIGKILL),
        "both" => {
            signal(keeper, libc::SIGSTOP);
            signal(guard, libc::SIGKILL);
            signal(keeper, libc::SIGKILL);
        }
        _ => unreachable!(),
    }
    if target != "caller" {
        run.end(76)
    }
    until(|| h.empty());
    assert!(
        !live(cmd.0) && !live(child.0),
        "{target} ignore={ignore}: command outlived its place"
    );
    assert!(
        start.elapsed() < Duration::from_secs(7),
        "{target}: sleeper ran to completion"
    );
}

#[test]
fn running_deaths() {
    for target in ["keeper", "guard", "both", "caller"] {
        for ignore in [false, true] {
            crash(target, ignore)
        }
    }
}

#[test]
fn keeper_death_reserves_room() {
    let h = Home::new();
    let mut first = h.spawn(
        "first",
        &["--alone"],
        "trap '' TERM; echo $$ > ready; exec sleep 8",
    );
    let pid = Sleeper(h.pid("ready"));
    let mut next = h.spawn(
        "second",
        &[],
        &format!("ps -o stat= -p {} > observed || :", pid.0),
    );
    assert_eq!(h.find("second")["running"], false);
    let start = Instant::now();
    signal(
        h.find("first")["keeper"].as_i64().unwrap() as i32,
        libc::SIGKILL,
    );
    next.end(0);
    let observed = fs::read_to_string(h.root.join("observed")).unwrap();
    assert!(
        observed.trim().is_empty() || observed.trim().starts_with('Z'),
        "next job overlapped an immune command: {observed}"
    );
    assert!(start.elapsed() >= Duration::from_millis(300));
    first.end(76);
}

#[test]
fn wrong_start_is_not_signalled() {
    let h = Home::new();
    h.call(&["status"], 0);
    let dir = h.state.join("jobs/abcdef12");
    fs::create_dir(&dir).unwrap();
    private(&dir, 0o700);
    write(&dir.join("alive"), "");
    let mut child = Command::new("sleep")
        .arg("8")
        .process_group(0)
        .spawn()
        .unwrap();
    let pid = child.id();
    let entry = json!({"id":"abcdef12","what":"stale","project":"studio","cpu":1,"mem_gb":1,"priority":"normal","alone":false,"since":0,"queued":0,"arrival":1,"running":true,"keeper":0,"guard":{"pid":pid,"start":0},"command":{"pid":pid,"start":0}});
    write(
        &h.state.join("queue.json"),
        &json!({"version":1,"counter":1,"turns":{},"jobs":[entry]}).to_string(),
    );
    let status = h.cmd().arg("status").output().unwrap();
    let survived = child.try_wait().unwrap().is_none() && live(pid as i32);
    let _ = child.kill();
    child.wait().unwrap();
    assert!(status.status.success(), "{status:?}");
    assert!(survived, "unrelated process was signalled");
    until(|| h.empty());
}

#[test]
fn remaining_group_is_stopped() {
    let h = Home::new();
    let mut run = h.spawn(
        "orphan",
        &[],
        "trap '' TERM; sleep 8 & echo $! > child; exit 3",
    );
    let child = Sleeper(h.pid("child"));
    run.end(3);
    assert!(!live(child.0), "background child outlived the job");
    assert!(h.empty());
}
