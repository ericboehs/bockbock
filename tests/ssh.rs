mod common;
use common::*;
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    path::Path,
    process::{Child, Command, Output, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, Instant, SystemTime},
};

// Each connected fixture now runs two relays and a supervisor as well as
// bock. Bound the launch burst so it doesn't consume the 1s login budgets.
static PAIRS: AtomicUsize = AtomicUsize::new(0);
struct Pair {
    local: Home,
    far: Home,
}
impl Drop for Pair {
    fn drop(&mut self) {
        PAIRS.fetch_sub(1, Ordering::Relaxed);
    }
}
impl Pair {
    fn new() -> Self {
        let local = Home::new();
        let far = Home::new();
        until(|| {
            PAIRS
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| {
                    (n < 8).then_some(n + 1)
                })
                .is_ok()
        });
        let p = Self { local, far };
        p.far.room(10, 12);
        ssh_peer(&p.far);
        let ssh = p.local.root.join("ssh");
        write(
            &ssh,
            r##"#!/bin/sh
set -eu
test "$*" = '-T -o BatchMode=yes -o ConnectTimeout=10 -o ForwardAgent=no -o ClearAllForwardings=yes -o ControlMaster=no -o ServerAliveInterval=15 -o ServerAliveCountMax=3 -- studio exec $SHELL -lc '\''exec ~/.local/bin/bock far'\''' || exit 255
export HOME="$FAR" BOCK_HOME="$FAR/state"
unset MESSAGE BOCK_JOB
echo $$ >> "$FAR/connections"
case ${MODE:-} in
  ordered)
    if mkdir "$FAR/once" 2>/dev/null; then
        export BOCK_TEST_ADMIT_GATE="$FAR/gate" BOCK_TEST_FOLLOW_GATE="$FAR/follow"
        "$BIN" far | while IFS= read -r line; do
            printf '%s\n' "$line" >> "$FAR/frames"
            printf '%s\n' "$line"
            case "$line" in '{"output":'*) break;; esac
        done
    else
        tee "$FAR/retry-request" | perl "$FAR/peer" "$BIN" far | tee "$FAR/retry"
    fi
    exit;;
  admit)
    if mkdir "$FAR/once" 2>/dev/null; then
        export BOCK_TEST_ADMIT_GATE="$FAR/gate"
        {
            while IFS= read -r line; do
                printf '%s\n' "$line"
                if test -f "$BOCK_HOME"/jobs/*/admitting; then
                    # Give the peer a round trip to send any premature confirmation.
                    IFS= read -r beat
                    touch "$FAR/cut"
                    break
                fi
            done
        } | perl "$FAR/peer" "$BIN" far
        exit
    fi;;
  follow)
    if ! mkdir "$FAR/once" 2>/dev/null; then
        perl "$FAR/peer" "$BIN" far | tee "$FAR/retry"
        exit
    fi;;
  cut-output|between)
    if mkdir "$FAR/once" 2>/dev/null; then
        # Break only far's stdout. Keep its stdin open while the silent
        # job runs, so checking the wrong fd would really cancel the job.
        "$BIN" far | while IFS= read -r line; do
            printf '%s\n' "$line"
            if test "$line" = '"started"'; then
                touch "$FAR/cut"
                break
            fi
        done
        exit
    fi
    perl "$FAR/peer" "$BIN" far | tee "$FAR/retry"
    exit;;
  ignored) export BOCK_TEST_FAR_HELPER=1; exec perl "$FAR/peer" "$TEST_EXE" --nocapture --exact far_reaps_with_ignored_sigchld;;
  late)
    # Accept the request before delaying startup. Otherwise a busy host can
    # time out during login, before there is even a submission to resume.
    exec perl "$FAR/peer" sh -ec '
        echo "{\"bock\":8}"
        read -r hello; IFS= read -r request
        sleep "$DELAY"
        { printf "%s\n" "$hello" "$request"; cat; } | "$BIN" far | { read -r hello; cat; }
    ';;
  forgotten)
    if mkdir "$FAR/once" 2>/dev/null; then
        perl "$FAR/peer" "$BIN" far | {
            read -r hello; echo "$hello"
            read -r beat; echo "$beat"
            cat >/dev/null
            mv "$BOCK_HOME/jobs" "$FAR/forgotten"
        }
        exit
    fi;;
  long|unconfirmed)
    echo '{"bock":8}'
    read -r hello; read -r request
    echo "$request" >> "$FAR/requests"
    read -r beat
    if mkdir "$FAR/once" 2>/dev/null; then
        echo 1700050400000000000 > "$BOCK_TEST_CLOCK"
        test "$MODE" != long || echo '{"heartbeat":true}'
        exit
    fi
    echo '{"end":{"code":0,"reason":"command exited"}}'
    exit;;
  lost)
    perl "$FAR/peer" "$BIN" far | { read -r hello; echo "$hello"; cat >/dev/null; }
    exit;;
  slow) exec sleep 10;;
  banner) echo welcome; echo greeting;;
  version) echo '{"bock":7}'; exit 0;;
  fail) echo 'no route' >&2; exit 255;;
  pending)
    if mkdir "$FAR/once" 2>/dev/null; then
        echo '{"bock":8}'
        read -r hello; read -r request
        printf '%s\n' "$request" > "$FAR/request"
        touch "$FAR/sent"
        while ! test -f "$FAR/go"; do sleep .05; done
        exit 0
    fi;;
  first|blind|junk|down)
    if mkdir "$FAR/once" 2>/dev/null; then
        echo '{"bock":8}'
        read -r hello; read -r request
        if test "$MODE" = blind; then
            printf '%s\n' "$hello" "$request" | perl "$FAR/peer" "$BIN" far >/dev/null
            i=0
            while ! test -s "$FAR/count" && test "$i" -lt 3000; do
                sleep .02
                i=$((i+1))
            done
            test ! -s "$FAR/count" || touch "$FAR/ran-before-retry"
        fi
        test "$MODE" != junk || echo 'not a frame'
        exit 0
    fi
    test "$MODE" != down || exit 255;;
  controls) echo '{"bock":8}'; read -r hello; read -r request; echo '{"end":{"code":3,"reason":"a\u001bb"}}'; exit 0;;
esac
exec perl "$FAR/peer" "$BIN" far
"##,
        );
        private(&ssh, 0o700);
        p
    }
    fn cmd(&self, args: &[&str]) -> Command {
        let mut c = self.local.cmd();
        c.env("BOCK_SSH", self.local.root.join("ssh"))
            .env("FAR", &self.far.root)
            .env("BOCK_TEST_RETRY_MS", "70")
            .env("BOCK_TEST_SILENCE_MS", "2000")
            .env("BOCK_TEST_LEASE_MS", "5000")
            .env("BOCK_TEST_EXTENDED_MS", "18000")
            .args(args.first().filter(|&&s| s == "run").map(|_| "run"))
            .args((args.first() == Some(&"run") && args.contains(&"--on")).then_some("--no-copy"))
            .args(&args[usize::from(args.first() == Some(&"run"))..]);
        c
    }
    fn run(&self, script: &str) -> Command {
        self.cmd(&["run", "--on", "studio", "--", "sh", "-c", script])
    }
    fn connections(&self) -> Vec<i32> {
        self.ids("connections")
    }
    fn ids(&self, name: &str) -> Vec<i32> {
        fs::read_to_string(self.far.root.join(name))
            .unwrap_or_default()
            .lines()
            .filter_map(|n| n.parse().ok())
            .collect()
    }
    fn peer(&self) -> i32 {
        until(|| !self.ids("peers").is_empty());
        self.ids("peers")[0]
    }
    fn dir(&self) -> std::path::PathBuf {
        self.far
            .state
            .join("jobs")
            .join(self.far.find("sh")["id"].as_str().unwrap())
    }
    fn reattached(&self) {
        // Only follow sends heartbeats. A new ssh pid or greeting isn't enough.
        until_named("retry heartbeat", || {
            fs::read_to_string(self.far.root.join("retry"))
                .is_ok_and(|s| s.lines().any(|line| line == r#"{"heartbeat":true}"#))
        });
    }
    fn release(&self) {
        write(&self.far.root.join("go"), "")
    }
}
struct Running(Option<Child>);
impl Running {
    fn start(cmd: &mut Command) -> Self {
        Self(Some(
            cmd.stdout(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap(),
        ))
    }
    fn child(&mut self) -> &mut Child {
        self.0.as_mut().unwrap()
    }
    fn end(mut self, code: i32) -> Output {
        check(self.0.take().unwrap().wait_with_output().unwrap(), code)
    }
}
impl Drop for Running {
    fn drop(&mut self) {
        if let Some(c) = &mut self.0 {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}
fn check(o: Output, code: i32) -> Output {
    assert_eq!(
        o.status.code(),
        Some(code),
        "{}",
        String::from_utf8_lossy(&o.stderr)
    );
    o
}
fn call(cmd: &mut Command, code: i32) -> Output {
    check(cmd.output().unwrap(), code)
}
fn says(o: &Output, s: &str) {
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.contains(s), "{err}");
}
fn elapsed(ms: u64) {
    let start = Instant::now();
    until(|| start.elapsed() >= Duration::from_millis(ms))
}
const GATE: &str =
    "echo $$ > ready; printf first; while ! test -f go; do sleep .05; done; printf last";

#[test]
fn far_reaps_with_ignored_sigchld() {
    if std::env::var_os("BOCK_TEST_FAR_HELPER").is_some() {
        use std::os::unix::process::CommandExt;
        println!(); // Terminate the test harness banner before the hello.
        // SAFETY: this dedicated ssh helper replaces itself immediately.
        unsafe { libc::signal(libc::SIGCHLD, libc::SIG_IGN) };
        panic!("{}", Command::new(BIN).arg("far").exec());
    }
    let p = Pair::new();
    let mut cmd = p.run("exit 3");
    cmd.env("MODE", "ignored")
        .env("TEST_EXE", std::env::current_exe().unwrap());
    says(&call(&mut cmd, 3), "command exited");
    assert_eq!(p.connections().len(), 1);
}
#[test]
fn stream_and_codes() {
    let p = Pair::new();
    let o=call(&mut p.run("if read x; then exit 4; fi; printf a; dd if=/dev/zero bs=1048576 count=1 2>/dev/null; printf b >&2; printf %s,$BOCK_MEM_GB $BOCK_CPU"),0);
    assert_eq!(o.stdout.len(), 1048581);
    assert_eq!(o.stdout[0], b'a');
    assert!(o.stdout[1..1048577].iter().all(|n| *n == 0));
    assert_eq!(&o.stdout[1048577..], b"b5,6");
    call(&mut p.run("exit 3"), 3);
    call(&mut p.run("kill -TERM $$"), 143);
    call(
        &mut p.cmd(&["run", "--on", "studio", "--", "./missing"]),
        127,
    );
    call(
        &mut p.cmd(&["run", "--on", "studio", "--cpu", "11", "--", "true"]),
        2,
    );
}

#[test]
fn cut_waiting_running_and_finished() {
    for stage in ["waiting", "running", "finished"] {
        let p = Pair::new();
        write(
            &p.far.state.join("room.toml"),
            "cpu=10\nmem_gb=12\n[things]\nsimulator=1",
        );
        let mut blocker = (stage == "waiting").then(|| {
            p.far
                .spawn("blocker", &["--alone"], "echo $$ > held; exec sleep 60")
        });
        if blocker.is_some() {
            p.far.pid("held");
        }
        let mut run = Running::start(
            p.cmd(&[
                "run",
                "--on",
                "studio",
                "--use",
                "simulator",
                "--",
                "sh",
                "-c",
                &format!("echo $BOCK_SIMULATOR >> count; {GATE}"),
            ])
            .env("MODE", "follow"),
        );
        let dir = p.dir();
        let mut prefix = vec![];
        if stage != "waiting" {
            prefix.resize(5, 0);
            run.child()
                .stdout
                .as_mut()
                .unwrap()
                .read_exact(&mut prefix)
                .unwrap();
        }
        let stopped = Stopped::new(p.peer());
        if stage == "finished" {
            p.release();
            until(|| dir.join("result.json").exists());
        }
        stopped.kill();
        if stage != "finished" {
            p.reattached();
            assert_eq!(p.far.find("sh")["running"], stage == "running");
        }
        if let Some(ref mut b) = blocker {
            signal(b.child.id() as i32, libc::SIGTERM);
            b.end(143);
        }
        p.release();
        let o = run.end(0);
        notices(&o, dir.file_name().unwrap().to_str());
        prefix.extend(o.stdout);
        assert!(p.connections().len() >= 2);
        assert_eq!(prefix, b"firstlast");
        assert_eq!(fs::read(p.far.root.join("count")).unwrap(), b"1\n");
    }
}
#[test]
fn admission_before_started_and_output() {
    let p = Pair::new();
    let lock = |name| {
        let f = fs::File::create(p.far.root.join(name)).unwrap();
        f.lock().unwrap();
        f
    };
    let admit = lock("gate");
    let follow = lock("follow");
    let run = Running::start(
        p.run(GATE)
            .env("MODE", "ordered")
            .env("BOCK_TEST_SILENCE_MS", "15000")
            .env("BOCK_TEST_LEASE_MS", "30000"),
    );
    until(|| {
        fs::read_dir(p.far.state.join("jobs"))
            .is_ok_and(|mut jobs| jobs.any(|d| d.unwrap().path().join("unconfirmed").exists()))
    });
    drop(admit);
    p.far.pid("ready");
    let dir = p.dir();
    until(|| fs::metadata(dir.join("output")).unwrap().len() == 5);
    drop(follow);
    p.reattached();
    p.release();
    let o = run.end(0);
    assert_eq!(o.stdout, b"firstlast");
    let frames = fs::read_to_string(p.far.root.join("frames")).unwrap();
    let mut lines = frames.lines();
    assert_eq!(lines.next(), Some(r#"{"bock":8}"#));
    assert_eq!(lines.next(), Some(r#"{"heartbeat":true}"#), "{frames}");
    assert!(lines.any(|l| l == r#""started""#), "{frames}");
    assert!(lines.any(|l| l == r#"{"output":5}"#), "{frames}");
    let retry = fs::read_to_string(p.far.root.join("retry-request")).unwrap();
    let req: Value = serde_json::from_str(retry.lines().nth(1).unwrap()).unwrap();
    assert_eq!(req["id"], dir.file_name().unwrap().to_str().unwrap());
    assert!(req["run"].is_null());
}

#[test]
fn cut_before_admission() {
    let p = Pair::new();
    let gate = p.far.root.join("gate");
    let lock = fs::File::create(&gate).unwrap();
    lock.lock().unwrap();
    let mut run = Running::start(p.run("echo once >> count; printf ok").env("MODE", "admit"));
    let count = p.far.root.join("count");
    until(|| count.exists() || run.child().try_wait().unwrap().is_some());
    drop(lock);
    assert_eq!(run.end(0).stdout, b"ok");
    assert!(p.connections().len() >= 2);
    assert!(p.far.root.join("cut").exists());
    assert_eq!(fs::read(count).unwrap(), b"once\n");
}
#[test]
fn cut_before_answer() {
    for mode in ["first", "blind"] {
        let p = Pair::new();
        let o = call(
            p.run("echo once >> count; printf ok")
                .env("MODE", mode)
                .env("BOCK_LABEL", "retry-mark")
                .env("BOCK_TEST_SILENCE_MS", "65000")
                .env("BOCK_TEST_LEASE_MS", "65000"),
            0,
        );
        assert_eq!(o.stdout, b"ok");
        let line: Value =
            serde_json::from_slice(&fs::read(p.far.state.join("history.jsonl")).unwrap()).unwrap();
        let path = p
            .far
            .state
            .join("jobs")
            .join(line["job"]["id"].as_str().unwrap());
        let req: Value =
            serde_json::from_slice(&fs::read(path.join("request.json")).unwrap()).unwrap();
        assert_eq!(req["label"], "retry-mark");
        assert_eq!(line["job"]["label"], "retry-mark");
        if mode == "blind" {
            assert!(p.far.root.join("ran-before-retry").exists());
        }
        assert_eq!(p.connections().len(), 2);
        assert_eq!(fs::read(p.far.root.join("count")).unwrap(), b"once\n");
    }
}
#[test]
fn retry_gets_waiting_job_error() {
    let p = Pair::new();
    write(
        &p.far.state.join("room.toml"),
        "cpu=10\nmem_gb=12\n[things]\nsimulator=1",
    );
    let mut blocker = p
        .far
        .spawn("blocker", &["--alone"], "echo $$ > held; exec sleep 60");
    p.far.pid("held");
    let run = Running::start(
        p.cmd(&[
            "run",
            "--on",
            "studio",
            "--use",
            "simulator",
            "--",
            "sh",
            "-c",
            "touch bad",
        ])
        .env("MODE", "follow"),
    );
    let dir = p.dir();
    let waiting = p.far.find("sh");
    assert!(waiting["since"].as_u64().unwrap() > 0);
    assert_eq!(waiting["since"], waiting["queued"]);
    Stopped::new(p.peer()).kill();
    p.reattached();
    p.far.room(10, 12);
    says(&run.end(2), "--use simulator");
    assert!(dir.join("result.json").exists());
    assert!(!p.far.root.join("bad").exists());
    signal(blocker.child.id() as i32, libc::SIGTERM);
    blocker.end(143);
}
#[test]
fn retry_refusal_is_uncertain() {
    let p = Pair::new();
    let mut first = far_request(&p);
    let stopped = Stopped::new(first.child().id() as i32);
    let mut r = Running::start(
        p.run("echo once >> count")
            .env("MODE", "pending")
            .env("BOCK_TEST_SILENCE_MS", "30000"),
    );
    until(|| p.far.root.join("sent").exists());
    // Deliver the submission to a separate far process that survives the disconnect.
    let request = fs::read(p.far.root.join("request")).unwrap();
    first
        .child()
        .stdin
        .take()
        .unwrap()
        .write_all(&request)
        .unwrap();
    write(&p.far.state.join("room.toml"), "cpu =");
    p.release();
    let out = r.0.take().unwrap().wait_with_output().unwrap();
    p.far.room(10, 12);
    drop(stopped);
    first.end(0);
    until(|| p.far.root.join("count").exists() && p.far.empty());
    assert_eq!(fs::read(p.far.root.join("count")).unwrap(), b"once\n");
    says(&check(out, 76), "room.toml");
    drop(p);
    let p = Pair::new();
    says(
        &call(p.run("exit 2").env("MODE", "first"), 2),
        "command exited",
    );
    assert_eq!(p.connections().len(), 2);
}
#[test]
fn local_follow_after_cleanup() {
    let p = Pair::new();
    let h = &p.local;
    let mut r = Running::start(
        h.cmd()
            .args(["run", "--", "sh", "-c", GATE])
            .env("BOCK_TEST_LEASE_MS", "30000"),
    );
    r.child()
        .stdout
        .as_mut()
        .unwrap()
        .read_exact(&mut [0; 5])
        .unwrap();
    let stopped = Stopped::new(r.child().id() as i32);
    let dir = h
        .state
        .join("jobs")
        .join(h.find("sh")["id"].as_str().unwrap());
    write(&h.root.join("go"), "");
    until(|| dir.join("result.json").exists() && h.empty());
    fs::File::open(&dir)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(90000))
        .unwrap();
    h.call(&["status"], 0);
    assert!(!dir.exists());
    drop(stopped);
    r.end(76);
}
#[test]
fn disconnect_is_not_cancel() {
    for sig in [libc::SIGTERM, libc::SIGHUP] {
        let p = Pair::new();
        let r = Running::start(&mut p.run(GATE));
        p.far.pid("ready");
        // A silence timeout may already have replaced the first connection.
        let mut before = 0;
        until(|| {
            let peers = p.ids("peers");
            let Some(&pid) = peers.last() else {
                return false;
            };
            before = p.connections().len();
            if before != peers.len() || !live(pid) {
                return false;
            }
            assert!(pid > 1);
            // SAFETY: positive PID of the newest peer in this fixture.
            if unsafe { libc::kill(pid, sig) } == 0 {
                return true;
            }
            let error = std::io::Error::last_os_error();
            assert_eq!(error.raw_os_error(), Some(libc::ESRCH));
            false
        });
        until(|| p.connections().len() > before);
        p.release();
        assert_eq!(r.end(0).stdout, b"firstlast");
    }
}

fn far_request(p: &Pair) -> Running {
    let mut cmd = p.far.cmd();
    let mut r = Running::start(
        cmd.env("HOME", &p.far.root)
            .arg("far")
            .stdin(Stdio::piped()),
    );
    let mut hello = String::new();
    BufReader::new(r.child().stdout.as_mut().unwrap())
        .read_line(&mut hello)
        .unwrap();
    assert_eq!(hello, "{\"bock\":8}\n");
    r.child()
        .stdin
        .as_mut()
        .unwrap()
        .write_all(hello.as_bytes())
        .unwrap();
    r
}
fn submit(r: &mut Running, id: &str, cmd: &str) {
    let request = json!({"id":id,"offset":0,"run":{"project":"shop","what":"test","args":["sh","-c",cmd],"priority":"normal","alone":false,"limit":{"secs":10,"nanos":0},"env":{}}});
    writeln!(r.child().stdin.as_mut().unwrap(), "{request}").unwrap();
}
fn answer(mut r: Running, code: i32) {
    let mut data = String::new();
    r.child()
        .stdout
        .as_mut()
        .unwrap()
        .read_to_string(&mut data)
        .unwrap();
    r.end(0);
    let end: Value = serde_json::from_str(data.lines().last().unwrap()).unwrap();
    assert_eq!(end["end"]["code"], code, "{data}");
}
#[test]
fn program_repeated_flags() {
    let h = Home::new();
    for opts in [
        &["--program=bad/name", "--program", "shop"][..],
        &["--program", "bad/name", "--program="],
        &["--program=shop", "--program=bad/name"],
    ] {
        let args = [&["run"], opts, &["--", "true"]].concat();
        says(&h.call(&args, 2), "program");
    }
}

#[test]
fn program_replay() {
    let p = Pair::new();
    for (id, name) in [
        ("abcd1234", None),
        ("abcd1235", Some("shop")),
        ("abcd1236", Some("")),
    ] {
        let mut request = json!({"id":id,"offset":0,"run":{"project":"shop","what":"test","args":["true"],"priority":"normal","alone":false,"limit":{"secs":10,"nanos":0},"env":{}}});
        if let Some(s) = name {
            request["run"]["program"] = s.into();
        }
        for _ in 0..2 {
            let mut r = far_request(&p);
            writeln!(r.child().stdin.as_mut().unwrap(), "{request}").unwrap();
            answer(r, 0);
            let expected = name.filter(|s| !s.is_empty()).map(Value::from);
            assert_eq!(saved_request(&p.far, id).get("program"), expected.as_ref());
        }
    }
}

fn saved_request(home: &Home, id: &str) -> Value {
    let path = home.state.join("jobs").join(id).join("request.json");
    serde_json::from_slice(&fs::read(path).unwrap()).unwrap()
}

#[test]
fn program_metadata() {
    for remote in [false, true] {
        let p = Pair::new();
        let (home, on) = if remote {
            (&p.far, &["--on", "studio"][..])
        } else {
            (&p.local, &[][..])
        };
        let query = |action| {
            let out = call(&mut p.cmd(&[&[action, "--json"][..], on].concat()), 0);
            serde_json::from_slice::<Value>(&out.stdout).unwrap()
        };
        let run = |opts: &[&str]| {
            p.cmd(
                &[
                    &["run"][..],
                    on,
                    opts,
                    &["--", "sh", "-c", "TOKEN=abc123 exec sleep 60"],
                ]
                .concat(),
            )
        };
        for bad in ["-test", ".test", "a/b", "bad name", "é", &"a".repeat(41)] {
            says(&call(&mut run(&["--program", bad]), 2), "program");
        }
        assert!(p.connections().is_empty());
        for (opts, want) in [
            (&[][..], Some("sleep")),
            (&["--program", "Shop.1_+-"][..], Some("Shop.1_+-")),
            (&["--program", ""][..], None),
            (&["--program=shop", "--program="][..], None),
            (&["--program=", "--program=7"][..], Some("7")),
        ] {
            home.call(&["pause", "1h"], 0);
            let job = Running::start(&mut run(opts));
            let entry = home.find("sh");
            let expected = want.map(Value::from);
            assert_eq!(entry.get("program"), expected.as_ref());
            let request = saved_request(home, entry["id"].as_str().unwrap());
            assert_eq!(request.get("program"), expected.as_ref());
            assert_eq!(
                query("status")["waiting"][0].get("program"),
                expected.as_ref()
            );
            home.call(&["resume"], 0);
            until(|| home.status()["running"][0]["id"] == entry["id"]);
            assert_eq!(
                query("status")["running"][0].get("program"),
                expected.as_ref()
            );
            call(&mut p.cmd(&["cancel", entry["id"].as_str().unwrap()]), 0);
            job.end(143);
            let history = fs::read_to_string(home.state.join("history.jsonl")).unwrap();
            let last: Value = serde_json::from_str(history.lines().last().unwrap()).unwrap();
            assert_eq!(last["job"].get("program"), expected.as_ref());
            let row = &query("history")["recent"][0];
            assert_eq!(row["id"], entry["id"]);
            assert_eq!(row.get("program"), expected.as_ref());
        }
    }
}

#[test]
fn label_validation() {
    let p = Pair::new();
    for (field, label) in [
        ("label", "bad\n".to_owned()),
        ("label", "é".repeat(129)),
        ("program", "bad/name".to_owned()),
    ] {
        if field == "label" {
            call(p.run("touch bad").env("BOCK_LABEL", &label), 2);
        }
        assert!(p.connections().is_empty());
        let mut r = far_request(&p);
        let request = json!({"id":"abcd1234","offset":0,"run":{"project":"shop","what":"test",(field):label,"args":["touch","bad"],"priority":"normal","alone":false,"limit":{"secs":10,"nanos":0},"env":{}}});
        writeln!(r.child().stdin.as_mut().unwrap(), "{request}").unwrap();
        let reply: Value = serde_json::from_slice(&r.end(0).stdout).unwrap();
        assert_eq!(reply["refused"]["code"], 2, "{reply}");
        assert!(!p.far.state.join("jobs/abcd1234").exists());
    }
    assert!(!p.far.root.join("bad").exists());
}
#[test]
fn things_replay_identity() {
    let p = Pair::new();
    write(
        &p.far.state.join("room.toml"),
        "cpu=10\nmem_gb=12\n[things]\nsimulator=1\nphone=1",
    );
    for (name, code) in [("simulator", 0), ("simulator", 0), ("phone", 76)] {
        let mut r = far_request(&p);
        let request = json!({"id":"abcd1234","offset":0,"run":{"project":"shop","what":"test","args":["sh","-c","echo $BOCK_SIMULATOR >> count"],"priority":"normal","alone":false,"limit":{"secs":10,"nanos":0},"env":{},"use":name}});
        writeln!(r.child().stdin.as_mut().unwrap(), "{request}").unwrap();
        answer(r, code);
    }
    assert_eq!(fs::read(p.far.root.join("count")).unwrap(), b"1\n");
}
#[test]
fn output_states() {
    let p = Pair::new();
    let h = &p.far;
    let check_state = |id: &str, state: &str, output: &str| {
        let expected = json!({"version":1,"id":id,"state":state,"output":output,"cut":false});
        let args = ["output", "--json", "--tail", "65536", id];
        let expected = format!("{expected}\n");
        assert_eq!(h.call(&args, 0).stdout, expected.as_bytes());
        for i in [1, 2, 4, 5] {
            let (before, after) = args.split_at(i);
            let args = [before, &["--on", "studio"], after].concat();
            assert_eq!(call(&mut p.cmd(&args), 0).stdout, expected.as_bytes());
        }
        call(&mut p.cmd(&["output", id, "--on"]), 2);
        call(&mut p.cmd(&["output", "--on", "a", id, "--on", "b"]), 2);
    };
    check_state("aaaaaaaa", "gone", "");
    assert!(!h.state.join("lock").exists());
    h.call(&["pause", "1h"], 0);
    let run = Running::start(&mut p.run(GATE));
    let dir = p.dir();
    let id = dir.file_name().unwrap().to_str().unwrap();
    check_state(id, "waiting", "");
    h.call(&["resume"], 0);
    until(|| fs::read(dir.join("output")).is_ok_and(|v| v == b"first"));
    check_state(id, "running", "first");
    p.release();
    assert_eq!(run.end(0).stdout, b"firstlast");
    check_state(id, "finished", "firstlast");
    let path = dir.join("output");
    for data in [&b"abc\r\nx\r\x01"[..], b"abc\r\n", &vec![1; 262144]] {
        fs::write(&path, data).unwrap();
        for json in [false, true] {
            let mut args = vec!["output", "--on", "studio", "--tail", "262144", id];
            if json {
                args.push("--json");
            }
            let out = call(p.cmd(&args).env("BOCK_TEST_SILENCE_MS", "15000"), 0);
            if json {
                let v: Value = serde_json::from_slice(&out.stdout).unwrap();
                assert_eq!(v["output"].as_str().unwrap().as_bytes(), data);
            } else {
                assert_eq!(out.stdout, data);
            }
        }
    }
    fs::remove_file(&path).unwrap();
    check_state(id, "gone", "");
}
#[test]
fn output_wait() {
    let p = Pair::new();
    let run = call(
        &mut p.cmd(&[
            "run", "--on", "studio", "--for", "1s", "--", "sh", "-c", GATE,
        ]),
        75,
    );
    let dir = p.dir();
    let id = dir.file_name().unwrap().to_str().unwrap();
    let record = p.local.state.join(format!("calls/{id}.json"));
    let before = fs::read(&record).unwrap();
    let lease = || dir.join("lease").metadata().unwrap().modified().unwrap();
    let stamp = lease();
    until(|| fs::read(dir.join("output")).is_ok_and(|v| v == b"first"));
    assert_eq!(
        call(&mut p.cmd(&["output", id, "--on", "studio"]), 0).stdout,
        b"first"
    );
    assert_eq!(lease(), stamp);
    assert_eq!(fs::read(record).unwrap(), before);
    assert!(!dir.join("cancel").exists());
    p.release();
    let rest = call(&mut p.cmd(&["wait", id]), 0);
    assert_eq!([run.stdout, rest.stdout].concat(), b"firstlast");
}
#[test]
fn history_remote() {
    let p = Pair::new();
    call(&mut p.run("true"), 0);
    for flag in [vec![], vec!["--json"]] {
        let mut args = vec!["history"];
        args.extend(flag);
        let expected = p.far.call(&args, 0);
        args.extend(["--on", "studio"]);
        let out = call(&mut p.cmd(&args), 0);
        assert_eq!(out.stdout, expected.stdout);
        assert!(String::from_utf8(out.stdout).unwrap().contains("sh"));
    }
}
#[test]
fn active_call_survives_cleanup() {
    for remote in [true, false] {
        let p = Pair::new();
        let target = if remote { &p.far } else { &p.local };
        target.call(&["pause", "2h"], 0);
        let mut cmd = if remote {
            p.run("true")
        } else {
            p.cmd(&["run", "--", "sh", "-c", "true"])
        };
        let run = Running::start(&mut cmd);
        let job = target.find("sh");
        let id = job["id"].as_str().unwrap();
        let path = p.local.state.join(format!("calls/{id}.json"));
        for ext in ["json", "pin"] {
            fs::File::open(path.with_extension(ext))
                .unwrap()
                .set_modified(SystemTime::now() - Duration::from_secs(180000))
                .unwrap();
        }
        p.local.call(&["status"], 0);
        let retained = path.exists();
        if retained {
            call(&mut p.cmd(&["cancel", id]), 0);
        } else {
            target.call(&["cancel", id], 0);
        }
        run.end(143);
        assert!(retained, "remote={remote}");
    }
}
#[test]
fn long_wait_retry() {
    for (mode, code, count) in [("unconfirmed", 76, 1), ("long", 0, 2)] {
        let p = Pair::new();
        let path = p.local.root.join("clock");
        write(&path, "1700000000000000000");
        let out = call(
            p.run("true").env("MODE", mode).env("BOCK_TEST_CLOCK", path),
            code,
        );
        if code == 76 {
            says(&out, "may no longer know this job");
        }
        let requests = fs::read_to_string(p.far.root.join("requests")).unwrap();
        assert_eq!(requests.lines().count(), count);
        let mut lines = requests
            .lines()
            .map(|s| serde_json::from_str::<Value>(s).unwrap());
        let mut first = lines.next().unwrap();
        assert!(first["run"].is_object());
        if mode == "long" {
            first["run"] = Value::Null;
            assert_eq!(lines.next().unwrap(), first);
        }
    }
}
#[test]
fn forgotten_after_confirmation() {
    let p = Pair::new();
    let out = call(p.run("echo ran >> count").env("MODE", "forgotten"), 76);
    says(&out, "not known there");
    assert_eq!(
        fs::read_to_string(p.far.root.join("count")).unwrap(),
        "ran\n"
    );
    assert_eq!(p.connections().len(), 2);
}
#[test]
fn lost_pause_answer() {
    let p = Pair::new();
    for (args, paused) in [
        (&["pause", "--on", "studio", "2h"][..], true),
        (&["resume", "--on", "studio"][..], false),
    ] {
        let n = p.connections().len();
        call(p.cmd(args).env("MODE", "fail"), 2);
        let out = call(p.cmd(args).env("MODE", "lost"), 76);
        says(
            &out,
            "may have taken effect; look at bock status --on studio",
        );
        assert_eq!(p.connections().len(), n + 2);
        assert_eq!(p.far.status().get("paused_until").is_some(), paused);
    }
}
#[test]
fn pause_remote() {
    let p = Pair::new();
    call(&mut p.cmd(&["pause", "--on", "studio", "2h"]), 0);
    assert!(p.far.status()["paused_until"].is_u64());
    assert!(p.local.status().get("paused_until").is_none());
    call(&mut p.cmd(&["resume", "--on", "studio"]), 0);
    assert!(p.far.status().get("paused_until").is_none());
}
#[test]
fn things_wire_mismatch() {
    let p = Pair::new();
    let message = "different versions of bock";
    says(&call(p.run("touch bad").env("MODE", "version"), 2), message);
    let mut r = Running::start(
        p.far
            .cmd()
            .env("HOME", &p.far.root)
            .arg("far")
            .stdin(Stdio::piped()),
    );
    let mut hello = String::new();
    BufReader::new(r.child().stdout.as_mut().unwrap())
        .read_line(&mut hello)
        .unwrap();
    assert_eq!(hello, "{\"bock\":8}\n");
    let payload = json!({"id":"abcd1234","offset":0,"run":{"project":"shop","what":"test","args":["touch","bad"],"priority":"normal","alone":false,"limit":{"secs":10,"nanos":0},"env":{}}});
    writeln!(
        r.child().stdin.as_mut().unwrap(),
        "{{\"bock\":7}}\n{payload}"
    )
    .unwrap();
    says(&r.end(2), message);
    assert!(!p.far.root.join("bad").exists());
    assert!(!p.far.state.join("jobs/abcd1234").exists());
}
#[test]
fn concurrent_replay() {
    let p = Pair::new();
    for i in 0..20 {
        let id = format!("{i:08x}");
        let cmd = format!("echo {i} >> count");
        let mut a = far_request(&p);
        let mut b = far_request(&p);
        submit(&mut a, &id, &cmd);
        submit(&mut b, &id, &cmd);
        answer(a, 0);
        answer(b, 0);
        let mut again = far_request(&p);
        submit(&mut again, &id, &cmd);
        answer(again, 0);
        let mut bad = far_request(&p);
        submit(&mut bad, &id, "echo bad >> count");
        answer(bad, 76);
        assert_eq!(
            fs::read_to_string(p.far.root.join("count"))
                .unwrap()
                .lines()
                .count(),
            i + 1
        );
    }
}
#[test]
fn eof_is_only_lease_loss() {
    let p = Pair::new();
    let mut r = far_request(&p);
    submit(&mut r, "ab12ab12", "echo $$ > ready; exec sleep 60");
    let pid = p.far.pid("ready");
    let dir = p.far.state.join("jobs/ab12ab12");
    drop(r.child().stdin.take());
    until(|| r.child().try_wait().unwrap().is_some());
    assert!(!dir.join("cancel").exists());
    until(|| p.far.empty());
    assert!(!live(pid));
    assert!(
        fs::read_to_string(dir.join("result.json"))
            .unwrap()
            .contains("caller gone")
    );
}
#[test]
fn killed_or_interrupted() {
    for kill in [true, false] {
        let p = Pair::new();
        let mut r = Running::start(&mut p.run("printf again; echo $$ > ready; exec sleep 60"));
        let pid = p.far.pid("ready");
        let ssh = p.connections()[0];
        let dir = p.dir();
        if kill {
            r.child()
                .stdout
                .as_mut()
                .unwrap()
                .read_exact(&mut [0; 5])
                .unwrap();
            r.child().kill().unwrap();
            r.child().wait().unwrap();
            until(|| p.far.empty());
            let id = dir.file_name().unwrap().to_str().unwrap();
            let o = call(&mut p.cmd(&["wait", id]), 143);
            says(&o, "caller gone");
            assert_eq!(o.stdout, b"again");
        } else {
            signal(r.child().id() as i32, libc::SIGINT);
            says(&r.end(143), "cancelled");
        }
        until(|| !live(ssh));
        assert!(!live(pid));
        assert!(p.far.empty());
    }
}
#[test]
fn silent_peer() {
    let p = Pair::new();
    let mut r = Running::start(p.run(GATE).env("BOCK_TEST_LEASE_MS", "4500"));
    p.far.pid("ready");
    let stopped = Stopped::new(p.peer());
    until(|| p.connections().len() > 1 || r.child().try_wait().unwrap().is_some());
    if !live(p.peer()) {
        std::mem::forget(stopped);
    } else {
        drop(stopped)
    }
    p.release();
    assert_eq!(r.end(0).stdout, b"firstlast");
    assert_eq!(p.connections().len(), 2);
}
#[test]
fn stalled_stdout() {
    let p = Pair::new();
    let r=Running::start(p.run("dd if=/dev/zero bs=1048576 count=3 2>/dev/null; echo $$ > ready; while ! test -f go; do sleep .05; done").env("BOCK_TEST_LEASE_MS","1600"));
    let pid = p.far.pid("ready");
    elapsed(2600);
    let alive = live(pid);
    p.release();
    assert_eq!(r.end(0).stdout.len(), 3145728);
    assert!(alive);
    assert_eq!(p.connections().len(), 1);
}
#[test]
fn handshake_and_frames() {
    for (mode, code, count) in [
        ("banner", 0, 1),
        ("fail", 2, 1),
        ("version", 2, 1),
        ("junk", 0, 2),
        ("controls", 3, 1),
    ] {
        let p = Pair::new();
        let o = call(p.run("true").env("MODE", mode), code);
        if mode == "fail" {
            says(&o, "no route")
        }
        if mode == "controls" {
            assert!(!o.stderr.contains(&27));
        }
        assert_eq!(p.connections().len(), count);
    }
}
#[test]
fn restart() {
    let p = Pair::new();
    let mut a = Running::start(&mut p.cmd(&[
        "run",
        "--on",
        "studio",
        "--alone",
        "--what",
        "one",
        "--",
        "sh",
        "-c",
        "echo once >> count; echo $$ > ready; exec sleep 60",
    ]));
    let pid = p.far.pid("ready");
    let b = Running::start(&mut p.run("echo twice >> count"));
    p.far.find("sh");
    let peers: Vec<_> = p.ids("peers").into_iter().map(Stopped::new).collect();
    let mut q = p.far.queue();
    for entry in q["jobs"].as_array_mut().unwrap() {
        let keeper = Stopped::new(entry["keeper"].as_i64().unwrap() as i32);
        if let Some(guard) = entry["guard"]["pid"].as_i64() {
            let guard = Stopped::new(guard as i32);
            signal(pid, libc::SIGKILL);
            guard.kill();
        }
        keeper.kill();
        entry["boot"] = json!("before");
    }
    write(&p.far.state.join("queue.json"), &q.to_string());
    for peer in peers {
        peer.kill()
    }
    until(|| a.child().try_wait().unwrap().is_some());
    says(&a.end(76), "lost, it may have done part of its work");
    says(&b.end(76), "never started, safe to run again");
    assert_eq!(fs::read(p.far.root.join("count")).unwrap(), b"once\n");
}
fn notices(o: &Output, id: Option<&str>) {
    let log = std::str::from_utf8(&o.stderr).unwrap();
    let lines: Vec<_> = log
        .lines()
        .filter_map(|l| l.strip_prefix("bock: started "))
        .collect();
    assert_eq!(lines, id.into_iter().collect::<Vec<_>>(), "{log}");
    assert!(
        !log.lines().last().unwrap().starts_with("bock: started "),
        "{log}"
    );
}

fn launch(p: &Pair, far: bool) -> Command {
    let mut c = p.cmd(&["run"]);
    if far {
        c.args(["--on", "studio", "--no-copy"]);
    }
    c
}
#[test]
fn started_order() {
    for far in [false, true] {
        let p = Pair::new();
        let (mut read, write) = std::io::pipe().unwrap();
        let code = launch(&p, far)
            .args(["--", "sh", "-c", "echo $BOCK_JOB; \"$BIN\" run -- true"])
            .stdout(write.try_clone().unwrap())
            .stderr(write)
            .status()
            .unwrap();
        assert!(code.success());
        let mut log = String::new();
        read.read_to_string(&mut log).unwrap();
        let lines: Vec<_> = log.lines().collect();
        assert_eq!(lines.len(), 3, "{log}");
        assert_eq!(lines[0], format!("bock: started {}", lines[1]));
        assert_eq!(lines[2], "bock: command exited (0)");
    }
}
#[test]
fn started_after_pause() {
    for far in [false, true] {
        let p = Pair::new();
        let h = if far { &p.far } else { &p.local };
        h.call(&["pause", "1m"], 0);
        let log = h.root.join("err");
        let mut job = launch(&p, far)
            .args([
                "--limit",
                "10s",
                "--",
                "sh",
                "-c",
                "while ! test -f go; do sleep .05; done",
            ])
            .stderr(fs::File::create(&log).unwrap())
            .spawn()
            .unwrap();
        let entry = h.find("sh");
        let id = entry["id"].as_str().unwrap();
        elapsed(200);
        assert!(fs::read(&log).unwrap().is_empty());
        h.call(&["resume"], 0);
        until(|| fs::metadata(&log).unwrap().len() > 0);
        let first = fs::read_to_string(&log).unwrap();
        write(&h.root.join("go"), "");
        assert!(job.wait().unwrap().success());
        assert_eq!(first, format!("bock: started {id}\n"));
    }
}
#[test]
fn started_codes() {
    for far in [false, true] {
        let p = Pair::new();
        let h = if far { &p.far } else { &p.local };
        for (args, code) in [
            (&["--", "true"][..], 0),
            (&["--", "."], 126),
            (&["--", "./no-such-command"], 127),
            (&["--limit", "1s", "--", "sleep", "10"], 143),
            (&["--cpu", "999", "--", "true"], 2),
        ] {
            let o = call(launch(&p, far).args(args), code);
            let log = String::from_utf8_lossy(&o.stderr);
            let id = log.lines().next().unwrap().strip_prefix("bock: started ");
            assert_eq!(id.is_some(), code != 2, "{log}");
            notices(&o, id);
            if let Some(id) = id {
                assert!(h.state.join("jobs").join(id).join("started").is_file());
            }
        }
    }
}
#[test]
fn started_reconnect() {
    let p = Pair::new();
    let r = Running::start(
        p.run("while ! test -f go; do sleep .05; done; echo done")
            .env("MODE", "cut-output")
            .env("BOCK_TEST_SILENCE_MS", "3000")
            .env("BOCK_TEST_LEASE_MS", "9000"),
    );
    until(|| p.far.root.join("cut").exists());
    until(|| {
        fs::read_to_string(p.far.root.join("retry"))
            .is_ok_and(|s| s.contains("\"started\"") || s.contains("\"end\""))
    });
    p.release();
    let o = r.end(0);
    assert_eq!(o.stdout, b"done\n");
    let id = fs::read_dir(p.far.state.join("jobs"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .file_name();
    notices(&o, id.to_str());
}
#[test]
fn silent_broken_pipe() {
    for far in [false, true] {
        for queued in [false, true] {
            let p = Pair::new();
            let h = if far { &p.far } else { &p.local };
            if queued {
                h.call(&["pause", "1m"], 0);
            }
            let mut r = Running::start(launch(&p, far).env("BOCK_TEST_LEASE_MS", "30000").args([
                "--limit",
                "10s",
                "--",
                "sh",
                "-c",
                "echo $$ >ready; exec sleep 15",
            ]));
            let job = h.find("sh");
            let pid = (!queued).then(|| h.pid("ready"));
            drop(r.child().stdout.take());
            let start = Instant::now();
            until(|| {
                r.child().try_wait().unwrap().is_some() || start.elapsed() > Duration::from_secs(5)
            });
            let quick = r.child().try_wait().unwrap().is_some();
            if !quick {
                signal(r.child().id() as i32, libc::SIGTERM);
            }
            let o = r.end(143);
            notices(&o, if queued { None } else { job["id"].as_str() });
            assert!(quick && h.empty());
            assert!(!pid.is_some_and(live));
            assert_eq!(h.root.join("ready").exists(), !queued);
        }
    }
}
#[test]
fn closed_during_login() {
    let p = Pair::new();
    let mut r = Running::start(
        p.run("touch bad")
            .env("MODE", "slow")
            .env("BOCK_TEST_SILENCE_MS", "15000"),
    );
    until(|| !p.connections().is_empty());
    drop(r.child().stdout.take());
    let o = r.end(2);
    says(&o, "interrupted");
    notices(&o, None);
    assert!(!p.far.root.join("bad").exists());
}
#[test]
fn closed_between_connections() {
    let p = Pair::new();
    let mut r = Running::start(
        p.run("echo $$ > ready; exec sleep 10")
            .env("MODE", "between")
            .env("BOCK_TEST_RETRY_MS", "5000")
            .env("BOCK_TEST_LEASE_MS", "3200"),
    );
    let pid = p.far.pid("ready");
    until(|| p.far.root.join("cut").exists() && !live(p.connections()[0]));
    drop(r.child().stdout.take());
    let o = r.end(76);
    says(&o, "disconnected; job will stop when lease expires");
    assert_eq!(p.connections().len(), 1);
    until(|| p.far.empty());
    assert!(!live(pid));
}
fn number(o: &Output) -> &str {
    std::str::from_utf8(&o.stderr)
        .unwrap()
        .split("bock wait --for ")
        .nth(1)
        .unwrap()
        .split_whitespace()
        .nth(1)
        .unwrap()
}
#[test]
fn budget_and_resume() {
    for (far, queued) in [(false, false), (true, false), (true, true), (false, true)] {
        let p = Pair::new();
        let h = if far { &p.far } else { &p.local };
        let mut blocker =
            queued.then(|| h.spawn("block", &["--alone"], "echo $$ > held; exec sleep 60"));
        if queued {
            h.pid("held");
        }
        let mut cmd = p.cmd(&["run", "--for", "1s"]);
        cmd.env("BOCK_TEST_LEASE_MS", "1600");
        if far {
            cmd.args(["--on", "studio", "--no-copy"]);
        }
        let o = call(cmd.args(["--", "sh", "-c", GATE]), 75);
        let id = number(&o);
        if queued {
            notices(&o, None);
        } else if !o.stdout.is_empty()
            || String::from_utf8_lossy(&o.stderr).contains("bock: started ")
        {
            notices(&o, Some(id));
        }
        let lease = h.state.join("jobs").join(id).join("lease");
        elapsed(2100);
        assert!(!lease.parent().unwrap().join("result.json").exists());
        assert_eq!(h.find("sh")["id"], id);
        assert_eq!(fs::metadata(&lease).unwrap().len(), 1);
        if let Some(ref mut b) = blocker {
            signal(b.child.id() as i32, libc::SIGTERM);
            b.end(143);
        }
        h.pid("ready");
        let running = call(&mut p.cmd(&["wait", "--for", "1s", id]), 75);
        notices(&running, Some(id));
        let w = Running::start(&mut p.cmd(&["wait", &id[..7]]));
        write(&h.root.join("go"), "");
        let mut all = o.stdout.clone();
        all.extend(running.stdout);
        let resumed = w.end(0);
        notices(&resumed, Some(id));
        all.extend(resumed.stdout);
        assert_eq!(all, b"firstlast");
        let done = call(&mut p.cmd(&["wait", id]), 0);
        notices(&done, Some(id));
        assert!(done.stdout.is_empty());
        fs::remove_file(lease.parent().unwrap().join("started")).unwrap();
        notices(&call(&mut p.cmd(&["wait", id]), 0), None);
    }
}
#[test]
fn teardown_stopped_peer() {
    let p = Pair::new();
    let mut r = Running::start(
        Command::new("perl")
            .arg(p.far.root.join("peer"))
            .args([BIN, "far"])
            .env("FAR", &p.far.root)
            .env("BOCK_HOME", &p.far.state)
            .stdin(Stdio::piped()),
    );
    let mut hello = String::new();
    BufReader::new(r.child().stdout.as_mut().unwrap())
        .read_line(&mut hello)
        .unwrap();
    assert_eq!(hello, "{\"bock\":8}\n");
    let pid = p.peer();
    let stopped = Stopped::new(pid);
    drop(p);
    until(|| !live(pid));
    std::mem::forget(stopped);
}
#[test]
fn late_far_budget() {
    let p = Pair::new();
    let start = Instant::now();
    for delay in ["0.70", "0.73", "0.80", "0.95"] {
        let o = p
            .cmd(&[
                "run",
                "--on",
                "studio",
                "--for",
                "1s",
                "--",
                "sh",
                "-c",
                "echo once >> count; echo $BOCK_JOB",
            ])
            .env("MODE", "late")
            .env("DELAY", delay)
            .output()
            .unwrap();
        let id = match o.status.code() {
            Some(75) => number(&o),
            Some(0) => std::str::from_utf8(&o.stdout).unwrap().trim(),
            _ => panic!("delay {delay}: {o:?}"),
        };
        // The request can still be in flight when the local budget expires.
        until(|| {
            assert!(start.elapsed() < Duration::from_secs(9), "delay {delay}");
            p.far.root.join("count").exists()
        });
        call(&mut p.cmd(&["wait", id]), 0);
        assert_eq!(fs::read(p.far.root.join("count")).unwrap(), b"once\n");
        fs::remove_file(p.far.root.join("count")).unwrap();
    }
}
#[test]
fn repeated_wait_budget() {
    let p = Pair::new();
    let mut o=call(p.cmd(&["run","--on","studio","--for","1s","--","sh","-c","echo once >> count; printf first; while ! test -f mid; do sleep .05; done; printf middle; while ! test -f go; do sleep .05; done; printf last"]).env("BOCK_TEST_LEASE_MS","1200"),75);
    let id = number(&o).to_owned();
    elapsed(1600);
    write(&p.far.root.join("mid"), "");
    let log = std::str::from_utf8(&o.stderr).unwrap();
    let line = log.lines().last().unwrap();
    assert_eq!(
        line,
        format!("bock: not finished (75); bock wait --for 1s {id}")
    );
    let (_, command) = line.split_once("; ").unwrap();
    let mut words = command.split_whitespace();
    assert_eq!(words.next(), Some("bock"));
    let w = call(&mut p.cmd(&words.collect::<Vec<_>>()), 75);
    assert_eq!(number(&w), id);
    o.stdout.extend(w.stdout);
    elapsed(1600);
    p.release();
    o.stdout
        .extend(call(&mut p.cmd(&["wait", "--for", "3s", &id]), 0).stdout);
    assert_eq!(o.stdout, b"firstmiddlelast");
    assert_eq!(fs::read(p.far.root.join("count")).unwrap(), b"once\n");
}
#[test]
fn wait_promotes_lease() {
    let p = Pair::new();
    let r = Running::start(p.run(GATE).env("BOCK_TEST_LEASE_MS", "1400"));
    p.far.pid("ready");
    let dir = p.dir();
    let id = dir.file_name().unwrap().to_str().unwrap();
    let lease = dir.join("lease");
    assert_eq!(fs::metadata(&lease).unwrap().len(), 0);
    call(&mut p.cmd(&["wait", "--for", "1s", id]), 75);
    assert_ne!(fs::metadata(&lease).unwrap().len(), 0);
    drop(r);
    elapsed(1900);
    p.release();
    let o = call(&mut p.cmd(&["wait", id]), 0);
    assert_eq!(o.stdout, b"last");
    assert_ne!(fs::metadata(&lease).unwrap().len(), 0);
}
#[test]
fn interrupt_beats_budget() {
    let p = Pair::new();
    let r = Running::start(
        p.cmd(&[
            "run",
            "--on",
            "studio",
            "--for",
            "2s",
            "--",
            "sh",
            "-c",
            "echo $$ > ready; exec sleep 20",
        ])
        .env("BOCK_TEST_SILENCE_MS", "4000"),
    );
    p.far.pid("ready");
    let stopped = Stopped::new(p.peer());
    signal(r.0.as_ref().unwrap().id() as i32, libc::SIGINT);
    elapsed(2200);
    drop(stopped);
    says(&r.end(143), "cancelled");
}
#[test]
fn confirmed_job_expires() {
    let p = Pair::new();
    let o = call(&mut p.run("echo $BOCK_JOB"), 0);
    let id = std::str::from_utf8(&o.stdout).unwrap().trim();
    let path = p.far.state.join("jobs").join(id);
    fs::File::open(path)
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(90000))
        .unwrap();
    says(&call(&mut p.cmd(&["wait", id]), 76), "not known there");
}
#[test]
fn budget_disconnected_and_expiry() {
    let p = Pair::new();
    let o = call(
        p.cmd(&["run", "--on", "studio", "--for", "1s", "--", "true"])
            .env("MODE", "down"),
        75,
    );
    let id = number(&o);
    says(
        &call(&mut p.cmd(&["wait", id]), 76),
        "not known there; look at bock status before running it again",
    );
    let path = p.local.state.join(format!("calls/{id}.json"));
    let tmp = path.with_extension("tmp");
    write(&tmp, "");
    for file in [&path, &tmp] {
        fs::File::open(file)
            .unwrap()
            .set_modified(SystemTime::now() - Duration::from_secs(180000))
            .unwrap();
    }
    p.local.call(&["status"], 0);
    assert!(!path.exists() && !tmp.exists());
    says(
        &p.local.call(&["wait", "1234abcd"], 76),
        "no job 1234abcd here",
    );
}
fn clean(path: &Path, needle: &str) {
    for f in fs::read_dir(path).unwrap() {
        let path = f.unwrap().path();
        if path.is_dir() {
            clean(&path, needle)
        } else {
            assert!(
                !String::from_utf8_lossy(&fs::read(&path).unwrap()).contains(needle),
                "{path:?}"
            )
        }
    }
}
#[test]
fn environment_in_memory() {
    let p = Pair::new();
    let args = [
        "run",
        "--on",
        "studio",
        "--env",
        "MESSAGE",
        "--",
        "sh",
        "-c",
        r#"test "$MESSAGE" = "$(printf 'sample-%s' 314)""#,
    ];
    call(p.cmd(&args).env_remove("MESSAGE"), 2);
    call(
        p.cmd(&["run", "--on", "studio", "--env", "BOCK_JOB", "--", "true"])
            .env("BOCK_JOB", "abcd1234"),
        2,
    );
    call(p.run("true").env("BOCK_JOB", "abcd1234"), 0);
    // A returned result can precede the detached keeper's final queue rename.
    until(|| p.far.queue()["jobs"].as_array().is_some_and(Vec::is_empty));
    clean(&p.far.state, "abcd1234");
    let value = "sample-314";
    call(p.cmd(&args).env("MESSAGE", value), 0);
    until(|| p.far.queue()["jobs"].as_array().is_some_and(Vec::is_empty));
    clean(&p.local.state, value);
    clean(&p.far.state, value);
}
#[test]
fn note_failure_preserves_code() {
    let p = Pair::new();
    let o = call(
        &mut p.cmd(&[
            "run",
            "--",
            "sh",
            "-c",
            r#"mkdir "$BOCK_HOME/calls/$BOCK_JOB.tmp"; exit 3"#,
        ]),
        3,
    );
    says(&o, "wait may show output again");
    says(&o, "command exited");
}
#[test]
fn wait_retries_and_login_timeout() {
    let p = Pair::new();
    let o = call(
        p.cmd(&["run", "--on", "studio", "--for", "1s", "--", "true"])
            .env("MODE", "slow"),
        2,
    );
    says(&o, "not reached in time, nothing ran");
    let o = call(&mut p.run("echo $BOCK_JOB"), 0);
    let id = std::str::from_utf8(&o.stdout).unwrap().trim();
    let n = p.connections().len();
    let o = call(
        p.cmd(&["wait", id])
            .env("MODE", "fail")
            .env("BOCK_TEST_LEASE_MS", "1200"),
        76,
    );
    says(&o, "job may still be there");
    assert!(p.connections().len() > n + 1);
}
#[test]
fn failed_output() {
    for far in [true, false] {
        let p = Pair::new();
        let h = if far { &p.far } else { &p.local };
        let mut cmd = p.cmd(&["run"]);
        if far {
            cmd.args(["--on", "studio", "--no-copy"]);
        }
        let o = call(cmd.args(["--", "sh", "-c", "echo $BOCK_JOB; exit 3"]), 3);
        let id = std::str::from_utf8(&o.stdout).unwrap().trim();
        let note = p.local.state.join(format!("calls/{id}.json"));
        let mut data: Value = serde_json::from_slice(&fs::read(&note).unwrap()).unwrap();
        data["offset"] = json!(0);
        write(&note, &data.to_string());
        let dir = h.state.join("jobs").join(id);
        assert!(dir.join("result.json").exists());
        fs::create_dir(dir.join("cancel")).unwrap();
        let (reader, writer) = std::os::unix::net::UnixStream::pair().unwrap();
        drop(reader);
        let err = call(
            p.cmd(&["wait", id])
                .stdout(std::os::fd::OwnedFd::from(writer)),
            76,
        );
        says(&err, "output failed");
        says(&err, "command exited (3)");
        assert_eq!(call(&mut p.cmd(&["wait", id]), 3).stdout, o.stdout);
    }
}
#[test]
fn uncertain_errors() {
    let p = Pair::new();
    call(
        &mut p.cmd(&["run", "--on", "studio", "--cpu", "11", "--", "true"]),
        2,
    );
    assert_eq!(fs::read_dir(p.far.state.join("jobs")).unwrap().count(), 0);
    let r = Running::start(&mut p.run(GATE));
    p.far.pid("ready");
    let dir = p.dir();
    let id = dir.file_name().unwrap().to_str().unwrap();
    let stopped = Stopped::new(*p.ids("peers").last().unwrap());
    p.release();
    // Do not race the keeper's final queue rename after publishing result.json.
    until(|| p.far.queue()["jobs"].as_array().is_some_and(Vec::is_empty));
    write(&p.far.state.join("queue.json"), "bad");
    stopped.kill();
    says(&r.end(76), "queue.json");
    says(&call(&mut p.cmd(&["wait", id]), 76), "queue.json");
    write(&p.local.state.join("queue.json"), "bad");
    says(&call(&mut p.cmd(&["wait", id]), 76), "queue.json");
}
#[test]
fn unreadable_result() {
    let p = Pair::new();
    let r = Running::start(&mut p.run(GATE));
    p.far.pid("ready");
    let dir = p.dir();
    let stopped = Stopped::new(p.peer());
    p.release();
    until(|| dir.join("result.json").exists());
    write(&dir.join("result.json"), "bad");
    stopped.kill();
    r.end(76);
    let id = dir.file_name().unwrap().to_str().unwrap();
    call(&mut p.cmd(&["wait", id]), 76);
}
#[test]
fn reattached_dead_keeper() {
    let p = Pair::new();
    let o = call(
        &mut p.cmd(&[
            "run", "--on", "studio", "--for", "2s", "--", "sh", "-c", GATE,
        ]),
        75,
    );
    let dir = p.dir();
    fs::create_dir(dir.join("result.tmp")).unwrap();
    p.release();
    let w = call(&mut p.cmd(&["wait", "--for", "10s", number(&o)]), 76);
    says(&w, "keeper lost");
}
#[test]
fn ambiguous_route() {
    let p = Pair::new();
    let mut r = p
        .local
        .spawn("local", &[], "echo $$ > ready; exec sleep 30");
    p.local.pid("ready");
    let job = p.local.find("local");
    let id = job["id"].as_str().unwrap();
    let prefix = &id[..7];
    let far = format!("{prefix}{}", if id.ends_with('0') { "1" } else { "0" });
    write(
        &p.local.state.join(format!("calls/{far}.json")),
        r#"{"on":"studio","offset":0}"#,
    );
    for (action, code) in [("cancel", 2), ("wait", 76)] {
        let o = p.local.call(&[action, prefix], code);
        says(&o, id);
        says(&o, &far);
    }
    assert!(!p.local.state.join("jobs").join(id).join("cancel").exists());
    p.local.call(&["cancel", id], 0);
    r.end(143);
}
#[test]
fn status_cancel_and_nested() {
    let p = Pair::new();
    let r = Running::start(&mut p.run(GATE));
    p.far.pid("ready");
    let out = call(&mut p.cmd(&["status", "--json", "--on", "studio"]), 0);
    let status: Value = serde_json::from_slice(&out.stdout).unwrap();
    let row = &status["running"][0];
    assert_eq!(
        row["project"],
        p.local.root.file_name().unwrap().to_str().unwrap()
    );
    let id = row["id"].as_str().unwrap();
    says(&call(p.run("true").env("BOCK_JOB", id), 2), "without --on");
    call(&mut p.cmd(&["cancel", &id[..7]]), 0);
    r.end(143);
}
