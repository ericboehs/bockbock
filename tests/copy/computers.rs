use super::*;

fn list(p: &Pair) -> String {
    String::from_utf8(check(p.cmd().arg("computers"), 0).stdout).unwrap()
}

#[test]
fn empty_and_offline() {
    let p = Pair::new();
    assert_eq!(list(&p), "");
    assert_eq!(
        check(p.cmd().args(["computers", "--json"]), 0).stdout,
        b"{\"version\":1,\"computers\":[]}\n"
    );
    check(p.cmd().args(["computers", "--on", "studio"]), 2);
    assert!(!p.far.root.join("connections").exists());
}

#[test]
fn add_then_runs_in_order() {
    let p = Pair::new();
    check(p.cmd().args(["add", "Studio"]), 0);
    assert_eq!(list(&p), "Studio\n");
    for host in ["lab-2", "Studio"] {
        check(p.cmd().args(["run", "--on", host, "--", "false"]), 1);
    }
    assert_eq!(list(&p), "Studio\nlab-2\n");
    assert_eq!(
        check(p.cmd().args(["computers", "--json"]), 0).stdout,
        b"{\"version\":1,\"computers\":[{\"name\":\"Studio\"},{\"name\":\"lab-2\"}]}\n"
    );
}

#[test]
fn failed_probe_does_not_join() {
    let p = Pair::new();
    write(&p.far.state.join("room.toml"), "front=['false']");
    check(p.cmd().args(["add", "studio"]), 2);
    assert_eq!(list(&p), "");
}

#[test]
fn parallel_first_runs() {
    let p = Pair::new();
    let other = Home::new();
    ssh_peer(&other);
    let mut first = p.run(&["--no-copy"], "true").spawn().unwrap();
    check(
        p.cmd()
            .env("FAR", &other.root)
            .args(["run", "--on", "lab-2", "--no-copy", "--", "true"]),
        0,
    );
    assert!(first.wait().unwrap().success());
    assert!(matches!(
        list(&p).as_str(),
        "studio\nlab-2\n" | "lab-2\nstudio\n"
    ));
}

#[test]
fn named_and_here() {
    let p = Pair::new();
    p.put(".bock.toml", "[jobs.test]\non='lab-2'\nrun=['true']");
    check(p.cmd().args(["run", "test", "--here"]), 0);
    assert_eq!(list(&p), "");
    check(p.cmd().args(["run", "test"]), 0);
    assert_eq!(list(&p), "lab-2\n");
}

#[test]
fn refused() {
    let p = Pair::new();
    check(&mut p.run(&["--cpu", "100"], "true"), 2);
    assert_eq!(list(&p), "");
}

#[test]
fn queries_do_not_join() {
    let p = Pair::new();
    for args in [
        &["status"][..],
        &["history"],
        &["output", "abcdef12"],
        &["pause", "1m"],
        &["resume"],
    ] {
        check(p.cmd().args(args).args(["--on", "studio"]), 0);
        assert_eq!(list(&p), "");
    }
}

#[test]
fn remove_while_waiting() {
    let p = Pair::new();
    p.far.call(&["pause", "1m"], 0);
    check(&mut p.run(&["--for", "1s"], "echo done"), 75);
    let job = p.far.find("sh");
    let id = job["id"].as_str().unwrap();
    assert_eq!(list(&p), "studio\n");
    let log = p.far.root.join("connections");
    let before = read(&log);
    check(p.cmd().args(["remove", "studio"]), 0);
    let error = check(p.cmd().args(["remove", "studio"]), 2);
    assert!(String::from_utf8_lossy(&error.stderr).contains("unknown computer studio"));
    assert_eq!(list(&p), "");
    assert_eq!(read(&log), before);
    p.far.call(&["resume"], 0);
    assert_eq!(check(p.cmd().args(["wait", id]), 0).stdout, b"done\n");
    check(p.cmd().args(["cancel", id]), 0);
    assert_eq!(list(&p), "");
    p.call("true");
    assert_eq!(list(&p), "studio\n");
}

#[test]
fn broken_list() {
    let p = Pair::new();
    let path = p.local.state.join("computers.json");
    write(&path, "broken");
    let o = p.call("echo done");
    assert_eq!(o.stdout, b"done\n");
    assert_eq!(
        String::from_utf8_lossy(&o.stderr)
            .matches("cannot remember")
            .count(),
        1
    );
    assert_eq!(read(&path), "broken");
    let o = check(p.cmd().args(["computers", "--json"]), 2);
    assert!(o.stdout.is_empty());
    assert!(String::from_utf8_lossy(&o.stderr).contains("computers.json"));
}

#[test]
fn oversized_list() {
    let p = Pair::new();
    let path = p.local.state.join("computers.json");
    write(&path, &format!("[{{\"name\":\"{}", "a".repeat(1 << 20)));
    let o = p.call("echo done");
    assert_eq!(o.stdout, b"done\n");
    assert!(
        String::from_utf8_lossy(&o.stderr)
            .contains("cannot remember studio: computers.json: too large")
    );
    check(p.cmd().arg("computers"), 2);
}

#[test]
fn full_list_stays_readable() {
    let p = Pair::new();
    let path = p.local.state.join("computers.json");
    let full = format!("[{{\"name\":\"{}\"}}]", "a".repeat(64 * 1024 - 13));
    write(&path, &full);
    let o = p.call("echo done");
    assert_eq!(o.stdout, b"done\n");
    assert!(String::from_utf8_lossy(&o.stderr).contains("would be too large"));
    assert_eq!(read(&path), full);
    check(p.cmd().arg("computers"), 0);
}

#[test]
fn a_held_list_costs_half_a_second() {
    let p = Pair::new();
    p.call("true");
    check(p.cmd().args(["remove", "studio"]), 0);
    let lock = fs::File::open(p.local.state.join("computers.lock")).unwrap();
    lock.lock().unwrap();
    let o = p.call("echo done");
    assert_eq!(o.stdout, b"done\n");
    assert!(String::from_utf8_lossy(&o.stderr).contains("computers.lock is busy"));
    check(p.cmd().args(["remove", "studio"]), 2);
    drop(lock);
    p.call("true");
    assert_eq!(list(&p), "studio\n");
}

#[test]
fn write_failure() {
    let p = Pair::new();
    fs::create_dir(p.local.state.join("computers.tmp")).unwrap();
    let o = check(&mut p.run(&[], "echo done; exit 2"), 2);
    assert_eq!(o.stdout, b"done\n");
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(err.matches("cannot remember studio").count(), 1);
    assert_eq!(list(&p), "");
}

#[test]
fn remove_during_run() {
    let p = Pair::new();
    let mut child = p
        .run(
            &["--no-copy", "--limit", "10s"],
            "until test -f go; do sleep .05; done",
        )
        .spawn()
        .unwrap();
    until(|| list(&p) == "studio\n");
    check(p.cmd().args(["remove", "studio"]), 0);
    write(&p.far.root.join("go"), "");
    assert!(child.wait().unwrap().success());
    assert_eq!(list(&p), "");
}

#[test]
fn busy_lock_does_not_hold_up_output() {
    let p = Pair::new();
    let output = p.local.root.join("output");
    let mut child = p
        .run(&["--no-copy"], "echo done")
        .env("MODE", "snapshot")
        .env("MARK", "ready")
        .stdout(fs::File::create(&output).unwrap())
        .spawn()
        .unwrap();
    until(|| p.far.root.join("ready").exists());
    let lock = fs::File::open(p.local.state.join("lock")).unwrap();
    lock.lock().unwrap();
    write(&p.far.root.join("go"), "");
    until(|| read(&output) == "done\n");
    assert_eq!(list(&p), "studio\n");
    drop(lock);
    assert!(child.wait().unwrap().success());
    assert_eq!(list(&p), "studio\n");
}

#[test]
fn linked_list() {
    let p = Pair::new();
    let target = p.local.root.join("target");
    write(&target, "[]");
    symlink(&target, p.local.state.join("computers.json")).unwrap();
    p.call("true");
    assert_eq!(read(target), "[]");
    let o = check(p.cmd().arg("computers"), 2);
    assert!(String::from_utf8_lossy(&o.stderr).contains("computers.json"));
}
