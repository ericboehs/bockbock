mod common;
use common::*;
use std::{collections::HashSet, fs};

#[test]
fn fifty_jobs() {
    let h = Home::new();
    h.room(10, 12);
    let mut runs = vec![];
    for i in 0..50 {
        let opts = [
            "--project",
            &format!("p{}", i % 5),
            "--cpu",
            &(i % 3 + 1).to_string(),
            "--mem",
            &(i % 4 + 1).to_string(),
        ];
        let script = format!("echo '+ {i}' >> log; sleep 0.12; echo '- {i}' >> log");
        runs.push(h.spawn(&format!("load-{i}"), &opts, &script));
    }
    for run in &mut runs {
        run.end(0)
    }
    let mut started = HashSet::new();
    let mut active = HashSet::new();
    for line in fs::read_to_string(h.root.join("log")).unwrap().lines() {
        let (kind, id) = line.split_once(' ').unwrap();
        let i = id.parse::<usize>().unwrap();
        assert!(i < 50);
        match kind {
            "+" => {
                assert!(started.insert(i));
                assert!(active.insert(i));
            }
            "-" => assert!(active.remove(&i)),
            _ => panic!("invalid event: {line}"),
        }
        let cpu: usize = active.iter().map(|i| i % 3 + 1).sum();
        let mem: usize = active.iter().map(|i| i % 4 + 1).sum();
        assert!(cpu <= 10 && mem <= 12, "{active:?}: {cpu} cpu, {mem} GB");
    }
    assert_eq!(started.len(), 50);
    assert!(active.is_empty());
    assert!(h.empty());
}

#[test]
fn old_waiter_without_turn() {
    let h = Home::new();
    h.call(&["pause", "1m"], 0);
    let _run = h.spawn("old", &["--project", "shop"], "true");
    h.find("old");
    let mut q = h.queue();
    q["turns"] = serde_json::json!({"studio":2});
    q["counter"] = serde_json::json!(2);
    let tmp = h.root.join("old");
    write(&tmp, &q.to_string());
    fs::rename(tmp, h.state.join("queue.json")).unwrap();
    let _other = h.spawn("new", &["--project", "studio"], "true");
    h.find("new");
    assert_eq!(h.queue()["turns"]["shop"], 1);
    assert_eq!(h.status()["waiting"][0]["what"], "old");
}
#[test]
fn head_of_line_and_turns() {
    let h = Home::new();
    // Give studio a turn before shop so it is the quieter of the two.
    h.call(&["run", "--project", "studio", "--", "true"], 0);
    let mut block = h.spawn(
        "block",
        &["--project", "shop", "--cpu", "3", "--mem", "1"],
        "echo $$ > ready; sleep 60",
    );
    h.pid("ready");
    let mut big = h.spawn(
        "big",
        &["--project", "shop", "--cpu", "6"],
        "echo big >> log",
    );
    h.find("big");
    let mut small = h.spawn(
        "small",
        &["--project", "shop", "--cpu", "1"],
        "echo small >> log",
    );
    h.find("small");
    let mut night = h.spawn(
        "night",
        &["--night", "--project", "night"],
        "echo night >> log",
    );
    h.find("night");
    let mut first = h.spawn(
        "first",
        &["--project", "studio", "--cpu", "1"],
        "echo first >> log",
    );
    first.end(0);
    let mut second = h.spawn(
        "second",
        &["--project", "studio", "--cpu", "1"],
        "echo second >> log",
    );
    h.find("second");
    let mut urgent = h.spawn(
        "urgent",
        &["--now", "--project", "shop", "--cpu", "1"],
        "echo urgent >> log",
    );
    urgent.end(0);
    // The urgent shop start makes studio eligible for another turn.
    second.end(0);
    let s = h.status();
    assert_eq!(s["waiting"][0]["why"], "needs 6 processors, 3 are free");
    assert_eq!(s["waiting"][1]["why"], "waits for shop: big");
    assert_eq!(s["waiting"][2]["what"], "night");
    signal(block.child.id() as i32, libc::SIGTERM);
    block.end(143);
    for r in [&mut big, &mut small, &mut night] {
        r.end(0)
    }
    let log = fs::read_to_string(h.root.join("log")).unwrap();
    assert!(log.starts_with("first\nurgent\nsecond\nbig\n"), "{log}");
}
