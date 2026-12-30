mod common;
use common::*;
use serde_json::json;
use std::fs;

const USE: &[&str] = &["--cpu", "1", "--mem", "1", "--use", "simulator"];
fn room(h: &Home, n: u32) {
    let temp = h.root.join("new");
    write(
        &temp,
        &format!("cpu=10\nmem_gb=10\n[things]\nsimulator={n}\nphone=1"),
    );
    fs::rename(temp, h.state.join("room.toml")).unwrap();
}
fn hold(h: &Home, name: &str, expected: i32) -> Run {
    let r = h.spawn(
        name,
        USE,
        &format!("echo $BOCK_SIMULATOR > {name}; while ! test -f go-{name}; do sleep .05; done"),
    );
    assert_eq!(h.pid(name), expected);
    r
}
fn release(h: &Home, name: &str, mut r: Run) {
    write(&h.root.join(format!("go-{name}")), "");
    r.end(0);
}
#[test]
fn things_fifty() {
    let h = Home::new();
    room(&h, 3);
    let mut runs: Vec<_> = (0..50)
        .map(|i| {
            let what = format!("load-{i}");
            if i % 5 == 0 {
                h.spawn(&what, &USE[..4], "test -z \"${BOCK_SIMULATOR+x}\"")
            } else {
                h.spawn(
                    &what,
                    USE,
                    r#"set -e
case $BOCK_SIMULATOR in 1|2|3) ;; *) exit 3;; esac
mkdir "$BOCK_SIMULATOR"
sleep .08
rmdir "$BOCK_SIMULATOR""#,
                )
            }
        })
        .collect();
    for r in &mut runs {
        r.end(0);
    }
    assert!(h.empty());
}
#[test]
fn things_resize_and_reuse() {
    let h = Home::new();
    room(&h, 3);
    let a = hold(&h, "a", 1);
    let b = hold(&h, "b", 2);
    release(&h, "a", a);
    let c = hold(&h, "c", 1);
    let d = hold(&h, "d", 3);
    room(&h, 1);
    let mut e = h.spawn("e", USE, "test $BOCK_SIMULATOR = 1");
    assert_eq!(h.find("e")["running"], false);
    h.call(&["run", "--", "true"], 0);
    assert_eq!(
        h.status()["things"]["simulator"],
        json!({"gives":1,"used":3})
    );
    release(&h, "c", c);
    e.end(0);
    room(&h, 3);
    let f = hold(&h, "f", 1);
    let mut g = h.spawn("g", USE, "touch bad");
    h.find("g");
    h.room(10, 10);
    g.end(2);
    assert!(!h.root.join("bad").exists());
    assert_eq!(
        h.status()["things"]["simulator"],
        json!({"gives":0,"used":3})
    );
    release(&h, "b", b);
    release(&h, "d", d);
    release(&h, "f", f);
}
#[test]
fn things_order_status_and_version() {
    let h = Home::new();
    room(&h, 1);
    let mut plain = h.spawn("plain", &USE[..4], "echo $$ > ready; exec sleep 60");
    h.pid("ready");
    assert_eq!(h.queue()["version"], 1);
    let a = hold(&h, "a", 1);
    assert_eq!(h.queue()["version"], 2);
    let mut b = h.spawn(
        "b",
        &[USE, &["--label", "session-b"]].concat(),
        "echo b >> order",
    );
    h.find("b");
    let mut c = h.spawn("c", USE, "echo c >> order");
    h.find("c");
    h.call(&["run", "--night", "--", "true"], 0);
    let status = h.status();
    let obj = status.as_object().unwrap();
    assert_eq!(obj.len(), 7);
    h.call(&["pause", "2h"], 0);
    let mut paused = h.status();
    assert!(
        paused
            .as_object_mut()
            .unwrap()
            .remove("paused_until")
            .unwrap()
            .is_u64()
    );
    assert_eq!(paused, status);
    h.call(&["resume"], 0);
    assert_eq!(status["version"], 1);
    for key in ["has", "gives", "used"] {
        let r = &status[key];
        assert_eq!(r.as_object().unwrap().len(), 2);
        for k in ["cpu", "mem_gb"] {
            assert!(r[k].is_u64());
        }
    }
    assert_eq!(
        status["things"],
        json!({"simulator":{"gives":1,"used":1},"phone":{"gives":1,"used":0}})
    );
    let why = "needs a simulator, 1 of 1 are in use";
    for (row, name) in [(&status["running"][1], "a"), (&status["waiting"][0], "b")] {
        let entry = h.find(name);
        let mut expected = json!({"id":entry["id"],"since":entry["since"],"what":name,"project":entry["project"],"priority":"normal","cpu":1,"mem_gb":1,"alone":false,"uses":{"simulator":1}});
        if name == "b" {
            expected["uses"]["simulator"] = json!(null);
            expected["label"] = json!("session-b");
            expected["place"] = json!(1);
            expected["why"] = json!(why);
        }
        assert_eq!(row, &expected);
    }
    let out = h.call(&["status"], 0);
    let text = String::from_utf8_lossy(&out.stdout);
    assert!(!text.contains("session-b"));
    assert!(text.contains(why) && text.contains("simulator #1"));
    let history = h.state.join("history.jsonl");
    let clock = h.root.join("clock");
    let since = status["running"][1]["since"].as_u64().unwrap();
    write(&clock, &format!("{since}000000000"));
    let show = |args: &[&str]| {
        let out = h
            .cmd()
            .env("BOCK_TEST_CLOCK", &clock)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        out.stdout
    };
    let read =
        || serde_json::from_slice::<serde_json::Value>(&show(&["status", "--json"])).unwrap();
    let before = show(&["status"]);
    let mut data = String::new();
    for (i, ran) in [66, 120, 90, 3, 4, 7].into_iter().enumerate() {
        let job = &status[if i < 3 { "running" } else { "waiting" }][if i < 3 { 1 } else { 0 }];
        let reason = if i == 5 {
            "cancelled"
        } else {
            "command exited"
        };
        let line = json!({"job":job,"result":{"code":143,"reason":reason},"waited":0,"ran":ran,"end":since});
        data.push_str(&format!("{line}\n"));
        if i == 1 {
            write(&history, &data);
            assert_eq!(read(), status);
        }
    }
    write(&history, &data);
    let mut guessed = status.clone();
    guessed["waiting"][0]["starts_in_s"] = json!(90);
    assert_eq!(read(), guessed);
    assert_eq!(show(&["status"]), before);
    h.call(&["pause", "1h"], 0);
    assert_eq!(read()["waiting"], status["waiting"]);
    h.call(&["resume"], 0);
    // The room changes briefly, then changes back before the estimated start.
    write(&h.root.join("minute"), "0");
    let temp = h.root.join("new-room");
    write(
        &temp,
        "cpu=10\nmem_gb=10\n[things]\nsimulator=1\nphone=1\n[[hours]]\nfrom='00:01'\nto='00:02'\ncpu=9",
    );
    // Never in place: a waiting job could see an empty file, without its thing.
    fs::rename(temp, h.state.join("room.toml")).unwrap();
    assert_eq!(read(), status);
    room(&h, 1);
    fs::remove_file(&history).unwrap();
    std::os::unix::fs::symlink(&clock, &history).unwrap();
    assert_eq!(read(), status);
    fs::remove_file(&history).unwrap();
    release(&h, "a", a);
    b.end(0);
    c.end(0);
    assert_eq!(fs::read(h.root.join("order")).unwrap(), b"b\nc\n");
    until(|| h.queue()["version"] == 1);
    signal(plain.child.id() as i32, libc::SIGTERM);
    plain.end(143);
}
#[test]
fn things_environment() {
    let h = Home::new();
    let out = h
        .cmd()
        .env("BOCK_SIMULATOR", "99")
        .args(["run", "--", "sh", "-c", "test -z \"${BOCK_SIMULATOR+x}\""])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    write(
        &h.state.join("room.toml"),
        r#"front=['sh','-c','echo front:$BOCK_SIMULATOR; exec "$@"','front']
[things]
simulator=1
phone=1"#,
    );
    let out = h.call(
        &[
            "run",
            "--use",
            "simulator",
            "--",
            "sh",
            "-c",
            r#"echo outer:$BOCK_SIMULATOR
BOCK_SIMULATOR=99 "$BIN" run --use simulator -- sh -c 'echo inner:$BOCK_SIMULATOR'"#,
        ],
        0,
    );
    assert!(String::from_utf8_lossy(&out.stdout).starts_with("front:1\nouter:1\ninner:1\n"));
}
#[test]
fn things_inner_refusal() {
    let h = Home::new();
    room(&h, 1);
    for opts in [USE, &[][..]] {
        let mut a = vec!["run"];
        a.extend(opts);
        a.extend([
            "--",
            "sh",
            "-c",
            r#"BOCK_PHONE=77 "$BIN" run --use phone -- touch bad"#,
        ]);
        h.call(&a, 2);
        assert!(!h.root.join("bad").exists());
    }
}
#[test]
fn things_validation() {
    let h = Home::new();
    for n in [
        "job",
        "ssh",
        "home",
        "cpu",
        "mem_gb",
        "test_foo",
        "A",
        "1x",
        "_x",
        "a-b",
        "abcdefghijklmnopqrstuvwxyz12345",
    ] {
        write(&h.state.join("room.toml"), &format!("[things]\n{n}=1"));
        h.call(&["status"], 2);
    }
    room(&h, 1);
    h.call(
        &["run", "--use", "phone", "--use", "phone", "--", "true"],
        2,
    );
    h.call(&["run", "--use", "unknown", "--", "touch", "bad"], 2);
    assert!(!h.root.join("bad").exists());
}
