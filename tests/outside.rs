mod common;
use common::*;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    process::{Child, Command, Stdio},
    sync::Mutex,
    time::Duration,
};

static WORKERS: Mutex<()> = Mutex::new(());
const ACTIONS: &str = "cpu=6\nmem_gb=9\n[[outside]]\ngithub_actions=true\ncpu=4\nmem_gb=3\n";
fn room(h: &Home, text: &str) {
    write(&h.state.join("room.toml"), text);
}
fn allow_existing_workers(h: &Home) -> usize {
    room(h, ACTIONS);
    let n = h.status()["outside"].as_array().unwrap().len();
    room(
        h,
        &format!(
            "cpu={}\nmem_gb={}\n[[outside]]\ngithub_actions=true\ncpu=4\nmem_gb=3",
            6 + 4 * n,
            9 + 3 * n
        ),
    );
    n
}
#[test]
fn sleeping_fixture() {
    if std::env::current_exe()
        .unwrap()
        .file_name()
        .unwrap()
        .as_encoded_bytes()
        .starts_with(b"Runner.")
    {
        write(
            std::path::Path::new("awake"),
            &std::process::id().to_string(),
        );
        std::thread::sleep(Duration::from_secs(30));
    }
}
struct Sleeper(Child);
impl Sleeper {
    fn new(h: &Home, name: &str) -> Self {
        let path = h.root.join(name);
        if !path.exists() {
            fs::copy(std::env::current_exe().unwrap(), &path).unwrap();
        }
        let ready = h.root.join("awake");
        let _ = fs::remove_file(&ready);
        let mut child = Command::new(path)
            .current_dir(&h.root)
            .args(["--exact", "sleeping_fixture"])
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        until(|| {
            assert!(child.try_wait().unwrap().is_none());
            ready.exists()
        });
        Self(child)
    }
}
impl Drop for Sleeper {
    fn drop(&mut self) {
        let _ = self.0.kill();
        self.0.wait().unwrap();
    }
}
#[test]
fn outside_config() {
    let h = Home::new();
    for bad in [
        "github_actions=true\nsystemd=['a.service']",
        "github_actions=false",
        "systemd=[]",
        "systemd=['*.service']",
        "systemd=['-a.service']",
        "systemd=['a.service','a.service']",
        "github_actions=true\n[[outside]]\ngithub_actions=true",
        "github_actions=true\ncpu=0",
        "github_actions=true\nmem_gb=0",
    ] {
        room(&h, &format!("[[outside]]\n{bad}"));
        let msg = String::from_utf8(h.call(&["status"], 2).stderr).unwrap();
        assert!(msg.contains("outside entry"), "{msg}");
        if bad.contains("\nsystemd") {
            assert!(msg.contains("choose either github_actions = true or systemd"));
        }
    }
}
#[test]
fn outside_workers_and_listener() {
    let _lock = WORKERS.lock().unwrap_or_else(|e| e.into_inner());
    let h = Home::new();
    let n = allow_existing_workers(&h);
    let config = fs::read_to_string(h.state.join("room.toml")).unwrap();
    h.room(6, 9);
    let _listener = Sleeper::new(&h, "Runner.Listener");
    let a = Sleeper::new(&h, "Runner.Worker");
    let off = h.status();
    assert!(off.get("outside").is_none());
    assert!(off.get("outside_warnings").is_none());
    assert!(off.get("available").is_none());
    room(&h, &config);
    let s = h.status();
    assert_eq!(
        s["outside"],
        json!(vec![
            json!({"name":"GitHub Actions job","cpu":4,"mem_gb":3});
            n + 1
        ])
    );
    assert_eq!(s["used"], json!({"cpu":0,"mem_gb":0}));
    assert_eq!(s["running"], json!([]));
    assert_eq!(s["available"], json!({"cpu":2,"mem_gb":6}));
    let text = String::from_utf8(h.call(&["status"], 0).stdout).unwrap();
    assert!(
        text.contains("outside  GitHub Actions job  4 cpu  3 GB") && !text.contains("Nothing runs")
    );
    let mut b = Sleeper::new(&h, "Runner.Worker");
    assert_eq!(h.status()["outside"].as_array().unwrap().len(), n + 2);
    assert_eq!(h.status()["available"]["cpu"], 0);
    b.0.kill().unwrap();
    until(|| !live(b.0.id() as i32));
    assert_eq!(h.status()["outside"].as_array().unwrap().len(), n + 1);
    drop(a);
    assert_eq!(h.status()["outside"].as_array().unwrap().len(), n);
    assert!(h.queue().get("outside").is_none());
}
#[test]
fn outside_waits_then_releases() {
    let _lock = WORKERS.lock().unwrap_or_else(|e| e.into_inner());
    let h = Home::new();
    allow_existing_workers(&h);
    let mut running = h.spawn(
        "first",
        &["--cpu", "1", "--mem", "1"],
        "touch ready; while test ! -f done; do sleep .05; done",
    );
    until(|| h.root.join("ready").exists());
    let mut worker = Sleeper::new(&h, "Runner.Worker");
    let mut head = h.spawn("head", &["--now", "--cpu", "2", "--mem", "1"], "true");
    h.find("head");
    let mut small = h.spawn("small", &["--cpu", "1", "--mem", "1"], "true");
    h.find("small");
    std::thread::sleep(Duration::from_millis(250));
    let s = h.status();
    assert_eq!(
        s["waiting"][0]["why"], "needs 2 processors, 1 are free",
        "{s}"
    );
    assert_eq!(s["waiting"][1]["what"], "small");
    assert!(s["waiting"][0].get("starts_in_s").is_none());
    assert!(running.child.try_wait().unwrap().is_none());
    assert!(worker.0.try_wait().unwrap().is_none());
    drop(worker);
    head.end(0);
    small.end(0);
    write(&h.root.join("done"), "");
    running.end(0);
}
#[test]
fn outside_alone_pause_reload_and_hours() {
    let _lock = WORKERS.lock().unwrap_or_else(|e| e.into_inner());
    let h = Home::new();
    write(&h.root.join("minute"), "1");
    room(
        &h,
        "cpu=10\nmem_gb=16\n[[hours]]\nfrom='00:00'\nto='01:00'\ncpu=5\nmem_gb=7\n[[outside]]\ngithub_actions=true",
    );
    let _worker = Sleeper::new(&h, "Runner.Worker");
    let s = h.status();
    assert_eq!(s["outside"][0]["cpu"], 2);
    assert_eq!(s["outside"][0]["mem_gb"], 3);
    let count = s["outside"].as_array().unwrap().len();
    room(
        &h,
        &format!(
            "cpu={}\nmem_gb={}\n[[outside]]\ngithub_actions=true\ncpu=2\nmem_gb=3",
            3 + count * 2,
            4 + count * 3
        ),
    );
    h.call(&["run", "--cpu", "3", "--mem", "4", "--", "true"], 0);
    let mut job = h.spawn("solo", &["--alone", "--cpu", "1", "--mem", "1"], "true");
    h.find("solo");
    assert_eq!(
        h.status()["waiting"][0]["why"],
        "runs alone, waits until nothing runs"
    );
    h.call(&["pause", "1m"], 0);
    h.room(6, 8);
    assert_eq!(h.status()["waiting"][0]["why"], "paused");
    h.call(&["resume"], 0);
    job.end(0);
}
#[test]
fn outside_skips_own_group() {
    let _lock = WORKERS.lock().unwrap_or_else(|e| e.into_inner());
    let h = Home::new();
    let n = allow_existing_workers(&h);
    fs::copy(
        std::env::current_exe().unwrap(),
        h.root.join("Runner.Worker"),
    )
    .unwrap();
    let mut job = h.spawn(
        "inside",
        &["--cpu", "1", "--mem", "1"],
        "./Runner.Worker --exact sleeping_fixture",
    );
    let pid = h.pid("awake");
    assert!(live(pid), "{}", h.queue());
    let s = h.status();
    assert_eq!(s["outside"].as_array().unwrap().len(), n);
    h.call(&["cancel", s["running"][0]["id"].as_str().unwrap()], 0);
    job.end(143);
}
#[cfg(target_os = "macos")]
#[test]
fn outside_unavailable_warns_without_blocking() {
    let h = Home::new();
    room(
        &h,
        "cpu=2\nmem_gb=2\n[[outside]]\nsystemd=['example@one.service']",
    );
    let s = h.status();
    assert_eq!(
        s["outside_warnings"],
        json!(["systemd: only available on Linux"])
    );
    assert_eq!(s["available"], s["gives"]);
    let text = String::from_utf8(h.call(&["status"], 0).stdout).unwrap();
    assert_eq!(
        text.lines()
            .filter(|l| l.starts_with("outside  systemd:"))
            .count(),
        1
    );
    h.call(&["run", "--alone", "--", "true"], 0);
}
#[test]
fn outside_memory_and_cancel() {
    let _lock = WORKERS.lock().unwrap_or_else(|e| e.into_inner());
    let h = Home::new();
    allow_existing_workers(&h);
    let mut worker = Sleeper::new(&h, "Runner.Worker");
    let mut job = h.spawn("large", &["--cpu", "1", "--mem", "7"], "exit 42");
    let id = h.find("large")["id"].as_str().unwrap().to_owned();
    assert_eq!(h.status()["waiting"][0]["why"], "needs 7 GB, 6 are free");
    h.call(&["cancel", &id], 0);
    job.end(143);
    assert!(worker.0.try_wait().unwrap().is_none());
}
#[test]
fn outside_old_client_reads_new_host() {
    let h = Home::new();
    room(&h, ACTIONS);
    let mut child = h
        .cmd()
        .arg("far")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(b"{\"bock\":8}\n{\"id\":\"\",\"offset\":0,\"status\":{\"Status\":true}}\n")
        .unwrap();
    let out = String::from_utf8(child.wait_with_output().unwrap().stdout).unwrap();
    let mut lines = out.lines();
    assert_eq!(lines.next(), Some(r#"{"bock":8}"#));
    let frame: Value = serde_json::from_str(lines.next().unwrap()).unwrap();
    let s: Value = serde_json::from_str(frame["status"][0].as_str().unwrap()).unwrap();
    assert_eq!(s["version"], 1);
    assert_eq!(s["used"]["cpu"], 0);
    assert!(s["outside"].is_array());
}
#[test]
fn outside_new_client_reads_old_host() {
    let h = Home::new();
    let ssh = h.root.join("ssh");
    write(
        &ssh,
        r#"#!/bin/sh
echo '{"bock":8}'
IFS= read -r hello
IFS= read -r request
test "$hello" = '{"bock":8}' || exit 1
case "$request" in *'"status":{"Status":true}'*) ;; *) exit 1;; esac
printf '%s\n' '{"status":["{\"version\":1,\"running\":[],\"waiting\":[]}"]}' '{"end":{"code":0,"reason":"status"}}'
"#,
    );
    private(&ssh, 0o700);
    let out = h
        .cmd()
        .env("BOCK_SSH", ssh)
        .args(["status", "--json", "--on", "studio"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        out.stdout,
        b"{\"version\":1,\"running\":[],\"waiting\":[]}\n"
    );
}
