use super::*;
use std::{fs, os::unix::fs::PermissionsExt};

fn fake(script: &str) -> Result<String> {
    with_fake(script, |command| Probe::default().run(command, reap))
}

fn with_fake(
    script: &str,
    run: impl FnOnce(std::process::Command) -> Result<String>,
) -> Result<String> {
    let path = std::env::temp_dir().join(format!("probe-{}", crate::files::random()?));
    fs::create_dir(&path)?;
    let program = path.join("systemctl");
    fs::write(
        &program,
        format!(
            "#!/bin/sh\ntest \"$*\" = 'show --system --no-pager --no-ask-password --property=Id,LoadState,ActiveState,SubState,MainPID -- example@one.service' || exit 2\n{script}"
        ),
    )?;
    fs::set_permissions(&program, fs::Permissions::from_mode(0o700))?;
    let result = run(systemctl(&program, &["example@one.service"]));
    fs::remove_dir_all(path)?;
    result
}
#[test]
fn outside_mixed_rules() {
    let worker: Rule = toml::from_str("github_actions=true").unwrap();
    let unit: Rule = toml::from_str("systemd=['one.service']").unwrap();
    for rules in [[worker.clone(), unit.clone()], [unit, worker]] {
        let error = validate(&rules).unwrap_err().to_string();
        assert!(error.contains("choose either github_actions = true or systemd"));
        assert!(error.contains("whole file"));
    }
}

#[test]
fn outside_stuck_reap() {
    let mut probe = Probe::default();
    let (release, waiting) = std::sync::mpsc::channel();
    let start = Instant::now();
    let result = with_fake("exec sleep 5", |command| {
        probe.run(command, move |mut child| {
            use std::os::unix::process::ExitStatusExt;
            let _ = waiting.recv_timeout(Duration::from_secs(3));
            assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGKILL));
        })
    });
    assert_eq!(result.unwrap_err().to_string(), "systemctl timed out");
    assert!(start.elapsed() < Duration::from_secs(2));
    let again = with_fake("printf second", |command| probe.run(command, reap));
    assert_eq!(again.unwrap_err().to_string(), "systemctl still pending");
    release.send(()).unwrap();
    probe.pending.take().unwrap().join().unwrap();
    let ready = with_fake("printf ready", |command| probe.run(command, reap));
    assert_eq!(ready.unwrap(), "ready");
}

#[test]
fn outside_timeout() {
    let start = Instant::now();
    assert!(fake("exec sleep 5").is_err());
    assert!(start.elapsed() < Duration::from_secs(2));
}
#[test]
fn outside_probe() {
    assert_eq!(fake("printf sample").unwrap(), "sample");
    let script = format!("printf '%s' '{}'", reply("loaded", "active", "running"));
    assert_eq!(
        unit(&fake(&script).unwrap()).unwrap(),
        ("real.service", true)
    );
    assert!(fake("exit 1").is_err());
    assert!(fake("exec head -c 131073 /dev/zero").is_err());
}
fn reply(load: &str, active: &str, sub: &str) -> String {
    format!("MainPID=0\nId=real.service\nLoadState={load}\nActiveState={active}\nSubState={sub}\n")
}
#[test]
fn outside_unit_states() {
    for (state, sub, expected) in [
        ("activating", "start", true),
        ("active", "running", true),
        ("reloading", "reload", true),
        ("deactivating", "stop", true),
        ("active", "exited", false),
        ("failed", "failed", false),
        ("inactive", "dead", false),
    ] {
        assert_eq!(
            unit(&reply("loaded", state, sub)).unwrap(),
            ("real.service", expected)
        );
    }
}
#[test]
fn outside_bad_unit() {
    for bad in [
        reply("not-found", "inactive", "dead"),
        reply("loaded", "bogus", "running"),
        reply("loaded", "active", "bogus"),
        reply("loaded", "activating", ""),
        reply("loaded", "deactivating", "stop").replace("SubState", "Typo"),
        "Id=x.service".into(),
        reply("loaded", "active", "running") + "Id=duplicate.service",
    ] {
        assert!(unit(&bad).is_err(), "{bad}");
    }
}
#[test]
fn outside_aliases_and_missing() {
    let rule: Rule =
        toml::from_str("systemd=['one.service','two.service','missing.service']\ncpu=2").unwrap();
    let mut snapshot = Snapshot::default();
    let active = reply("loaded", "active", "running");
    let missing = reply("not-found", "inactive", "dead");
    snapshot.services(
        &[rule],
        Room { cpu: 6, mem_gb: 8 },
        &format!("{active}\n{active}\n{missing}"),
    );
    assert_eq!(snapshot.work.len(), 1);
    assert_eq!(snapshot.used, Room { cpu: 2, mem_gb: 4 });
    assert_eq!(snapshot.warnings.len(), 1);
    assert!(snapshot.warnings[0].contains("missing.service"));
}
#[cfg(target_os = "linux")]
#[test]
fn outside_proc_visibility_and_reuse() {
    assert!(restricted("proc /proc proc rw,hidepid=2 0 0"));
    assert!(!restricted("proc /proc proc rw,hidepid=0 0 0"));
    let mut scan = Workers::default();
    scan.record(Err(std::io::ErrorKind::PermissionDenied.into()))
        .unwrap();
    assert!(scan.limited);
    let row = |name: &str, state: &str| {
        worker_stat(format!("12 ({name}) {state} 1 42 0").as_bytes()).unwrap()
    };
    assert_eq!(row("Runner.Worker", "S"), Some(42));
    assert_eq!(row("Runner.Worker", "Z"), None);
    assert_eq!(row("Runner.Worker) (other", "S"), None);
}
