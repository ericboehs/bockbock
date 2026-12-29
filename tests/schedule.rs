mod common;
use common::*;
use std::fs;
fn clock(h: &Home, m: u32) {
    let tmp = h.root.join("time");
    write(&tmp, &m.to_string());
    fs::rename(tmp, h.root.join("minute")).unwrap();
}
fn day() -> Home {
    let h = Home::new();
    clock(&h, 600);
    write(
        &h.state.join("room.toml"),
        "cpu=2\nmem_gb=8\n[[hours]]\nfrom='22:00'\nto='07:00'\ncpu=6\nmem_gb=4",
    );
    h
}
const BIG: &[&str] = &["--now", "--cpu", "6", "--mem", "4"];
#[test]
fn day_night_day() {
    let h = day();
    h.call(
        &["run", "--cpu", "6", "--mem", "8", "--", "touch", "bad"],
        2,
    );
    let mut big = h.spawn(
        "big",
        BIG,
        "echo $$ > ready; while ! test -f done; do sleep .05; done",
    );
    h.find("big");
    assert_eq!(
        h.status()["waiting"][0]["why"],
        "needs 6 processors, 2 are given at this hour"
    );
    let mut small = h.spawn("small", &[], "test $BOCK_CPU:$BOCK_MEM_GB = 1:4");
    small.end(0);
    clock(&h, 1350);
    until(|| h.root.join("ready").exists() || big.child.try_wait().unwrap().is_some());
    assert!(h.root.join("ready").exists());
    clock(&h, 600);
    let mut next = h.spawn("next", &[], "touch next");
    h.find("next");
    let s = h.status();
    assert_eq!(s["running"][0]["what"], "big");
    assert_eq!(s["gives"]["cpu"], 2);
    assert_eq!(s["waiting"][0]["why"], "needs 1 processors, 0 are free");
    write(&h.root.join("done"), "");
    big.end(0);
    next.end(0);
    let mut removed = h.spawn("removed", BIG, "touch bad");
    h.find("removed");
    h.room(2, 8);
    removed.end(2);
    assert!(!h.root.join("bad").exists());
}
#[test]
fn daytime_order() {
    let h = day();
    let mut hold = h.spawn(
        "hold",
        &["--alone", "--project", "shop"],
        "echo $$ > ready; while ! test -f go; do sleep .05; done",
    );
    h.pid("ready");
    let mut big = h.spawn("big", BIG, "touch bad");
    h.find("big");
    let mut runs = vec![];
    for (name, project, extra) in [
        ("a", "shop", false),
        ("b", "studio", false),
        ("c", "shop", true),
    ] {
        let mut opts = vec!["--project", project, "--alone"];
        if extra {
            opts.push("--now");
        }
        runs.push(h.spawn(name, &opts, &format!("echo {name} >> order")));
        h.find(name);
    }
    assert_eq!(h.status()["waiting"][0]["what"], "c");
    write(&h.root.join("go"), "");
    hold.end(0);
    for mut r in runs {
        r.end(0)
    }
    assert_eq!(fs::read(h.root.join("order")).unwrap(), b"c\nb\na\n");
    h.room(2, 8);
    big.end(2);
}
