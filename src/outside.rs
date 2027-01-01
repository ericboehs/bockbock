use crate::{
    Result,
    queue::{Queue, Room},
};
use std::{
    collections::BTreeSet,
    io,
    time::{Duration, Instant},
};

const BUDGET: Duration = Duration::from_millis(250);
const LIMIT: usize = 65536;

#[derive(serde::Deserialize, Clone, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    github_actions: Option<bool>,
    systemd: Option<Vec<String>>,
    cpu: Option<u64>,
    mem_gb: Option<u64>,
}

fn service(name: &str) -> bool {
    name.len() <= 255
        && !name.starts_with('-')
        && name.strip_suffix(".service").is_some_and(|s| {
            !s.is_empty()
                && !s.ends_with('@')
                && !s.starts_with('@')
                && s.matches('@').count() <= 1
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"@._:-".contains(&c))
        })
}

pub fn validate(rules: &[Rule]) -> Result<()> {
    let mut github = false;
    let mut seen = BTreeSet::new();
    for (i, r) in rules.iter().enumerate() {
        let error = |why: &str| format!("room.toml: outside entry {}: {why}", i + 1);
        if r.cpu == Some(0) || r.mem_gb == Some(0) {
            return Err(error("cpu and mem_gb must be positive").into());
        }
        if (github || r.github_actions.is_some()) && (!seen.is_empty() || r.systemd.is_some()) {
            return Err(error(
                "choose either github_actions = true or systemd for the whole file, not both",
            )
            .into());
        }
        match (&r.github_actions, &r.systemd) {
            (Some(true), None) if !github => github = true,
            (Some(true), None) => return Err(error("github_actions already counted").into()),
            (None, Some(names)) if !names.is_empty() => {
                for name in names {
                    if !service(name) || !seen.insert(name) || seen.len() > 128 {
                        return Err(error("give up to 128 distinct, exact system service names ending in .service").into());
                    }
                }
            }
            _ => {
                return Err(error(
                    "choose either github_actions = true or systemd with a list of services",
                )
                .into());
            }
        }
    }
    Ok(())
}

#[derive(serde::Serialize)]
pub struct Work {
    pub name: String,
    #[serde(flatten)]
    pub needs: Room,
}
#[derive(Default)]
pub struct Snapshot {
    pub work: Vec<Work>,
    pub warnings: Vec<String>,
    pub used: Room,
}

pub fn groups(q: &Queue) -> BTreeSet<i32> {
    q.jobs
        .iter()
        .filter(|e| e.running)
        .filter_map(|e| e.guard.map(|g| g.pid))
        .collect()
}

pub struct Look {
    taken: Duration,
    counter: u64,
    running: Vec<u64>,
}
impl Look {
    pub fn new(q: &Queue, taken: Duration) -> Self {
        Self {
            taken,
            counter: q.counter,
            running: Self::numbers(q).collect(),
        }
    }
    fn numbers(q: &Queue) -> impl Iterator<Item = u64> {
        q.jobs.iter().filter(|e| e.running).map(|e| e.arrival)
    }
    pub fn current(&self, q: &Queue, now: Duration) -> bool {
        let arrivals = q.jobs.iter().filter(|e| e.arrival > self.counter).count();
        now - self.taken < Duration::from_secs(2)
            && Self::numbers(q).eq(self.running.iter().copied())
            && q.counter.checked_sub(self.counter) == Some(arrivals as u64)
    }
}

#[derive(Default)]
pub struct Probe {
    #[cfg(any(target_os = "linux", test))]
    pending: Option<std::thread::JoinHandle<()>>,
}
impl Probe {
    #[cfg(any(target_os = "linux", test))]
    fn run(
        &mut self,
        mut command: std::process::Command,
        reap: impl FnOnce(std::process::Child) + Send + 'static,
    ) -> Result<String> {
        if self.pending.as_ref().is_some_and(|t| !t.is_finished()) {
            return Err("systemctl still pending".into());
        }
        let end = Instant::now() + BUDGET;
        let (started, receive) = std::sync::mpsc::sync_channel(0);
        let (return_child, killed) = std::sync::mpsc::channel();
        let launch = move || match started.send(command.spawn()) {
            Err(std::sync::mpsc::SendError(Ok(mut child))) => {
                let _ = child.kill();
                reap(child);
            }
            Ok(()) => {
                if let Ok(child) = killed.recv() {
                    reap(child);
                }
            }
            Err(_) => (),
        };
        self.pending = Some(std::thread::Builder::new().spawn(launch)?);
        let mut child = receive.recv_timeout(end.saturating_duration_since(Instant::now()))??;
        let result = read_reply(&mut child, end);
        if result.is_err() {
            let _ = child.kill();
            let _ = return_child.send(child);
        } else {
            self.pending = None;
        }
        result
    }

    pub fn read(&mut self, rules: &[Rule], room: Room, own: &BTreeSet<i32>) -> Snapshot {
        let mut snapshot = Snapshot::default();
        let Some(r) = rules.first() else {
            return snapshot;
        };
        if r.github_actions == Some(true) {
            match workers(Instant::now() + BUDGET) {
                Ok(scan) => {
                    for group in scan.groups {
                        if !own.contains(&group) {
                            snapshot.add("GitHub Actions job", r, room);
                        }
                    }
                    if scan.limited {
                        snapshot
                            .warnings
                            .push("GitHub Actions: some processes are hidden".into());
                    }
                }
                Err(_) => snapshot
                    .warnings
                    .push("GitHub Actions: cannot read processes".into()),
            }
        } else {
            #[cfg(target_os = "linux")]
            {
                let names: Vec<_> = rules
                    .iter()
                    .flat_map(|r| r.systemd.iter().flatten().map(String::as_str))
                    .collect();
                let program = std::path::Path::new("/usr/bin/systemctl");
                match self.run(systemctl(program, &names), reap) {
                    Ok(reply) => snapshot.services(rules, room, &reply),
                    Err(_) => snapshot
                        .warnings
                        .push("systemd: cannot read services".into()),
                }
            }
            #[cfg(target_os = "macos")]
            snapshot
                .warnings
                .push("systemd: only available on Linux".into());
        }
        snapshot
    }
}

impl Snapshot {
    fn add(&mut self, name: &str, rule: &Rule, room: Room) {
        let needs = Room {
            cpu: rule.cpu.unwrap_or((room.cpu / 2).max(1)),
            mem_gb: rule.mem_gb.unwrap_or((room.mem_gb / 2).max(1)),
        };
        self.used = self.used.plus(needs);
        self.work.push(Work {
            name: name.into(),
            needs,
        });
    }
    #[cfg(any(target_os = "linux", test))]
    fn services(&mut self, rules: &[Rule], room: Room, reply: &str) {
        let entries = rules
            .iter()
            .flat_map(|r| r.systemd.iter().flatten().map(move |n| (n, r)));
        let blocks = reply.trim().split("\n\n");
        if entries.clone().count() != blocks.clone().count() {
            self.warnings.push("systemd: incomplete reply".into());
            return;
        }
        let mut seen = BTreeSet::new();
        for ((name, r), block) in entries.zip(blocks) {
            match unit(block) {
                Ok((id, true)) if seen.insert(id) => self.add(name, r, room),
                Ok(_) => (),
                Err(_) => self.warnings.push(format!("systemd: cannot read {name}")),
            }
        }
    }
}

#[cfg(any(target_os = "linux", test))]
fn unit(block: &str) -> Result<(&str, bool)> {
    let mut fields = std::collections::BTreeMap::new();
    for line in block.lines() {
        let (k, v) = line.split_once('=').ok_or("missing property")?;
        if fields.insert(k, v).is_some() {
            return Err("duplicate property".into());
        }
    }
    let get = |k| fields.get(k).copied().unwrap_or_default();
    let id = get("Id");
    if fields.len() != 5
        || !service(id)
        || get("LoadState") != "loaded"
        || get("SubState").is_empty()
        || get("MainPID").parse::<u32>().is_err()
    {
        return Err("unavailable service".into());
    }
    let running = match (get("ActiveState"), get("SubState")) {
        ("active", "running") | ("activating" | "reloading" | "refreshing" | "deactivating", _) => {
            true
        }
        ("active", "exited") | ("inactive" | "failed", _) => false,
        _ => return Err("unknown service state".into()),
    };
    Ok((id, running))
}

#[cfg(any(target_os = "linux", test))]
fn reap(mut child: std::process::Child) {
    let _ = child.wait();
}

#[cfg(any(target_os = "linux", test))]
fn systemctl(program: &std::path::Path, names: &[&str]) -> std::process::Command {
    use std::process::{Command, Stdio};
    let mut command = Command::new(program);
    command
        .env_clear()
        .args([
            "show",
            "--system",
            "--no-pager",
            "--no-ask-password",
            "--property=Id,LoadState,ActiveState,SubState,MainPID",
            "--",
        ])
        .args(names)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .stdout(Stdio::piped());
    command
}

#[cfg(any(target_os = "linux", test))]
fn read_reply(child: &mut std::process::Child, end: Instant) -> Result<String> {
    use std::io::Read;
    let mut pipe = child.stdout.take().unwrap();
    rustix::fs::fcntl_setfl(&pipe, rustix::fs::OFlags::NONBLOCK)?;
    let mut bytes = Vec::new();
    let mut buf = [0; 8192];
    while Instant::now() < end {
        match pipe.read(&mut buf) {
            Ok(0) => {
                if let Some(status) = child.try_wait()? {
                    if !status.success() {
                        return Err("systemctl failed".into());
                    }
                    return Ok(String::from_utf8(bytes)?);
                }
            }
            Ok(n) => {
                if bytes.len() + n > 131072 {
                    return Err("reply too large".into());
                }
                bytes.extend_from_slice(&buf[..n]);
                continue;
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => (),
            Err(e) => return Err(e.into()),
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    Err("systemctl timed out".into())
}

#[derive(Default)]
struct Workers {
    groups: Vec<i32>,
    limited: bool,
}
impl Workers {
    fn record(&mut self, result: io::Result<Option<i32>>) -> Result<()> {
        match result {
            Ok(Some(group)) => self.groups.push(group),
            Ok(None) => (),
            Err(e) if matches!(e.raw_os_error(), Some(libc::ENOENT | libc::ESRCH)) => (),
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied => self.limited = true,
            Err(e) => return Err(e.into()),
        }
        Ok(())
    }
}
#[cfg(target_os = "linux")]
fn restricted(mounts: &str) -> bool {
    mounts.lines().any(|line| {
        let mut f = line.split_whitespace();
        f.nth(1) == Some("/proc")
            && f.nth(1).is_some_and(|opts| {
                opts.split(',').any(|o| {
                    o.strip_prefix("hidepid=")
                        .is_some_and(|v| !matches!(v, "0" | "off"))
                })
            })
    })
}
#[cfg(target_os = "linux")]
fn worker_stat(stat: &[u8]) -> io::Result<Option<i32>> {
    let bad = || io::Error::other("invalid stat");
    let start = stat.iter().position(|b| *b == b'(').ok_or_else(bad)?;
    let end = stat.iter().rposition(|b| *b == b')').ok_or_else(bad)?;
    if stat.get(start + 1..end) != Some(b"Runner.Worker") {
        return Ok(None);
    }
    let mut fields = std::str::from_utf8(&stat[end + 1..])
        .map_err(|_| bad())?
        .split_whitespace();
    if matches!(fields.next(), Some("Z" | "X")) {
        return Ok(None);
    }
    Ok(Some(
        fields.nth(1).and_then(|s| s.parse().ok()).ok_or_else(bad)?,
    ))
}
#[cfg(target_os = "linux")]
fn workers(end: Instant) -> Result<Workers> {
    use std::fs;
    let mut scan = Workers {
        limited: fs::read_to_string("/proc/self/mounts").map_or(true, |m| restricted(&m)),
        ..Default::default()
    };
    for (i, entry) in fs::read_dir("/proc")?.enumerate() {
        if i >= LIMIT || Instant::now() >= end {
            return Err("process scan limit".into());
        }
        let entry = entry?;
        if entry
            .file_name()
            .as_encoded_bytes()
            .iter()
            .all(u8::is_ascii_digit)
        {
            scan.record(fs::read(entry.path().join("stat")).and_then(|b| worker_stat(&b)))?;
        }
    }
    Ok(scan)
}
#[cfg(target_os = "macos")]
fn workers(end: Instant) -> Result<Workers> {
    let mut ids = vec![0i32; LIMIT];
    let n = unsafe {
        libc::proc_listallpids(ids.as_mut_ptr().cast(), size_of_val(ids.as_slice()) as i32)
    };
    if n <= 0 || n as usize >= LIMIT {
        return Err("process scan limit".into());
    }
    let mut scan = Workers::default();
    for pid in ids.into_iter().take(n as usize).filter(|p| *p > 0) {
        if Instant::now() >= end {
            return Err("process scan limit".into());
        }
        let mut data = std::mem::MaybeUninit::<libc::proc_bsdshortinfo>::uninit();
        let size = size_of_val(&data) as i32;
        let read = unsafe {
            libc::proc_pidinfo(
                pid,
                libc::PROC_PIDT_SHORTBSDINFO,
                0,
                data.as_mut_ptr().cast(),
                size,
            )
        };
        if read != size {
            scan.record(Err(io::Error::last_os_error()))?;
            continue;
        }
        let p = unsafe { data.assume_init() };
        let name = p.pbsi_comm.map(|c| c as u8);
        if p.pbsi_status != libc::SZOMB && name.starts_with(b"Runner.Worker\0") {
            scan.groups.push(p.pbsi_pgid as i32);
        }
    }
    Ok(scan)
}
#[cfg(test)]
mod tests;
