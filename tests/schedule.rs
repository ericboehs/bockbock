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
    h.spawn("impossible", &["--cpu", "6", "--mem", "8"], "touch bad")
        .end(2);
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
#[test]
fn pause_race() {
    let h = Home::new();
    h.room(4, 4);
    let mut runs = vec![];
    let mut already_running = None;
    for i in 0..20 {
        runs.push(h.spawn(
            &format!("load-{i}"),
            &["--now", "--cpu", "1", "--mem", "1"],
            "echo ok >> starts; while ! test -f go; do sleep .05; done",
        ));
        if i == 10 {
            let out = h.call(&["pause", "24h"], 0);
            let n = h.status()["running"].as_array().unwrap().len();
            assert!(
                String::from_utf8(out.stdout)
                    .unwrap()
                    .contains(&format!("; {n} still running"))
            );
            already_running = Some(n);
        }
    }
    until(|| h.queue()["jobs"].as_array().is_some_and(|a| a.len() == 20));
    let n = already_running.unwrap();
    write(&h.root.join("go"), "");
    until(|| h.status()["running"].as_array().unwrap().is_empty());
    assert_eq!(h.status()["waiting"].as_array().unwrap().len(), 20 - n);
    assert_eq!(
        fs::read(h.root.join("starts")).unwrap_or_default().len(),
        3 * n
    );
    h.call(&["resume"], 0);
    for mut r in runs {
        r.end(0);
    }
    assert_eq!(fs::read(h.root.join("starts")).unwrap().len(), 60);
}
#[test]
fn pause_inside() {
    let h = Home::new();
    let mut outer = h.spawn(
        "outer",
        &["--alone"],
        r#""$BIN" pause 2h && "$BIN" run -- touch inner"#,
    );
    outer.end(0);
    assert!(h.root.join("inner").exists());
    let mut a = h.spawn("wait", &["--now"], "touch bad");
    let job = h.find("wait");
    h.call(&["cancel", job["id"].as_str().unwrap()], 0);
    a.end(143);
    h.call(&["pause", "86401s"], 2);
    h.call(&["pause", "1s"], 0);
    let mut b = h.spawn("again", &[], "true");
    b.end(0);
    assert!(h.status().get("paused_until").is_none());
    assert!(!h.root.join("bad").exists());
}
fn at(h: &Home, nanos: u64, zone: &str, args: &[&str]) -> String {
    let path = h.root.join("clock");
    write(&path, &nanos.to_string());
    let out = h
        .cmd()
        .env("BOCK_TEST_CLOCK", path)
        .env("TZ", zone)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}
#[test]
fn machine_hours() {
    let h = Home::new();
    write(
        &h.state.join("room.toml"),
        "cpu=2\nmem_gb=8\n[[hours]]\nfrom='00:00'\nto='12:00'\ncpu=6",
    );
    let t = 1_700_000_000_000_000_000;
    let status = |t, zone| at(&h, t, zone, &["status", "--json"]);
    assert_eq!(status(t, "UTC0"), status(t, "EST12"));
    assert_ne!(status(t, "UTC0"), status(t + 43_200_000_000_000, "UTC0"));
    assert_eq!(
        at(&h, t, "EST12", &["run", "--", "sh", "-c", "echo $TZ"]),
        "EST12\n"
    );
}
#[test]
fn pause_snapshot() {
    let h = Home::new();
    let t = 1_700_000_000_999_999_999;
    let show = |t| at(&h, t, "UTC0", &["status"]);
    for (d, n, label) in [("1s", 1, "1s"), ("24h", 86400, "24h 0m")] {
        let msg = at(&h, t, "UTC0", &["pause", d]);
        assert_eq!(msg, format!("Paused for {label}; 0 still running\n"));
        assert!(show(t).contains(&format!("Paused for another {label}")));
        let end = t + n * 1_000_000_000;
        assert!(show(end - 1).contains("Paused for another 1s"));
        assert!(!show(end).contains("Paused"));
    }
    assert!(!show(t - 1).contains("Paused"));
}
#[test]
fn pause_broken_stdout() {
    let h = Home::new();
    for (args, paused) in [(&["pause", "2h"][..], true), (&["resume"][..], false)] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let out = h.cmd().args(args).stdout(writer).output().unwrap();
        assert_eq!(out.status.code(), Some(76), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("may have taken effect"));
        assert_eq!(h.status().get("paused_until").is_some(), paused);
    }
}
#[test]
fn resume_unremovable_pause() {
    let h = Home::new();
    let path = h.state.join("pause.json");
    std::fs::create_dir(&path).unwrap();
    let o = h.call(&["resume"], 2);
    assert!(!String::from_utf8_lossy(&o.stdout).contains("Resumed"));
    assert!(path.is_dir());
}
#[test]
fn pause_file() {
    let h = Home::new();
    let path = h.state.join("pause.json");
    write(&path, "99999999999");
    h.call(&["run", "--", "true"], 0);
    write(&path, "broken");
    let mut a = h.spawn("now", &["--now"], "echo ok");
    h.find("now");
    let s = h.status();
    assert_eq!(s["waiting"][0]["why"], "paused");
    assert_eq!(s["pause_error"], "unreadable pause.json");
    for cmd in ["status", "resume"] {
        assert!(
            String::from_utf8(h.call(&[cmd], 0).stdout)
                .unwrap()
                .contains("unreadable pause.json")
        );
    }
    assert!(!path.exists());
    a.end(0);
}
