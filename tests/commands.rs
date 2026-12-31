mod common;
use common::*;
use std::{fs, os::unix::fs::symlink, process::Stdio};

#[test]
fn named_program() {
    let h = Home::new();
    assert!(
        std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&h.root)
            .status()
            .unwrap()
            .success()
    );
    write(
        &h.root.join(".bock.toml"),
        "[jobs.shop]\nrun=['env','TOKEN=abc123','true']",
    );
    h.call(&["run", "shop"], 0);
    let history: serde_json::Value =
        serde_json::from_slice(&h.call(&["history", "--json"], 0).stdout).unwrap();
    assert_eq!(history["recent"][0]["program"], "true");
}

#[test]
fn labels() {
    let max = "é🦀".repeat(64);
    for (var, option, want) in [
        ("from-env", None, Some("from-env")),
        ("", None, None),
        ("bad\n", Some("from-option"), Some("from-option")),
        ("ignored", Some(""), None),
        ("", Some(max.as_str()), Some(max.as_str())),
    ] {
        let h = Home::new();
        let mut cmd = h.cmd();
        cmd.env("BOCK_LABEL", var).arg("run");
        if let Some(s) = option {
            cmd.args(["--label", s]);
        }
        let out = cmd
            .args(["--", BIN, "run", "--label", "inner\n", "--", "true"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        let line: serde_json::Value =
            serde_json::from_slice(&fs::read(h.state.join("history.jsonl")).unwrap()).unwrap();
        let path = h
            .state
            .join("jobs")
            .join(line["job"]["id"].as_str().unwrap());
        let request: serde_json::Value =
            serde_json::from_slice(&fs::read(path.join("request.json")).unwrap()).unwrap();
        for job in [&line["job"], &request] {
            assert_eq!(job.get("label"), want.map(serde_json::Value::from).as_ref());
        }
        if let Some(s) = want {
            for bytes in [out.stdout, out.stderr, h.call(&["history"], 0).stdout] {
                assert!(!String::from_utf8_lossy(&bytes).contains(s));
            }
        }
    }
    let h = Home::new();
    for bad in ["a\u{85}", &format!("{max}é")] {
        h.call(&["run", "--label", bad, "--", "touch", "bad"], 2);
        assert!(!h.root.join("bad").exists());
    }
}

#[test]
fn exits_and_output() {
    let h = Home::new();
    for (cmd, code) in [
        ("echo first; echo last >&2", 0),
        ("exit 3", 3),
        ("exit 76", 76),
        ("kill -TERM $$", 143),
    ] {
        let out = h.call(&["run", "--here", "--", "sh", "-c", cmd], code);
        assert_eq!(
            String::from_utf8(out.stderr)
                .unwrap()
                .lines()
                .last()
                .unwrap(),
            format!("bock: command exited ({code})")
        );
        if code == 0 {
            assert_eq!(out.stdout, b"first\nlast\n")
        }
    }
    let mut timed = h.spawn("limited", &["--limit", "1s"], "sleep 60");
    timed.end(143);
}

#[test]
fn full_megabyte() {
    let h = Home::new();
    let out = h.call(
        &["run", "--", "dd", "if=/dev/zero", "bs=1048576", "count=1"],
        0,
    );
    assert!(out.stdout.starts_with(&vec![0; 1048576]));
}

#[test]
fn cancel_and_interrupt() {
    let h = Home::new();
    let mut first = h.spawn("first", &["--alone"], "echo $$ > first; sleep 60");
    h.pid("first");
    let mut second = h.spawn("second", &[], "touch bad");
    h.find("second");
    let s = h.status();
    assert_eq!(s["waiting"][0]["place"], 1);
    assert!(s["waiting"][0]["why"].as_str().unwrap().contains("alone"));
    for (kind, job) in [("waiting", &mut second), ("running", &mut first)] {
        h.call(&["cancel", &s[kind][0]["id"].as_str().unwrap()[..7]], 0);
        job.end(143);
    }
    assert!(!h.root.join("bad").exists());
    for sig in [libc::SIGINT, libc::SIGHUP, libc::SIGTERM] {
        let name = format!("sig{sig}");
        let mut r = h.spawn(&name, &[], &format!("echo $$ > {name}; sleep 60"));
        h.pid(&name);
        signal(r.child.id() as i32, sig);
        r.end(143);
    }
    let mut r = h.spawn("keeper", &[], "echo $$ > keeper; sleep 60");
    h.pid("keeper");
    signal(
        h.find("keeper")["keeper"].as_i64().unwrap() as i32,
        libc::SIGTERM,
    );
    r.end(143);
}

#[test]
fn broken_pipe() {
    let h = Home::new();
    let mut c = h
        .cmd()
        .args(["run", "--", "sh", "-c", "echo hello; sleep 60"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    drop(c.stdout.take());
    let o = c.wait_with_output().unwrap();
    assert_eq!(o.status.code(), Some(143), "{o:?}");
    assert!(!String::from_utf8_lossy(&o.stderr).contains("panic"));
}

#[test]
fn room_and_nesting() {
    let h = Home::new();
    h.call(&["run", "--cpu", "7", "--", "touch", "bad"], 2);
    let out=h.call(&["run","--alone","--","sh","-c",r#"echo "$BOCK_JOB $BOCK_CPU $BOCK_MEM_GB"; "$BIN" run -- sh -c 'echo "$BOCK_JOB $BOCK_CPU $BOCK_MEM_GB"'"#],0);
    let text = String::from_utf8(out.stdout).unwrap();
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0], lines[1]);
    assert!(lines[0].ends_with(" 3 4"));
    let out = h
        .cmd()
        .env("BOCK_JOB", &lines[0][..8])
        .args(["run", "--", "sh", "-c", "echo $BOCK_JOB"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_ne!(out.stdout.trim_ascii(), &lines[0].as_bytes()[..8]);
    let mut a = h.spawn("a", &["--alone"], "echo $$ > ready; sleep 60");
    h.pid("ready");
    let mut b = h.spawn("b", &["--cpu", "6"], "touch bad");
    h.find("b");
    h.room(2, 2);
    b.end(2);
    assert_eq!(h.status()["running"][0]["what"], "a");
    signal(a.child.id() as i32, libc::SIGINT);
    a.end(143);
    assert!(!h.root.join("bad").exists());
}

#[test]
fn long_defaults() {
    let h = Home::new();
    let name = "a".repeat(120) + &"水".repeat(20);
    let root = h.root.join(&name);
    fs::create_dir(&root).unwrap();
    symlink("/bin/sh", root.join(&name)).unwrap();
    let o = h
        .cmd()
        .current_dir(root)
        .args(["run", "--", &format!("./{name}"), "-c", "true"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{o:?}");
    let history: serde_json::Value =
        serde_json::from_slice(&h.call(&["history", "--json"], 0).stdout).unwrap();
    for field in ["project", "what"] {
        assert_eq!(
            history["recent"][0][field],
            name.chars().take(128).collect::<String>()
        );
    }
}
#[test]
fn usage_errors() {
    let h = Home::new();
    for (args, word) in [
        ("", "missing command"),
        ("oops", "oops"),
        ("status --jsno", "--json"),
        ("pause", "24h"),
        ("pause --on", "NAME"),
        ("run --limit 1.5h -- true", "whole"),
        ("run --limit 90 -- true", "90m"),
        ("run --for 0h -- true", "--for"),
        ("run --cpu 0 -- true", "--cpu"),
        ("run --mem 99 -- true", "8 GB"),
        ("run --use sim -- true", "[things]"),
        ("output --tail x 01234567", "bytes"),
        ("wait zz", "number"),
        ("cancel 1234", "no job 1234"),
        ("cancel zz", "number"),
    ] {
        let o = h.call(&args.split_whitespace().collect::<Vec<_>>(), 2);
        let message = String::from_utf8(o.stderr).unwrap();
        assert!(
            message.contains(word) && message.ends_with("(2)\n"),
            "{args}: {message}"
        );
    }
    for option in ["--project", "--what"] {
        h.call(&["run", option, &"é".repeat(129), "--", "true"], 2);
        h.call(&["run", option, &"é".repeat(128), "--", "true"], 0);
    }
}
#[test]
fn reject_invalid_state_and_options() {
    let h = Home::new();
    for args in [
        &["run", "--on", "-bad", "--", "true"][..],
        &["run", "--now", "--night", "--", "true"],
        &["wait"],
        &["status", "--bad"],
        &["run", "--", ""],
        &["run", "test"],
    ] {
        h.call(args, 2);
    }
    let help = h.call(&["--help"], 0);
    let text = String::from_utf8_lossy(&help.stdout);
    assert!(text.contains("--use NAME") && text.contains(".bock.toml"));
    h.call(&["--version"], 0);
    let q = h.state.join("queue.json");
    h.call(&["status"], 0);
    for bad in ["{", r#"{"version":3,"jobs":[],"counter":0,"turns":{}}"#] {
        write(&q, bad);
        h.call(&["run", "--", "true"], 2);
        assert_eq!(fs::read_to_string(&q).unwrap(), bad);
    }
    write(&q, r#"{"version":1,"jobs":[],"counter":0,"turns":{}}"#);
    private(&h.state, 0o755);
    h.call(&["status"], 2);
    private(&h.state, 0o700);
    let link = h.state.join("jobs/abcdef12");
    symlink(&h.root, &link).unwrap();
    h.call(&["cancel", "abcdef12"], 2);
    assert!(link.is_symlink());
}

#[test]
fn history_and_expiry() {
    use std::time::{Duration, SystemTime};
    let h = Home::new();
    let out = h.call(
        &[
            "run",
            "--project",
            "shop",
            "--what",
            "unit tests",
            "--",
            "sh",
            "-c",
            "echo $BOCK_JOB; : private-argument",
        ],
        0,
    );
    let id = std::str::from_utf8(&out.stdout).unwrap().trim();
    let dir = h.state.join("jobs").join(id);
    h.call(&["cancel", id], 0);
    let history = fs::read_to_string(h.state.join("history.jsonl")).unwrap();
    assert_eq!(history.lines().count(), 1);
    assert!(history.contains("unit tests") && !history.contains("private-argument"));
    let alive = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(dir.join("alive"))
        .unwrap();
    alive.lock().unwrap();
    fs::File::open(&dir)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(90000))
        .unwrap();
    h.call(&["status"], 0);
    assert!(dir.exists());
    drop(alive);
    let other = dir.with_file_name("not-a-job");
    fs::rename(&dir, &other).unwrap();
    h.call(&["status"], 0);
    fs::rename(&other, &dir).unwrap();
    h.call(&["status"], 0);
    assert!(!dir.exists());
}
