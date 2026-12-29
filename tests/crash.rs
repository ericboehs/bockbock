mod common;
use common::*;
use std::{
    fs,
    time::{Duration, Instant},
};

// Even a deliberately broken supervisor must leave no sleeper after a failed assertion.
struct Sleeper(i32);
impl Drop for Sleeper {
    fn drop(&mut self) {
        let start = Instant::now();
        while live(self.0) && start.elapsed() < Duration::from_secs(62) {
            std::thread::sleep(Duration::from_millis(100))
        }
    }
}

#[test]
fn waiting_deaths() {
    let h = Home::new();
    let mut holder = h.spawn("holder", &["--alone"], "echo $$ > ready; sleep 60");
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
    let start = Instant::now();
    let trap = if ignore { "trap '' TERM;" } else { "" };
    let mut run = h.spawn(
        "victim",
        &["--alone"],
        &format!("{trap} sleep 60 & echo $! > child; wait"),
    );
    let child = Sleeper(h.pid("child"));
    let entry = h.find("victim");
    let cmd = Sleeper(entry["command"]["pid"].as_i64().unwrap() as i32);
    let keeper = entry["keeper"].as_i64().unwrap() as i32;
    let guard = entry["guard"]["pid"].as_i64().unwrap() as i32;
    match target {
        "caller" => {
            run.child.kill().unwrap();
            run.wait();
        }
        "keeper" => signal(keeper, libc::SIGKILL),
        "guard" => signal(guard, libc::SIGKILL),
        "both" => {
            let stopped = Stopped::new(keeper);
            signal(guard, libc::SIGKILL);
            stopped.kill();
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
        start.elapsed() < Duration::from_secs(45),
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
    for both in [false, true] {
        let h = Home::new();
        write(
            &h.state.join("room.toml"),
            "cpu=6\nmem_gb=8\n[things]\nsimulator=1",
        );
        let spawned = Instant::now();
        let mut first = h.spawn(
            "first",
            &["--use", "simulator"],
            "trap '' TERM; echo $$ > ready; exec sleep 60",
        );
        let pid = Sleeper(h.pid("ready"));
        let mut next = h.spawn(
            "second",
            &["--use", "simulator"],
            &format!(
                "test $BOCK_SIMULATOR = 1 || exit 3; ps -o stat= -p {} > observed || :",
                pid.0
            ),
        );
        assert_eq!(h.find("second")["running"], false);
        let start = Instant::now();
        let entry = h.find("first");
        let keeper = Stopped::new(entry["keeper"].as_i64().unwrap() as i32);
        if both {
            signal(
                entry["guard"]["pid"].as_i64().unwrap() as i32,
                libc::SIGKILL,
            );
        }
        keeper.kill();
        next.end(0);
        assert!(spawned.elapsed() < Duration::from_secs(45));
        let observed = fs::read_to_string(h.root.join("observed")).unwrap();
        assert!(
            observed.trim().is_empty() || observed.trim().starts_with('Z'),
            "next job overlapped an immune command: {observed}"
        );
        if !both {
            assert!(start.elapsed() >= Duration::from_millis(300));
        }
        first.end(76);
    }
}

#[test]
fn remaining_group_is_stopped() {
    let h = Home::new();
    let start = Instant::now();
    let mut run = h.spawn(
        "orphan",
        &[],
        "trap '' TERM; sleep 60 & echo $! > child; exit 3",
    );
    let child = Sleeper(h.pid("child"));
    run.end(3);
    assert!(start.elapsed() < Duration::from_secs(45));
    assert!(!live(child.0), "background child outlived the job");
    assert!(h.empty());
}
