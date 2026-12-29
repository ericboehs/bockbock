use super::*;
use std::{
    fs::File,
    io::{BufRead, BufReader},
    time::{Duration, SystemTime},
};

fn forget(p: &Pair) -> Command {
    let mut c = p.cmd();
    c.args(["forget", "--on", "studio"]);
    c
}
fn folders(p: &Pair) -> Vec<PathBuf> {
    let mut v: Vec<_> = fs::read_dir(p.far.state.join("folders"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    v.sort();
    v
}
fn none(o: Output) {
    assert!(
        String::from_utf8_lossy(&o.stdout).contains("No warm folder"),
        "{o:?}"
    );
}
fn refused(p: &Pair, id: &str) {
    let o = check(&mut forget(p), 2);
    assert!(String::from_utf8_lossy(&o.stderr).contains(id), "{o:?}");
}
fn age(path: &Path) {
    File::open(path)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(1200))
        .unwrap();
}
#[test]
fn fresh_and_invalid() {
    let p = Pair::new();
    none(check(&mut forget(&p), 0));
    assert!(!p.local.state.join("caller-id").exists());
    assert!(!p.far.root.join("connections").exists());
    check(p.cmd().arg("forget"), 2);
    check(forget(&p).arg("--here"), 2);
    check(forget(&p).args(["one", "two"]), 2);
    check(forget(&p).arg("gone/../shop"), 2);
}
#[test]
fn killed_keeper() {
    let p = Pair::new();
    p.call("true");
    p.far.call(&["pause", "1h"], 0);
    let target = folders(&p).pop().unwrap();
    let id = "1234abcd";
    let mut far = offer_to(
        &p,
        id,
        json!([]),
        target.file_name().unwrap().to_str().unwrap(),
    );
    far.stdin.as_mut().unwrap().write_all(b"+").unwrap();
    let job = p.far.find("test");
    assert_eq!(job["running"], false);
    assert!(far.wait().unwrap().success());
    let pid = job["keeper"].as_i64().unwrap() as i32;
    signal(pid, libc::SIGKILL);
    until(|| !live(pid));
    let result = p.far.state.join("jobs").join(id).join("result.json");
    assert!(!result.exists());
    check(&mut forget(&p), 0);
    assert!(!target.exists());
    let end: Value = serde_json::from_str(&read(&result)).unwrap();
    assert_eq!(end["code"], 76);
    assert_eq!(end["reason"], "never started, safe to run again");
    assert!(p.far.empty());
    assert_eq!(serde_json::from_str::<Value>(&read(result)).unwrap(), end);
}
#[test]
fn failed_answer_still_sweeps() {
    let p = Pair::new();
    let target = p.far.state.join("folders/shop-1234abcd");
    fs::create_dir_all(&target).unwrap();
    private(target.parent().unwrap(), 0o700);
    private(&target, 0o700);
    write(&target.join("marker"), "");
    let mut far = p
        .far
        .cmd()
        .arg("far")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut hello = String::new();
    BufReader::new(far.stdout.take().unwrap())
        .read_line(&mut hello)
        .unwrap();
    let request = json!({"id":"","offset":0,"status":{"Forget":"1234abcd"}});
    writeln!(far.stdin.take().unwrap(), "{hello}{request}").unwrap();
    let out = far.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(!target.exists());
    let trash = p.far.state.join("trash");
    until(|| fs::read_dir(&trash).unwrap().next().is_none());
}
#[test]
fn detached_cleanup_and_rebuild() {
    let p = Pair::new();
    let trash = p.far.state.join("trash");
    fs::create_dir(&trash).unwrap();
    private(&trash, 0o700);
    let marker = trash.join("marker");
    write(&marker, "");
    p.put("src", "fresh");
    p.call("touch built");
    until(|| !marker.exists());
    let cleaner = File::open(p.far.state.join("cleaner")).unwrap();
    cleaner.lock().unwrap();
    let gate = p.far.root.join("gate");
    let block = File::create(&gate).unwrap();
    block.lock().unwrap();
    let mut child = forget(&p)
        .env("BOCK_TEST_TRASH_GATE", gate)
        .spawn()
        .unwrap();
    until_named("answer before cleaning", || {
        child.try_wait().unwrap().is_some()
    });
    assert!(child.wait().unwrap().success());
    let peers = read(p.far.root.join("peers"));
    let peer = peers.lines().last().unwrap().parse().unwrap();
    until_named("far exited before cleaning", || !live(peer));
    assert!(folders(&p).is_empty());
    let empty = || fs::read_dir(&trash).unwrap().next().is_none();
    assert!(!empty());
    drop(cleaner);
    let probe = File::open(p.far.state.join("cleaner")).unwrap();
    until_named("cleaner surviving caller", || {
        probe.try_lock().map(|_| probe.unlock().unwrap()).is_err()
    });
    let lock = File::open(p.far.state.join("lock")).unwrap();
    lock.try_lock().unwrap();
    drop(lock);
    drop(block);
    until(empty);
    none(check(&mut forget(&p), 0));
    assert_eq!(p.call("test ! -e built; cat src").stdout, b"fresh");
}
#[test]
fn deleted_inside_repository() {
    let p = Pair::new();
    p.call("touch outer");
    let other = Home::new();
    check(p.run(&[], "touch other").env("BOCK_HOME", &other.state), 0);
    let keep = folders(&p);
    assert_eq!(keep.len(), 2);
    let alias = p.local.root.join("alias");
    symlink(&p.repo, &alias).unwrap();
    for path in [p.repo.join("trees/child"), alias.join("trees/child")] {
        fs::create_dir_all(&path).unwrap();
        git(&path, &["init", "-q"]);
        check(p.run(&[], "touch child").current_dir(&path), 0);
        assert_eq!(folders(&p).len(), 3);
        fs::remove_dir_all(p.repo.join("trees")).unwrap();
        check(p.cmd().arg("forget").arg(path).args(["--on", "studio"]), 0);
        assert_eq!(folders(&p), keep);
    }
    none(check(forget(&p).arg("./missing"), 0));
    assert_eq!(folders(&p), keep);
    check(forget(&p).arg("."), 0);
    assert_eq!(folders(&p).len(), 1);
    assert!(p.work().join("other").exists());
}
#[test]
fn projects_and_links() {
    let p = Pair::new();
    for name in ["one", "two"] {
        check(&mut p.run(&["--project", name], "touch built"), 0);
    }
    let targets = folders(&p);
    assert_eq!(targets.len(), 2);
    let outside = p.far.root.join("outside");
    fs::rename(&targets[1], &outside).unwrap();
    symlink(&outside, &targets[1]).unwrap();
    check(&mut forget(&p), 2);
    assert!(targets[1].is_symlink());
    assert!(outside.join("work/built").exists());
    assert!(targets[0].join("work/built").exists());
    fs::remove_file(&targets[1]).unwrap();
    fs::rename(&outside, &targets[1]).unwrap();
    for name in ["folders", "trash"] {
        let dir = p.far.state.join(name);
        fs::rename(&dir, &outside).unwrap();
        symlink(&outside, &dir).unwrap();
        check(&mut forget(&p), 2);
        assert!(dir.is_symlink());
        fs::remove_file(&dir).unwrap();
        fs::rename(&outside, &dir).unwrap();
        assert_eq!(folders(&p), targets);
    }
    check(&mut forget(&p), 0);
    assert!(folders(&p).is_empty());
}
#[test]
fn results_survive() {
    let p = Pair::new();
    p.put(".gitignore", "out\n");
    check(
        &mut p.run(&["--bring", "out"], "echo result >out; exit 7"),
        7,
    );
    fs::remove_file(p.repo.join("out")).unwrap();
    check(&mut forget(&p), 0);
    check(p.cmd().args(["wait", &completed(&p)]), 7);
    assert_eq!(read(p.repo.join("out")), "result\n");
}
#[test]
fn lost_answer() {
    let p = Pair::new();
    p.call("true");
    check(forget(&p).env("MODE", "lose-refusal"), 76);
    assert!(folders(&p).is_empty());
    none(check(&mut forget(&p), 0));
    p.call("touch new");
    check(p.cmd().args(["forget", "--on", "other-host"]), 2);
    assert!(p.work().join("new").exists());
}
#[test]
fn abandoned_copy_and_corruption() {
    let p = Pair::new();
    p.call("touch built");
    let target = folders(&p).pop().unwrap();
    let id = "1234abcd";
    let child = offer_to(
        &p,
        id,
        json!([]),
        target.file_name().unwrap().to_str().unwrap(),
    );
    let out = child.wait_with_output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("need"));
    refused(&p, id);
    let job = p.far.state.join("jobs").join(id);
    for path in [job.join("plan.json"), p.far.state.join("queue.json")] {
        let original = read(&path);
        write(&path, "broken");
        check(&mut forget(&p), 2);
        assert!(target.join("work/built").exists());
        write(&path, &original);
    }
    let plan = job.join("plan.json");
    let saved = read(&plan);
    fs::remove_file(&plan).unwrap();
    check(&mut forget(&p), 2);
    write(&plan, &saved);
    let alive = File::create(job.join("alive")).unwrap();
    alive.lock().unwrap();
    age(&job);
    refused(&p, id);
    drop(alive);
    check(&mut forget(&p), 0);
    assert!(folders(&p).is_empty());
}

fn busy(stage: &str) {
    let p = Pair::new();
    if stage == "running" {
        p.call("true");
        check(forget(&p).env("MODE", "lose-refusal"), 76);
    }
    p.put("src", "first");
    p.call("touch built");
    let work = p.work();
    check(&mut p.run(&["--project", "second"], "touch built"), 0);
    let before = folders(&p);
    p.put("src", "next");
    let gate = p.far.root.join("gate");
    let block = File::create(&gate).unwrap();
    block.lock().unwrap();
    let hold =
        "touch started; while test -d \"$HOME\" && ! test -f \"$HOME/go\"; do sleep .02; done";
    let mut blocker = if stage == "waiting" {
        let b = p.far.spawn(
            "blocker",
            &["--alone"],
            "while test -d state && ! test -f go; do sleep .02; done",
        );
        until(|| p.far.find("blocker")["running"] == true);
        Some(b)
    } else {
        None
    };
    let mut cmd = p.run(
        &["--what", "test"],
        &format!(
            "{}; test -f built; cat src",
            if stage == "running" { hold } else { ":" }
        ),
    );
    cmd.env("BOCK_TEST_SILENCE_MS", "60000");
    match stage {
        "copy" => {
            cmd.env("MODE", "hold-upload");
        }
        "admission" => {
            cmd.env("BOCK_TEST_ADMIT_GATE", gate);
        }
        _ => (),
    }
    let child = cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let pending = || {
        fs::read_dir(p.far.state.join("jobs"))
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|d| d.join("plan.json").exists() && !d.join("result.json").exists())
    };
    until_named(stage, || match stage {
        "copy" => p.far.root.join("held").exists(),
        "admission" => pending().is_some_and(|d| d.join("admitting").exists()),
        "running" => work.join("started").exists(),
        _ => p.far.find("test")["running"] == false,
    });
    let job = pending().unwrap();
    if stage != "admission" {
        age(&job);
    }
    refused(&p, job.file_name().unwrap().to_str().unwrap());
    assert_eq!(folders(&p), before);
    assert!(work.join("built").exists());
    if stage != "running" {
        assert_eq!(read(work.join("src")), "first");
    }
    drop(block);
    write(&p.far.root.join("go"), "");
    if let Some(ref mut b) = blocker {
        b.end(0);
    }
    let o = child.wait_with_output().unwrap();
    assert!(o.status.success(), "{o:?}");
    assert_eq!(o.stdout, b"next");
}
#[test]
fn running() {
    busy("running");
}
#[test]
fn waiting() {
    busy("waiting");
}
#[test]
fn copying() {
    busy("copy");
}
#[test]
fn before_admission() {
    busy("admission");

    // Repeat the same confirmed upload while the first keeper is still gated.
    let p = Pair::new();
    p.call("true");
    let target = folders(&p).pop().unwrap();
    let id = "1234abcd";
    let dir = p.far.state.join("jobs").join(id);
    let gate = p.far.root.join("gate");
    let block = File::create(&gate).unwrap();
    block.lock().unwrap();
    let upload = || {
        let mut far = offer_with(
            &p,
            id,
            json!([]),
            target.file_name().unwrap().to_str().unwrap(),
            p.far.cmd().env("BOCK_TEST_ADMIT_GATE", &gate),
        );
        far.stdin.take().unwrap().write_all(b"+").unwrap();
        let out = far.wait_with_output().unwrap();
        assert!(out.status.success() && String::from_utf8_lossy(&out.stdout).contains("need"));
    };
    upload();
    until(|| dir.join("admitting").exists());
    age(&dir);
    upload();
    refused(&p, id);
    drop(block);
    until(|| dir.join("result.json").exists());
    assert!(target.join("work/ran").exists());
}
#[test]
fn concurrent() {
    let p = Pair::new();
    p.call("true");
    std::thread::scope(|scope| {
        for i in 0..20 {
            let p = &p;
            p.put("src", &i.to_string());
            let mark = format!("snapshot-{i}");
            let ready = p.far.root.join(&mark);
            scope.spawn(move || {
                let mut c = p.run(&[], "cat src");
                c.env("MODE", "snapshot").env("MARK", mark);
                let o = check(
                    c.env("BOCK_TEST_SILENCE_MS", "60000")
                        .env("BOCK_TEST_LEASE_MS", "60000"),
                    0,
                );
                assert_eq!(o.stdout, i.to_string().as_bytes());
            });
            until(|| ready.exists());
        }
        for _ in 0..20 {
            let p = &p;
            scope.spawn(move || {
                let o = forget(p)
                    .env("BOCK_TEST_SILENCE_MS", "60000")
                    .output()
                    .unwrap();
                assert!(matches!(o.status.code(), Some(0 | 2)), "{o:?}");
                if !o.status.success() {
                    assert!(
                        String::from_utf8_lossy(&o.stderr).contains("in use"),
                        "{o:?}"
                    );
                }
            });
        }
        write(&p.far.root.join("go"), "");
    });
}
