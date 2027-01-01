mod common;
#[path = "copy/computers.rs"]
mod computers;
#[path = "copy/forget.rs"]
mod forget;
use common::*;
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    os::unix::fs::symlink,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
};
struct Pair {
    local: Home,
    far: Home,
    repo: PathBuf,
}
fn git(p: &Path, args: &[&str]) {
    let o = Command::new("git")
        .current_dir(p)
        .args([
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "-c",
            "commit.gpgsign=false",
            "-c",
            "protocol.file.allow=always",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(o.status.success(), "{o:?}")
}
fn check(c: &mut Command, code: i32) -> Output {
    let o = c.output().unwrap();
    assert_eq!(o.status.code(), Some(code), "{o:?}");
    o
}
fn read(p: impl AsRef<Path>) -> String {
    fs::read_to_string(p).unwrap()
}
impl Pair {
    fn new() -> Self {
        let local = Home::new();
        let far = Home::new();
        ssh_peer(&far);
        let repo = local.root.join("shop");
        fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        let ssh = local.root.join("ssh");
        write(
            &ssh,
            r##"#!/bin/sh
set -eu
export BOCK_HOME="$FAR/state" HOME="$FAR"
for command do :; done
case "$command" in
 'exec $SHELL -lc '*) ;;
 "sh -c '"*) exec sh -c "$command";;
 *) exit 1;;
esac
for arg do test "$arg" != other-host || exit 255; done
echo $$ >> "$FAR/connections"
case ${MODE:-} in
 slowlogin) sleep 1.5; exec perl "$FAR/peer" "$BIN" far;;
 snapshot)
    touch "$FAR/$MARK"
    while test -d "$FAR" && ! test -f "$FAR/go"; do sleep .02; done
    exec perl "$FAR/peer" "$BIN" far;;
 count) tee "$FAR/bytes" | perl "$FAR/peer" "$BIN" far;;
 hold-upload)
    perl "$FAR/peer" "$BIN" far | {
        IFS= read -r hello
        printf '%s\n' "$hello"
        IFS= read -r need
        touch "$FAR/held"
        while test -d "$FAR" && ! test -f "$FAR/go"; do sleep .02; done
        printf '%s\n' "$need"
        cat
    };;
 lose-refusal)
    if mkdir "$FAR/once" 2>/dev/null; then
        perl "$FAR/peer" "$BIN" far | {
            IFS= read -r hello
            printf '%s\n' "$hello"
            IFS= read -r refusal
            printf '%s\n' "$refusal" > "$FAR/refusal"
        }
    else
        exec perl "$FAR/peer" "$BIN" far
    fi;;
 cutin)
    if mkdir "$FAR/once" 2>/dev/null; then
        {
            IFS= read -r hello
            printf '%s\n' "$hello"
            IFS= read -r req
            printf '%s\n' "$req"
            head -c "$SMALL_SIZE"
            # Keep the pipe open until the receiver has published the first blob.
            i=0
            while ! test -f "$BOCK_HOME"/folders/*/blobs/"$SMALL_HASH"; do
                i=$((i+1))
                test "$i" -lt 3000 || exit 1
                sleep .02
            done
            touch "$FAR/stored"
        } | perl "$FAR/peer" "$BIN" far | tee "$FAR/first"
    else
        perl "$FAR/peer" "$BIN" far | tee "$FAR/retry"
    fi;;
 cutout) if mkdir "$FAR/once" 2>/dev/null; then perl "$FAR/peer" "$BIN" far | { for i in 1 2; do IFS= read -r line; printf '%s\n' "$line"; done; head -c 200000; }; else exec perl "$FAR/peer" "$BIN" far; fi;;
 blocked-upload)
    echo '{"bock":8}'; read -r hello; read -r request
    printf '%s\n' "$REPLY"
    head -c 1 >/dev/null
    touch "$FAR/paused"
    while test -d "$FAR" && ! test -f "$FAR/go"; do sleep .02; done
    cat >/dev/null;;
 pause) echo '{"bock":8}'; read -r hello; read -r request; touch "$FAR/paused"; cat >/dev/null;;
 slow) echo '{"bock":8}'; read -r hello; read -r request; printf '%s\n' "$REPLY"; sleep 2.5; test "$(head -c 3000001 | tail -c 1)" = +; echo '{"end":{"code":0,"reason":"command exited"}}';;
 disk) echo '{"bock":8}'; read -r hello; read -r request; for d in "$LOCAL"/transfer-*; do mkdir "$d/.part-$PPID"; done; printf '%s\n' "$REPLY"; printf x; echo '{"end":{"code":0,"reason":"command exited"}}';;
 fake) echo '{"bock":8}'; read -r hello; read -r request; printf '%s\n' "$REPLY"; printf '%s' "$RAW"; echo '{"end":{"code":0,"reason":"command exited"}}'; cat >/dev/null;;
 *) exec perl "$FAR/peer" "$BIN" far;;
esac
"##,
        );
        private(&ssh, 0o700);
        Self { local, far, repo }
    }
    fn cmd(&self) -> Command {
        let mut c = self.local.cmd();
        c.current_dir(&self.repo)
            .env("BOCK_SSH", self.local.root.join("ssh"))
            .env("FAR", &self.far.root)
            .env("BOCK_TEST_RETRY_MS", "60")
            .env("BOCK_TEST_SILENCE_MS", "2500")
            .env("BOCK_TEST_LEASE_MS", "15000");
        c
    }
    fn run(&self, opts: &[&str], script: &str) -> Command {
        let mut c = self.cmd();
        c.args(["run", "--on", "studio"])
            .args(opts)
            .args(["--", "sh", "-ec", script]);
        c
    }
    fn work(&self) -> PathBuf {
        fs::read_dir(self.far.state.join("folders"))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path()
            .join("work")
    }
    fn put(&self, path: &str, s: &str) {
        write(&self.repo.join(path), s)
    }
    fn call(&self, script: &str) -> Output {
        check(&mut self.run(&[], script), 0)
    }
}
fn offer(p: &Pair, id: &str, list: Value) -> std::process::Child {
    offer_to(p, id, list, "shop-01234567")
}
fn offer_to(p: &Pair, id: &str, list: Value, name: &str) -> std::process::Child {
    offer_with(p, id, list, name, &mut p.far.cmd())
}
fn offer_with(
    p: &Pair,
    id: &str,
    list: Value,
    name: &str,
    cmd: &mut Command,
) -> std::process::Child {
    let mut child = cmd
        .env("HOME", &p.far.root)
        .arg("far")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let request = json!({"id":id,"offset":0,"run":{"project":"shop","what":"test","args":["touch","ran"],"priority":"normal","alone":false,"limit":{"secs":10,"nanos":0},"env":{},"plan":{"name":name,"mask":18,"sub":"","bring":[],"list":list}}});
    writeln!(child.stdin.as_mut().unwrap(), "{{\"bock\":8}}\n{request}").unwrap();
    child
}
#[test]
fn named_copy_and_overrides() {
    let p = Pair::new();
    let settings = "cpu=10\nmem_gb=10\n[things]\nsimulator=1\nphone=1";
    for h in [&p.local, &p.far] {
        write(&h.state.join("room.toml"), settings);
    }
    p.put(".gitignore", "report\nother\n");
    let file = r#"[jobs."ios-Tests.v2"]
run=['sh','-ec','echo "$BOCK_CPU:$BOCK_MEM_GB:$BOCK_SIMULATOR:$BOCK_PHONE:$*" | tee report other','test']
cpu=2
mem_gb=3
use="simulator"
what="suite"
on="studio"
bring=["report"]
night=true
alone=true
limit="30m""#;
    p.put(".bock.toml", file);
    let sub = p.repo.join("sub");
    fs::create_dir(&sub).unwrap();
    let name = "ios-Tests.v2";
    let args = [
        "run",
        name,
        "--label",
        "suite-mark",
        "--",
        "two words",
        "--night",
    ];
    let o = check(p.cmd().current_dir(&sub).args(args), 0);
    assert_eq!(
        String::from_utf8_lossy(&o.stderr)
            .matches("bock: sending to studio, named in .bock.toml")
            .count(),
        1
    );
    assert_eq!(o.stdout, b"2:3:1::two words --night\n");
    assert_eq!(read(p.repo.join("report")), "2:3:1::two words --night\n");
    assert!(!p.repo.join("other").exists());
    let request = |h: &Home| -> Value {
        assert!(h.empty());
        let history = read(h.state.join("history.jsonl"));
        let row: Value = serde_json::from_str(history.lines().last().unwrap()).unwrap();
        serde_json::from_str(&read(
            h.state
                .join("jobs")
                .join(row["job"]["id"].as_str().unwrap())
                .join("request.json"),
        ))
        .unwrap()
    };
    let first = request(&p.far);
    assert_eq!(first["label"], "suite-mark");
    assert_eq!(first["what"], "suite");
    assert_eq!(first["priority"], "night");
    assert_eq!(first["alone"], true);
    assert_eq!(first["limit"]["secs"], 1800);
    p.put(".bock.toml", &file.replace("studio", "other-host"));
    let o = check(
        p.cmd().current_dir(&sub).args([
            "run", "--what", "mine", name, "--on", "studio", "--cpu", "4", "--mem", "5", "--use",
            "phone", "--limit", "3h", "--now", "--bring", "other", "--for", "5m", "--", "tail",
        ]),
        0,
    );
    assert_eq!(o.stdout, b"4:5::1:tail\n");
    let last = request(&p.far);
    assert_eq!(last["priority"], "now");
    assert_eq!(last["what"], "mine");
    assert_eq!(last["limit"]["secs"], 10800);
    assert_eq!(read(p.repo.join("other")), "4:5::1:tail\n");
    assert_eq!(read(p.repo.join("report")), "2:3:1::two words --night\n");
    p.put(".bock.toml", file);
    check(p.cmd().args(["run", name, "--here"]), 0);
    assert_eq!(read(p.repo.join("report")), "2:3:1::\n");
    check(p.cmd().args(["run", name, "--no-copy"]), 0);
    assert_eq!(read(p.far.root.join("report")), "2:3:1::\n");
    for flag in ["--here", "--no-copy"] {
        check(p.cmd().args(["run", name, flag, "--bring", "report"]), 2);
    }
}
#[test]
fn unknown_thing_before_upload() {
    let p = Pair::new();
    p.put("file", "payload");
    let o = check(&mut p.run(&["--use", "simulator"], "touch ran"), 2);
    assert!(String::from_utf8_lossy(&o.stderr).contains("simulator"));
    assert!(!p.far.state.join("folders").exists());
}
#[test]
fn named_worktree() {
    let p = Pair::new();
    p.put("anchor", "root");
    git(&p.repo, &["add", "anchor"]);
    git(&p.repo, &["commit", "-qm", "base"]);
    git(&p.repo, &["worktree", "add", "-q", "--detach", "../tree"]);
    let tree = p.local.root.join("tree");
    let sub = tree.join("sub");
    fs::create_dir(&sub).unwrap();
    write(
        &tree.join(".bock.toml"),
        "[jobs.check]\nrun=['cat','anchor']",
    );
    let out = check(
        p.cmd()
            .current_dir(&sub)
            .args(["run", "--project", "not-the-name", "check", "--night"]),
        0,
    );
    assert_eq!(out.stdout, b"root");
    assert!(p.local.empty());
    let history = read(p.local.state.join("history.jsonl"));
    let row: Value = serde_json::from_str(&history).unwrap();
    assert_eq!(row["job"]["what"], "check");
    assert_eq!(row["job"]["priority"], "night");
}
#[test]
fn named_errors() {
    let p = Pair::new();
    let call = || check(p.cmd().args(["run", "task"]), 2);
    let outside = p.local.call(&["run", "task"], 2);
    assert!(String::from_utf8_lossy(&outside.stderr).contains("git"));
    call();
    let path = p.repo.join(".bock.toml");
    fs::create_dir(&path).unwrap();
    call();
    fs::remove_dir(&path).unwrap();
    p.put("link", "[jobs.task]\nrun=['true']");
    symlink("link", &path).unwrap();
    call();
    fs::remove_file(&path).unwrap();
    p.put(
        ".bock.toml",
        &format!("[jobs.task]\nrun=['true']\n#{}", "x".repeat(1_000_000)),
    );
    call();
    for (body, key) in [
        ("oops=true", "oops"),
        ("run=[]", "run"),
        ("run=['']", "run"),
        ("run='x'", "run"),
        ("run=[4]", "run"),
        ("cpu=-1", "cpu"),
        ("cpu=0", "cpu"),
        ("mem_gb=0", "mem_gb"),
        ("limit='0h'", "limit"),
        ("limit=5", "limit"),
        ("use='cpu'", "use"),
        ("alone='true'", "alone"),
        ("night=2", "night"),
        ("env=[]", "env"),
        ("now=true", "now"),
        ("for='1h'", "for"),
        ("bring=[1]", "bring"),
        ("on=false", "on"),
        ("on='bad host'", "on"),
        (&format!("what='{}'", "é".repeat(129)), "what"),
        ("what=[]", "what"),
        ("", "run"),
    ] {
        let run = if body.starts_with("run") || body.is_empty() {
            ""
        } else {
            "run=['true']"
        };
        p.put(".bock.toml", &format!("[jobs.task]\n{run}\n{body}"));
        let out = call();
        let msg = String::from_utf8_lossy(&out.stderr);
        assert!(
            msg.contains(".bock.toml") && msg.contains("task") && msg.contains(key),
            "{body}: {msg}"
        );
    }
    p.put(
        ".bock.toml",
        "[jobs.task]\nrun=['true']\n[jobs.bad]\nrun=['true']\nmem_gb='wrong'",
    );
    let out = call();
    let msg = String::from_utf8_lossy(&out.stderr);
    assert!(msg.contains("bad") && msg.contains("mem_gb"), "{msg}");
    for name in ["-bad", ".bad", "a b", "ab!", ""] {
        p.put(".bock.toml", &format!("[jobs.'{name}']\nrun=['true']"));
        let o = call();
        assert!(
            String::from_utf8_lossy(&o.stderr).contains("invalid job name"),
            "{o:?}"
        );
    }
    p.put(
        ".bock.toml",
        "[jobs.one]\nrun=['true']\n[jobs.two]\nrun=['false']",
    );
    let o = call();
    let msg = String::from_utf8_lossy(&o.stderr);
    assert!(msg.contains("one") && msg.contains("two"));
    p.put(".bock.toml", "broken");
    check(p.cmd().args(["run", "--what", "task", "--", "true"]), 0);
}
#[test]
fn duplicate_results() {
    let p = Pair::new();
    let o = check(
        p.run(&["--bring", "out"], "true")
            .env("MODE", "fake")
            .env("REPLY", "{\"results\":[]}\n{\"results\":[]}")
            .env("RAW", ""),
        76,
    );
    assert!(String::from_utf8_lossy(&o.stderr).contains("second results list"));
}
#[test]
fn invalid_manifests() {
    let p = Pair::new();
    let link = json!({"Link":"../../elsewhere"});
    let outside = p.local.root.join("elsewhere");
    write(&outside, "unchanged");
    for (i, list) in [
        json!([["../x", link]]),
        json!([["/x", link]]),
        json!([["out/../../x", link]]),
        json!([["out", link], ["out/b", link]]),
        json!([["out", link], ["out", link]]),
        json!([["out/A", link], ["out/a", link]]),
        json!([["out/./x", link]]),
        json!([["out//x", link]]),
        json!([["out/x\0", link]]),
        json!([["out",{"Data":["0".repeat(64),1,false]}]]),
        json!([["out",{"Data":[digest(b"x"),8,false]}]]),
    ]
    .into_iter()
    .enumerate()
    {
        let mut child = offer(&p, &format!("{i:08x}"), list.clone());
        let (raw, why) = match i {
            3..=5 => ("", "conflicting paths"),
            9 => ("x", "wrong checksum or size"),
            10 => ("xxxxxxxx", "wrong checksum or size"),
            _ => ("", "invalid path"),
        };
        let _ = write!(child.stdin.take().unwrap(), "{raw}+");
        let output = child.wait_with_output().unwrap();
        let data = String::from_utf8(output.stdout).unwrap();
        assert!(data.contains(why), "{data}");
        let frame: Value = serde_json::from_str(data.lines().last().unwrap()).unwrap();
        if i < 9 {
            assert_eq!(frame["refused"]["code"], 2, "{data}");
        } else {
            assert_eq!(frame["end"]["code"], 76, "{data}");
        }
        let result = check(
            p.run(&["--bring", "out"], "true")
                .env("BOCK_TEST_LEASE_MS", "4000")
                .env("MODE", "fake")
                .env("REPLY", json!({"results":list}).to_string())
                .env("RAW", raw),
            76,
        );
        assert!(
            String::from_utf8_lossy(&result.stderr).contains(why),
            "{result:?}"
        );
        assert!(!p.repo.join("out").is_symlink());
        assert_eq!(read(&outside), "unchanged");
    }
    let big = Value::Array(vec![json!(["out", link]); 200001]);
    let o = offer(&p, "deadbeef", big).wait_with_output().unwrap();
    assert!(String::from_utf8_lossy(&o.stdout).contains("too large"));
    assert!(p.far.empty());
}
#[test]
fn interrupted_union() {
    let p = Pair::new();
    p.put("old", "previous");
    p.call("echo build > keep");
    let w = p.work();
    for i in 0..3 {
        fs::remove_file(p.repo.join("old")).unwrap();
        for j in 0..3 {
            fs::write(p.repo.join(format!("new{j}")), vec![j as u8; 4_000_000]).unwrap()
        }
        let gate = p.local.root.join("gate");
        let lock = fs::File::create(&gate).unwrap();
        lock.lock().unwrap();
        let mut job = p
            .run(&["--what", "copy"], "true")
            .env("BOCK_TEST_PREPARE_GATE", gate)
            .spawn()
            .unwrap();
        let entry = p.far.find("copy");
        let keeper = entry["keeper"].as_i64().unwrap() as i32;
        until(|| w.join(format!("new{i}")).exists());
        let stopped = Stopped::new(keeper);
        let union = read(w.parent().unwrap().join("files.json"));
        stopped.kill();
        assert_eq!(job.wait().unwrap().code(), Some(76));
        assert!(union.contains("old") && union.contains("new2"));
        for j in 0..3 {
            fs::remove_file(p.repo.join(format!("new{j}"))).unwrap()
        }
        p.put("old", "next");
        p.call(
            "test -f keep; test $(cat old) = next; test ! -e new0; test ! -e new1; test ! -e new2",
        );
    }
}
#[test]
fn abandoned_transfer() {
    let p = Pair::new();
    p.put("file", "copy");
    let mut job = p.run(&[], "true").env("MODE", "pause").spawn().unwrap();
    until(|| p.far.root.join("paused").exists());
    let scratch = fs::read_dir(&p.local.state)
        .unwrap()
        .flatten()
        .find(|e| e.file_name().to_string_lossy().starts_with("transfer-"))
        .unwrap()
        .path();
    p.local.status();
    assert!(scratch.exists());
    job.kill().unwrap();
    job.wait().unwrap();
    p.local.status();
    assert!(!scratch.exists());
}
#[test]
fn trash_and_parts() {
    let p = Pair::new();
    // A keeper can start cleaning as soon as it publishes the result.
    let parent = p.far.state.join("trash");
    fs::create_dir(&parent).unwrap();
    private(&parent, 0o700);
    let trash = parent.join("old");
    fs::create_dir(&trash).unwrap();
    write(&trash.join("file"), "left");
    private(&trash, 0o500);
    p.call("true");
    until_named("removal of trash/old", || !trash.exists());

    let part = p.work().parent().unwrap().join("blobs/.part-1234");
    fs::File::create(&part)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(90000))
        .unwrap();
    p.call("true");
    until_named("removal of the old blob part", || !part.exists());
}
#[test]
fn cleanup_pins() {
    use sha2::{Digest, Sha256};
    let p = Pair::new();
    let hash = format!("{:x}", Sha256::digest(b"x"));
    let mut upload = offer(&p, "01020304", json!([["src",{"Data":[hash,1,false]}]]));
    upload.stdin.as_mut().unwrap().write_all(b"x").unwrap();
    let folders = p.far.state.join("folders");
    let blob = folders.join("shop-01234567/blobs").join(hash);
    until(|| blob.exists());
    let mut first = p
        .run(
            &["--what", "one"],
            "while ! test -f \"$HOME/go\"; do sleep .05; done",
        )
        .spawn()
        .unwrap();
    until(|| !p.far.find("one")["command"].is_null());
    p.put("file", "wait");
    let mut waiting = p.run(&["--what", "two"], "test -f file").spawn().unwrap();
    p.far.find("two");
    check(
        p.run(&["--project", "idle"], "true")
            .env("BOCK_TEST_FREE_GB", "0"),
        0,
    );
    until(|| fs::read_dir(&folders).unwrap().count() <= 2);
    let pinned = blob.exists();
    drop(upload.stdin.take());
    upload.wait().unwrap();
    write(&p.far.root.join("go"), "");
    assert!(first.wait().unwrap().success());
    assert!(waiting.wait().unwrap().success());
    assert!(pinned);
}
#[test]
fn warm_incremental() {
    let p = Pair::new();
    p.put("tracked", "first");
    p.put("empty", "");
    p.put("bin", "ok");
    private(&p.repo.join("bin"), 0o755);
    symlink("tracked", p.repo.join("link")).unwrap();
    git(&p.repo, &["add", "."]);
    fs::write(p.repo.join("large"), vec![7; 20 * 1024 * 1024]).unwrap();
    let run = |s| check(p.run(&[], s).env("MODE", "count"), 0);
    let bytes = || p.far.root.join("bytes").metadata().unwrap().len();
    run(
        "test -x bin; test -L link; test ! -s empty; test $(wc -c < large) = 20971520; echo made > product",
    );
    assert!(bytes() > 20000000);
    let w = p.work();
    let stamp = || w.join("tracked").metadata().unwrap().modified().unwrap();
    let t = stamp();
    run("test -f product");
    assert_eq!(stamp(), t);
    assert!(bytes() < 4096);
    p.put("tracked", "other");
    p.put("new", "fresh");
    fs::rename(p.repo.join("bin"), p.repo.join("renamed")).unwrap();
    fs::remove_file(p.repo.join("empty")).unwrap();
    run("test ! -e bin; test ! -e empty; test -x renamed; test -f new; test -f product; cat link");
    assert_eq!(read(w.join("tracked")), "other");
    assert_ne!(stamp(), t);
    p.put("tracked", "first");
    run("test $(cat tracked) = first; echo changed > tracked");
    run("test $(cat tracked) = first");
    assert!(bytes() < 4096);
}
#[test]
fn inventory() {
    let p = Pair::new();
    p.put(".gitignore", "out/\n");
    fs::create_dir(p.repo.join("out")).unwrap();
    p.put("out/ignore", "x");
    fs::create_dir(p.repo.join("d")).unwrap();
    p.put("visible", "yes");
    p.put(&format!(".bock-{}", "a".repeat(32)), "left");
    git(&p.repo, &["init", "-q", "nested"]);
    let secrets = [
        ".EnV.prod",
        "a.PEM",
        "b.kEy",
        "c.P8",
        "d.P12",
        "e.jks",
        "f.keySTORE",
    ];
    for n in secrets {
        p.put(&format!("d/{n}"), "x")
    }
    let files = check(p.cmd().arg("files"), 0);
    assert_eq!(files.stdout, b".gitignore\nvisible\n");
    let o = p.call("find . ! -type d | cut -c3- | LC_ALL=C sort");
    assert_eq!(o.stdout, files.stdout);
    let err = String::from_utf8(o.stderr).unwrap();
    for n in secrets.into_iter().chain(["nested"]) {
        assert!(err.contains(n), "{err}")
    }
}
#[test]
fn inventory_rechecked() {
    let p = Pair::new();
    p.put("a", "old");
    let shim = p.local.root.join("git");
    write(
        &shim,
        r#"#!/bin/sh
if test -f "$FAR/again"; then echo fresh > tmp; mv tmp a; fi
touch "$FAR/again"
exec "$REAL" "$@"
"#,
    );
    private(&shim, 0o700);
    let git = Command::new("sh")
        .args(["-c", "command -v git"])
        .output()
        .unwrap();
    let o = check(
        p.run(&[], "cat a")
            .env("REAL", String::from_utf8(git.stdout).unwrap().trim())
            .env(
                "PATH",
                format!(
                    "{}:{}",
                    p.local.root.display(),
                    std::env::var("PATH").unwrap()
                ),
            ),
        0,
    );
    assert!(String::from_utf8_lossy(&o.stderr).contains("files changed while copying"));
    assert_eq!(o.stdout, b"fresh\n");
}
#[test]
fn prune_and_modes() {
    let p = Pair::new();
    fs::create_dir_all(p.repo.join("a/b")).unwrap();
    p.put("a/b/file", "text");
    use std::os::unix::process::CommandExt;
    let mut c = p.run(&["--bring", "out"], "mkdir -p out/d; touch out/d/f");
    // SAFETY: only change the mask in the forked test child.
    unsafe {
        c.pre_exec(|| {
            libc::umask(0o027);
            Ok(())
        });
    }
    check(&mut c, 0);
    use std::os::unix::fs::PermissionsExt;
    for d in [p.work().join("a/b"), p.repo.join("out/d")] {
        assert_eq!(d.metadata().unwrap().permissions().mode() & 0o777, 0o750);
    }
    fs::remove_file(p.repo.join("a/b/file")).unwrap();
    p.call("test ! -e a");
}
#[cfg(target_os = "linux")]
#[test]
fn raw_names() {
    let p = Pair::new();
    p.call(r#"mkdir a; touch "a/$(printf '\377')""#);
    p.put("a", "file");
    p.call("test -f a");
}
#[test]
fn keep_empty_build_directory() {
    let p = Pair::new();
    fs::create_dir(p.repo.join("src")).unwrap();
    p.put("src/a", "source");
    p.call("rm src/a; rmdir src; mkdir src");
    fs::remove_file(p.repo.join("src/a")).unwrap();
    p.call("test -d src");
}
#[test]
fn delete_only_manifest_paths() {
    let p = Pair::new();
    p.put("old", "tracked");
    p.call("touch product");
    fs::remove_file(p.repo.join("old")).unwrap();
    p.call("test ! -e old; test -f product");
}
#[test]
fn prefix_signal() {
    let h = Home::new();
    write(
        &h.state.join("room.toml"),
        "front=['sh','-c','trap \"touch stopped; exit 0\" TERM; touch ready; while :; do sleep .05; done']\n",
    );
    let mut job = h.spawn("prefix", &[], "exit 3");
    until(|| h.root.join("ready").exists());
    let item = h.find("prefix");
    h.call(&["cancel", item["id"].as_str().unwrap()], 0);
    job.end(143);
    assert!(h.root.join("stopped").exists());
}
#[test]
fn repair_and_preserve() {
    let p = Pair::new();
    fs::create_dir(p.repo.join("a")).unwrap();
    p.put("a/src", "safe");
    p.put("old", "zero");
    p.put("plain", "one");
    let outside = p.far.root.join("outside");
    fs::create_dir(&outside).unwrap();
    write(&outside.join("src"), "outside");
    p.call("rm -rf a plain; ln -s \"$HOME/outside\" a; mkdir plain; touch plain/tmp product");
    fs::remove_file(p.repo.join("old")).unwrap();
    p.call("test ! -L a; test $(cat a/src) = safe; test ! -e old; test -f product; test -f plain; chmod 500 a; echo bad > a/src");
    assert_eq!(read(outside.join("src")), "outside");
    p.call("test $(cat a/src) = safe; rm -rf a; touch a");
    p.call("test -f a/src; test -f product");
}
#[test]
fn snapshot_and_turns() {
    let p = Pair::new();
    p.put("src", "before");
    let mut one = p
        .run(
            &["--what", "first"],
            "while ! test -f \"$HOME/go\"; do sleep .05; done",
        )
        .spawn()
        .unwrap();
    until(|| !p.far.find("first")["command"].is_null());
    let two = p
        .run(&["--what", "second", "--now"], "cat src")
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    p.far.find("second");
    p.put("src", "after");
    let status = p.far.status();
    let other = check(
        &mut p.run(&["--project", "other", "--for", "4s"], "cat src"),
        0,
    );
    write(&p.far.root.join("go"), "");
    assert!(one.wait().unwrap().success());
    let o = two.wait_with_output().unwrap();
    assert_eq!(status["waiting"][0]["why"], "warm folder in use");
    assert_eq!(other.stdout, b"after");
    assert_eq!(o.stdout, b"before");
}
#[test]
fn clear_blocked_result() {
    let p = Pair::new();
    p.call("mkdir cache; echo old >cache/report; ln -s cache out");
    check(
        &mut p.run(
            &["--bring", "out/report"],
            "test ! -L out; mkdir out; test -f cache/report; echo new >out/report",
        ),
        0,
    );
    assert_eq!(read(p.repo.join("out/report")), "new\n");
}
#[test]
fn no_stale_bundle() {
    let p = Pair::new();
    p.put(".gitignore", "out\n");
    let opts = ["--bring", "out"];
    check(&mut p.run(&opts, "mkdir out; touch out/first"), 0);
    fs::remove_dir_all(p.repo.join("out")).unwrap();
    let o = check(&mut p.run(&opts, "exit 9"), 9);
    assert!(String::from_utf8_lossy(&o.stderr).contains("missing result"));
    assert!(!p.repo.join("out").exists());
}
#[test]
fn only_replace_ours() {
    let p = Pair::new();
    p.put(".gitignore", "data\nout\n");
    p.put("data", "safe");
    p.put(".env", "private");
    git(&p.repo, &["init", "-q", "nested"]);
    let refuse = |name: &str| {
        let o = check(&mut p.run(&["--bring", name], "false"), 2);
        assert!(
            String::from_utf8_lossy(&o.stderr).contains("wasn't brought by bock"),
            "{o:?}"
        );
    };
    for name in ["data", ".env", "nested"] {
        refuse(name)
    }
    assert!(!p.far.root.join("connections").exists());
    check(&mut p.run(&["--bring", "out"], "echo old >out"), 0);
    fs::rename(p.repo.join("out"), p.repo.join("saved")).unwrap();
    p.put("out", "mine");
    refuse("out");
    assert_eq!(read(p.repo.join("out")), "mine");
}
fn completed(p: &Pair) -> String {
    fs::read_dir(p.local.state.join("calls"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .file_name()
        .to_str()
        .unwrap()[..8]
        .into()
}
fn publish_race(existing: bool) {
    let p = Pair::new();
    let opts = ["--bring", "out"];
    p.put(".gitignore", "out\n");
    if existing {
        check(&mut p.run(&opts, "echo old >out"), 0);
    }
    let gate = p.local.root.join("gate");
    let lock = fs::File::create(&gate).unwrap();
    lock.lock().unwrap();
    let mut job = p
        .run(&opts, "echo new >out")
        .env("BOCK_TEST_PUBLISH_GATE", gate)
        .spawn()
        .unwrap();
    until(|| {
        fs::read_dir(&p.repo).unwrap().flatten().any(|e| {
            e.file_name().to_string_lossy().starts_with(".bock-") && e.path().join("ready").exists()
        })
    });
    if existing {
        fs::rename(p.repo.join("out"), p.local.root.join("saved")).unwrap();
    }
    p.put("out", "mine");
    drop(lock);
    let code = job.wait().unwrap().code();
    assert_eq!(read(p.repo.join("out")), "mine");
    assert_eq!(code, Some(76));
}
#[test]
fn race_vacant() {
    publish_race(false)
}
#[test]
fn race_exchange() {
    publish_race(true)
}
#[test]
fn rollback_database() {
    let p = Pair::new();
    p.put(".gitignore", "out\n");
    let opts = ["--bring", "out"];
    check(&mut p.run(&opts, "mkdir out; echo old >out/file"), 0);
    fs::create_dir(p.local.state.join("brought.tmp")).unwrap();
    check(&mut p.run(&opts, "echo new >out"), 76);
    assert_eq!(read(p.repo.join("out/file")), "old\n");
}
#[test]
fn rejects_older_result_overlapping_case_variant() {
    let p = Pair::new();
    p.put(".gitignore", "out\nOUT\n");
    check(&mut p.run(&["--bring", "out"], "mkdir out"), 0);
    let id = completed(&p);
    check(
        &mut p.run(
            &["--bring", "OUT/report"],
            "mkdir -p OUT; echo newer >OUT/report",
        ),
        0,
    );
    let o = check(p.cmd().args(["wait", &id]), 76);
    assert!(String::from_utf8_lossy(&o.stderr).contains("newer results"));
    assert_eq!(read(p.repo.join("OUT/report")), "newer\n");
}
#[test]
fn newer_nested_result() {
    let p = Pair::new();
    p.put(".gitignore", "out\n");
    check(&mut p.run(&["--bring", "out"], "mkdir out"), 0);
    let id = completed(&p);
    check(
        &mut p.run(&["--bring", "out/report"], "echo newer >out/report"),
        0,
    );
    check(p.cmd().args(["wait", &id]), 76);
    assert_eq!(read(p.repo.join("out/report")), "newer\n");
}
#[test]
fn moved_checkout() {
    let p = Pair::new();
    check(&mut p.run(&["--bring", "out"], "echo ok >out"), 0);
    let id = completed(&p);
    fs::rename(&p.repo, p.local.root.join("saved")).unwrap();
    fs::create_dir(&p.repo).unwrap();
    check(p.cmd().args(["wait", &id]), 76);
    assert!(!p.repo.join("out").exists());
    fs::remove_dir(&p.repo).unwrap();
    symlink(&p.far.root, &p.repo).unwrap();
    check(p.cmd().args(["wait", &id]), 76);
    assert!(!p.far.root.join("out").exists());
}
#[test]
fn older_result() {
    let p = Pair::new();
    p.put(".gitignore", "out\n");
    let opts = ["--bring", "out"];
    check(&mut p.run(&opts, "echo old >out"), 0);
    let id = completed(&p);
    check(&mut p.run(&opts, "echo new >out"), 0);
    let o = check(p.cmd().args(["wait", &id]), 76);
    assert!(String::from_utf8_lossy(&o.stderr).contains("newer results"));
    assert_eq!(read(p.repo.join("out")), "new\n");
}
#[test]
fn delivery_errors() {
    let p = Pair::new();
    let o = check(&mut p.run(&["--bring", "out"], "mkfifo out; exit 7"), 76);
    let id = completed(&p);
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(
        err.contains(&id) && err.contains("(7)") && err.contains("unsupported file"),
        "{err}"
    );
    let o = check(
        p.run(
            &["--bring", "late"],
            "echo mine > \"$LOCAL/late\"; echo new >late; exit 8",
        )
        .env("LOCAL", &p.repo),
        76,
    );
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(
        err.contains("(8)") && err.contains("wasn't brought"),
        "{err}"
    );
    assert_eq!(read(p.repo.join("late")), "mine\n");
}
#[test]
fn no_collection_without_command() {
    let p = Pair::new();
    p.call("echo old >out");
    let gate = p.local.root.join("gate");
    let lock = fs::File::create(&gate).unwrap();
    lock.lock().unwrap();
    let mut job = p
        .run(&["--what", "prepare", "--bring", "out"], "echo new >out")
        .env("BOCK_TEST_PREPARE_GATE", gate)
        .spawn()
        .unwrap();
    let id = p.far.find("prepare")["id"].as_str().unwrap().to_owned();
    until(|| !p.work().join("out").exists());
    p.far.call(&["cancel", &id], 0);
    drop(lock);
    assert_eq!(job.wait().unwrap().code(), Some(143));
    assert!(
        !p.far
            .state
            .join("jobs")
            .join(id)
            .join("results.json")
            .exists()
    );
}
#[test]
fn rejected_request() {
    let p = Pair::new();
    check(&mut p.run(&["--bring", "out"], "echo x >out"), 0);
    let id = completed(&p);
    let o = offer(&p, &id, json!([])).wait_with_output().unwrap();
    let text = String::from_utf8(o.stdout).unwrap();
    assert!(
        text.contains("different request") && !text.contains("\"results\""),
        "{text}"
    );
    let path = p.local.state.join(format!("calls/{id}.json"));
    let mut call: Value = serde_json::from_str(&read(&path)).unwrap();
    call["dest"]["token"] = json!("different");
    write(&path, &call.to_string());
    let o = check(p.cmd().args(["wait", &id]), 76);
    assert!(String::from_utf8_lossy(&o.stderr).contains("different request"));
}
#[test]
fn cancel_pending() {
    use std::io::BufRead;
    let p = Pair::new();
    let id = "ab123456";
    let mut c = offer(&p, id, json!([]));
    let mut lines = std::io::BufReader::new(c.stdout.take().unwrap()).lines();
    assert!(lines.next().unwrap().unwrap().contains("bock"));
    assert!(lines.next().unwrap().unwrap().contains("need"));
    p.far.call(&["cancel", id], 0);
    c.stdin.as_mut().unwrap().write_all(b"+").unwrap();
    let frames = lines.map(Result::unwrap).collect::<String>();
    c.wait().unwrap();
    assert!(frames.contains("cancelled"), "{frames}");
    assert!(!p.work().join("ran").exists());
}
#[test]
fn wait_without_results() {
    let p = Pair::new();
    check(&mut p.run(&["--bring", "out"], "echo x >out"), 0);
    // The far end retained the exit code but cleanup took the results during output.
    let o = check(
        p.cmd()
            .args(["wait", &completed(&p)])
            .env("MODE", "fake")
            .env("REPLY", r#"{"output":4}"#)
            .env("RAW", "tail"),
        76,
    );
    let err = String::from_utf8_lossy(&o.stderr);
    assert_eq!(o.stdout, b"tail");
    assert!(
        err.contains("results are gone") && err.contains("(0)"),
        "{err}"
    );
}
#[test]
fn damaged_results() {
    let p = Pair::new();
    check(&mut p.run(&["--bring", "out"], "echo x >out; exit 8"), 8);
    let id = completed(&p);
    let blob = p
        .far
        .state
        .join("jobs")
        .join(&id)
        .join("results")
        .join(digest(b"x\n"));
    for missing in [false, true] {
        if missing {
            fs::remove_file(&blob).unwrap()
        } else {
            write(&blob, "")
        }
        let o = check(p.cmd().args(["wait", "--for", "3s", &id]), 76);
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(
            err.contains("results are gone") && err.contains("(8)"),
            "{err}"
        );
    }
}
#[test]
fn cancel_inventory() {
    let p = Pair::new();
    p.put("a", "first");
    let shim = p.local.root.join("git");
    write(
        &shim,
        r#"#!/bin/sh
export PATH="$ORIGINAL"
if test "$1" = ls-files; then
    if test -f "$FAR/listed"; then
        touch "$FAR/rechecked"
        exit 1
    elif test "$3" = --cached; then
        touch "$FAR/listed"
        while test -d "$FAR" && ! test -f "$FAR/go"; do sleep .02; done
    fi
fi
exec git "$@"
"#,
    );
    private(&shim, 0o700);
    let path = std::env::var("PATH").unwrap();
    let mut job = p
        .run(&[], "false")
        .env("ORIGINAL", &path)
        .env("PATH", format!("{}:{path}", p.local.root.display()))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    until(|| p.far.root.join("listed").exists());
    drop(job.stdout.take());
    // Let the tick since the initial inventory check expire.
    std::thread::sleep(std::time::Duration::from_millis(150));
    write(&p.far.root.join("go"), "");
    let o = job.wait_with_output().unwrap();
    assert!(!p.far.root.join("rechecked").exists());
    assert_eq!(o.status.code(), Some(143), "{o:?}");
    assert!(String::from_utf8_lossy(&o.stderr).contains("cancelled while copying"));
    assert!(!p.far.root.join("connections").exists());
    write(&shim, "#!/bin/sh\nkill -INT $PPID\nexit 1\n");
    private(&shim, 0o700);
    let o = check(
        p.run(&[], "false").env(
            "PATH",
            format!(
                "{}:{}",
                p.local.root.display(),
                std::env::var("PATH").unwrap()
            ),
        ),
        143,
    );
    assert!(String::from_utf8_lossy(&o.stderr).contains("cancelled while copying"));
    assert!(!p.far.root.join("connections").exists());
}
#[test]
fn retry_refusal_before_copy_confirmation() {
    let p = Pair::new();
    let out = check(
        p.run(&["--use", "simulator"], "exit 1")
            .env("MODE", "lose-refusal"),
        2,
    );
    let first: Value = serde_json::from_str(&read(p.far.root.join("refusal"))).unwrap();
    assert_eq!(first["refused"]["code"], 2);
    assert!(String::from_utf8_lossy(&out.stderr).contains("--use simulator"));
    assert_eq!(read(p.far.root.join("connections")).lines().count(), 2);
}

#[test]
fn failed_keeper_skips_cleaner() {
    let p = Pair::new();
    let cleaner = fs::File::create(p.far.state.join("cleaner")).unwrap();
    cleaner.lock().unwrap();
    let mut child = p
        .run(&[], r#"echo bad > "$HOME/state/queue.json""#)
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    until_named("keeper error while cleaner locked", || {
        child.try_wait().unwrap().is_some()
    });
    let out = child.wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(76), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("queue.json"),
        "{out:?}"
    );
}
#[test]
fn trash_outlives_budget() {
    let h = Home::new();
    let trash = h.state.join("trash");
    fs::create_dir(&trash).unwrap();
    private(&trash, 0o700);
    for i in 0..500 {
        fs::File::create(trash.join(i.to_string())).unwrap();
    }
    let gate = h.root.join("gate");
    let lock = fs::File::create(&gate).unwrap();
    lock.lock().unwrap();
    let mut child = h
        .cmd()
        .env("BOCK_TEST_TRASH_GATE", gate)
        .args(["run", "--for", "2s", "--", "true"])
        .spawn()
        .unwrap();
    let start = std::time::Instant::now();
    while child.try_wait().unwrap().is_none() && start.elapsed().as_secs() < 3 {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let done = child.try_wait().unwrap();
    drop(lock);
    child.wait().unwrap();
    until(|| fs::read_dir(&trash).unwrap().next().is_none());
    assert_eq!(done.and_then(|s| s.code()), Some(0));
}
#[test]
fn aged_results() {
    let p = Pair::new();
    check(&mut p.run(&["--bring", "out"], "echo x >out"), 0);
    let id = completed(&p);
    let job = p.far.state.join("jobs").join(&id);
    fs::File::open(job.join("result.json"))
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(7201))
        .unwrap();
    let o = check(p.cmd().args(["wait", &id]), 76);
    assert!(String::from_utf8_lossy(&o.stderr).contains("results are gone"));
    assert!(!job.join("results").exists());
    assert!(job.join("result.json").exists());
}
#[test]
fn bring_and_wait() {
    let p = Pair::new();
    p.put(".gitignore", "out/\nreport\n");
    p.put("src", "safe");
    check(
        &mut p.run(
            &["--bring", "./out/", "--bring", "./report"],
            "mkdir out; touch out/obsolete report",
        ),
        0,
    );
    for b in ["src", "../x", "/x", "src/child", "."] {
        let o = check(&mut p.run(&["--bring", b], "exit 1"), 2);
        assert!(String::from_utf8_lossy(&o.stderr).contains(".gitignore"))
    }
    let opts = ["--bring", "out", "--bring", "report", "--bring", "missing"];
    let o=check(&mut p.run(&opts,"mkdir -p out/empty; echo new > report; ln -s /outside out/link; echo file > out/file; exit 7"),7);
    assert!(String::from_utf8_lossy(&o.stderr).contains("missing"));
    assert_eq!(read(p.repo.join("report")), "new\n");
    assert!(!p.repo.join("out/obsolete").exists());
    assert!(p.repo.join("out/empty").is_dir());
    assert_eq!(
        fs::read_link(p.repo.join("out/link")).unwrap(),
        Path::new("/outside")
    );
    let o = check(
        &mut p.run(
            &["--bring", "report", "--for", "1s"],
            "sleep 2; echo done > report",
        ),
        75,
    );
    let err = String::from_utf8(o.stderr).unwrap();
    let id = err.split_whitespace().next_back().unwrap();
    check(p.cmd().args(["wait", id]), 0);
    assert_eq!(read(p.repo.join("report")), "done\n");
}
fn digest(b: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    format!("{:x}", Sha256::digest(b))
}
#[test]
fn disconnect_both_ways() {
    for mode in ["cutin", "cutout"] {
        let p = Pair::new();
        fs::write(p.repo.join("big"), vec![1; 1000000]).unwrap();
        p.put(".gitignore", "result\n");
        let big = digest(&vec![1; 1000000]);
        let small = (0u32..)
            .map(|n| n.to_string())
            .find(|s| digest(s.as_bytes()) < big)
            .unwrap();
        p.put("small", &small);
        let h = digest(small.as_bytes());

        check(
            p.run(
                &["--bring", "result"],
                "echo once >> \"$HOME/count\"; cp big result",
            )
            .env("MODE", mode)
            .env("SMALL_SIZE", small.len().to_string())
            .env("SMALL_HASH", &h)
            .env("BOCK_TEST_SILENCE_MS", "65000"),
            0,
        );
        if mode == "cutin" {
            assert!(p.far.root.join("stored").exists());
            assert!(
                read(p.far.root.join("first"))
                    .lines()
                    .any(|l| l.contains("need") && l.contains(&h))
            );
            let retry = read(p.far.root.join("retry"));
            assert!(retry.contains("need") && !retry.contains(&h), "{retry}");
        }
        assert_eq!(read(p.far.root.join("count")), "once\n");
        assert_eq!(fs::read(p.repo.join("result")).unwrap(), vec![1; 1000000]);
        assert!(read(p.far.root.join("connections")).lines().count() >= 2);
    }
}
#[test]
fn cancel_copy() {
    for broken in [true, false] {
        let p = Pair::new();
        let bytes = vec![1; 3000000];
        fs::write(p.repo.join("big"), &bytes).unwrap();
        let mut job = p
            .run(&[], "true")
            .env("MODE", "blocked-upload")
            .env("BOCK_TEST_SILENCE_MS", "30000")
            .env(
                "REPLY",
                json!({"need":{(digest(&bytes)):bytes.len()}}).to_string(),
            )
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        until(|| p.far.root.join("paused").exists());
        if broken {
            drop(job.stdout.take());
        } else {
            signal(job.id() as i32, libc::SIGTERM);
        }
        let start = std::time::Instant::now();
        until(|| job.try_wait().unwrap().is_some() || start.elapsed().as_secs() >= 5);
        let stopped = job.try_wait().unwrap().is_some();
        write(&p.far.root.join("go"), "");
        let o = job.wait_with_output().unwrap();
        assert!(stopped, "upload continued until peer resumed");
        assert_eq!(o.status.code(), Some(143), "{o:?}");
        assert!(
            String::from_utf8_lossy(&o.stderr).contains("cancelled while copying, nothing ran")
        );
        assert!(!String::from_utf8_lossy(&o.stderr).contains("bock: started "));
    }
}
#[test]
fn long_upload() {
    let p = Pair::new();
    let b = vec![0; 3000000];
    fs::write(p.repo.join("big"), &b).unwrap();
    check(
        p.run(&[], "true")
            .env("BOCK_TEST_LEASE_MS", "2000")
            .env("BOCK_TEST_SILENCE_MS", "7000")
            .env("MODE", "slow")
            .env("REPLY", json!({"need":{(digest(&b)):b.len()}}).to_string()),
        0,
    );
}
#[test]
fn disk_error() {
    let p = Pair::new();
    let o = check(
        p.run(&["--bring", "out", "--for", "3s"], "true")
            .env("MODE", "disk")
            .env("LOCAL", &p.local.state)
            .env(
                "REPLY",
                json!({"results":[["out",{"Data":[digest(b"x"),1,false]}]]}).to_string(),
            ),
        76,
    );
    assert!(
        String::from_utf8_lossy(&o.stderr).contains(&completed(&p)),
        "{o:?}"
    );
    assert_eq!(read(p.far.root.join("connections")).lines().count(), 1);
}
#[test]
fn interrupted_return_allows_later_wait() {
    for broken in [true, false] {
        let p = Pair::new();
        let ssh = p.local.root.join("pause-results");
        write(
            &ssh,
            r#"#!/usr/bin/perl
$| = 1;
$ENV{BOCK_HOME} = "$ENV{FAR}/state";
$ENV{HOME} = $ENV{FAR};
open my $peer, "-|", "perl", "$ENV{FAR}/peer", $ENV{BIN}, "far" or die;
while (<$peer>) {
    print;
    if (/^\{"results":/) {
        alarm 60;
        read($peer, my $first, 1) == 1 or die;
        print $first;
        until (-e "$ENV{FAR}/chunk") { select undef, undef, undef, .02; }
        read($peer, my $chunk, 1048576) == 1048576 or die;
        print $chunk;
        open my $sent, '>', "$ENV{FAR}/sent" or die;
        close $sent;
        # Hold the last byte and End so the caller cannot leave contents.
        until (-e "$ENV{FAR}/resume") { select undef, undef, undef, .02; }
        alarm 0;
    }
}
"#,
        );
        private(&ssh, 0o700);
        let mut job = p
            .run(&["--bring", "out"], "head -c 1048578 /dev/zero >out")
            .stdout(Stdio::piped())
            .env("BOCK_SSH", ssh)
            .env("BOCK_TEST_SILENCE_MS", "65000")
            .env("BOCK_TEST_LEASE_MS", "70000")
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let part = format!(".part-{}", job.id());
        let size = || {
            fs::read_dir(&p.local.state)
                .unwrap()
                .flatten()
                .find_map(|d| fs::metadata(d.path().join(&part)).ok().map(|m| m.len()))
        };
        until(|| size() == Some(1));
        if broken {
            drop(job.stdout.take());
            std::thread::sleep(std::time::Duration::from_millis(250));
        } else {
            signal(job.id() as i32, libc::SIGINT);
        }
        write(&p.far.root.join("chunk"), "");
        until(|| p.far.root.join("sent").exists());
        let after = size();
        write(&p.far.root.join("resume"), "");
        let o = job.wait_with_output().unwrap();
        assert_eq!(after, Some(1), "part grew after cancellation");
        assert_eq!(
            o.status.code(),
            Some(if broken { 76 } else { 143 }),
            "{o:?}"
        );
        let id = completed(&p);
        let msg = String::from_utf8_lossy(&o.stderr);
        if broken {
            assert!(msg.contains("output failed"), "{msg}");
        } else {
            assert!(
                msg.contains(&format!(
                    "command exited (0); results not brought (143); bock wait {id}"
                )),
                "{msg}"
            );
        }
        assert!(!p.repo.join("out").exists());
        check(p.cmd().args(["wait", &id]), 0);
        assert_eq!(fs::read(p.repo.join("out")).unwrap(), vec![0; 1048578]);
    }
}
#[test]
fn drain_after_cancel() {
    let p = Pair::new();
    let job = p
        .run(
            &["--bring", "out"],
            "echo x >out; touch \"$HOME/ready\"; sleep 15",
        )
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    until(|| p.far.root.join("ready").exists());
    signal(job.id() as i32, libc::SIGTERM);
    let o = job.wait_with_output().unwrap();
    assert_eq!(o.status.code(), Some(143), "{o:?}");
    assert!(!p.repo.join("out").exists());
}
#[test]
fn budget_copy() {
    let p = Pair::new();
    let o = check(p.run(&["--for", "1s"], "false").env("MODE", "pause"), 2);
    assert!(String::from_utf8_lossy(&o.stderr).contains("not copied in time, nothing ran"))
}
#[test]
fn repositories() {
    let mut p = Pair::new();
    check(p.run(&[], "true").current_dir(&p.local.root), 2);
    check(
        p.run(&["--no-copy"], "test . -ef \"$HOME\"")
            .current_dir(&p.local.root),
        0,
    );
    let sub = p.local.root.join("library");
    git(&p.repo, &["init", "-q", sub.to_str().unwrap()]);
    write(&sub.join("lib"), "value");
    git(&sub, &["add", "."]);
    git(&sub, &["commit", "-qm", "initial"]);
    git(
        &p.repo,
        &["submodule", "add", "-q", sub.to_str().unwrap(), "deps"],
    );
    fs::create_dir(p.repo.join("sub")).unwrap();
    p.put("sub/file", "file");
    git(&p.repo, &["add", "."]);
    git(&p.repo, &["commit", "-qm", "initial"]);
    p.put("deps/lib", "dirty");
    check(
        p.run(
            &[],
            "test -f file; test $(cat ../deps/lib) = dirty; test ! -e ../.git",
        )
        .current_dir(p.repo.join("sub"))
        .env("GIT_DIR", "/nonexistent")
        .env("GIT_INDEX_FILE", "/nonexistent"),
        0,
    );
    let tree = p.local.root.join("tree");
    git(
        &p.repo,
        &["worktree", "add", "-q", "--detach", tree.to_str().unwrap()],
    );
    p.repo = tree;
    p.call("test -f sub/file");
    assert_eq!(
        fs::read_dir(p.far.state.join("folders")).unwrap().count(),
        2
    );
}
#[test]
fn fix1_slow_login() {
    let p = Pair::new();
    check(
        p.cmd()
            .env("MODE", "slowlogin")
            .args(["add", "studio", "--binary", BIN]),
        0,
    );
    assert_eq!(read(p.far.root.join("connections")).lines().count(), 2);
}
#[test]
fn host_names() {
    let p = Pair::new();
    for host in ["a b", "shop/", "-shop", "shop;", "a\nb", ""] {
        check(p.cmd().args(["status", "--on", host]), 2);
    }
    assert!(!p.far.root.join("connections").exists());
    check(p.cmd().args(["status", "--on", "shop@[fe80::1%en_0]"]), 0);
    let o = check(p.cmd().args(["status", "--on", "other-host"]), 2);
    assert!(String::from_utf8_lossy(&o.stderr).contains("login shell"));
}
#[test]
fn fix1_files() {
    let p = Pair::new();
    p.put("plain", "a");
    p.put("two\nlines", "b");
    p.put("hide\x1b[2K\r", "c");
    let o = check(p.cmd().arg("files"), 0);
    let list = String::from_utf8(o.stdout).unwrap();
    assert_eq!(list.lines().count(), 3);
    assert!(
        list.lines().any(|s| s == "plain")
            && list.contains("\\n")
            && !list.contains(['\r', '\x1b'])
    );
    assert!(String::from_utf8_lossy(&o.stderr).contains("2 names"));
}
#[test]
fn fix1_warm_upload() {
    let p = Pair::new();
    p.put("file", "good");
    p.call("true");
    let blob = fs::read_dir(p.work().parent().unwrap().join("blobs"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    write(&blob, "oops");
    // A valid work file needs no copy. Rehashing before Need would replace this blob.
    p.call("test $(cat file) = good");
    assert_eq!(read(&blob), "oops");
    fs::remove_file(p.work().join("file")).unwrap();
    let o = p.run(&[], "touch ran").output().unwrap();
    assert!(
        !o.status.success() && !p.work().join("ran").exists() && !blob.exists(),
        "{o:?}"
    );
    assert!(String::from_utf8_lossy(&o.stderr).contains("run again"));
    p.call("test $(cat file) = good");
    assert_eq!(read(blob), "good");
}
#[test]
fn prefix_and_install() {
    let p = Pair::new();
    let room = p.far.state.join("room.toml");
    write(&room, "mistake=2");
    let o = check(&mut p.run(&[], "true"), 2);
    assert!(String::from_utf8_lossy(&o.stderr).contains("mistake"));
    write(&room, "front=['sh','-c','echo prefix; exit 9']");
    assert_eq!(check(&mut p.run(&[], "true"), 9).stdout, b"prefix\n");
    p.far.room(5, 7);
    let old = read(&room);
    check(p.cmd().args(["add", "studio", "--binary", BIN]), 0);
    assert_eq!(read(room), old);
    assert!(p.far.root.join(".local/bin/bock").is_file());
    assert!(p.far.empty());
}
#[test]
fn cargo_reuses_target() {
    let p = Pair::new();
    p.put(
        "Cargo.toml",
        "[package]\nname='shop'\nversion='0.1.0'\nedition='2024'\n",
    );
    fs::create_dir(p.repo.join("src")).unwrap();
    let build = || {
        String::from_utf8(
            p.call("unset CARGO_TARGET_DIR; cargo build --offline")
                .stdout,
        )
        .unwrap()
        .contains("Compiling shop")
    };
    for value in [1, 2, 1] {
        p.put(
            "src/main.rs",
            &format!("fn main(){{println!(\"{value}\")}}"),
        );
        assert!(build());
        assert!(!build());
    }
}
