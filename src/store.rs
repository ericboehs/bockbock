use crate::{Result, process, queue::*};
use serde::{Deserialize, Serialize};
use std::{
    env,
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawFd,
    },
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub fn now() -> u64 {
    wall().as_secs()
}
pub fn wall() -> Duration {
    if let Some(t) = env::var_os("BOCK_TEST_CLOCK")
        .and_then(|p| fs::read_to_string(p).ok())
        .and_then(|s| s.trim().parse().ok())
    {
        return Duration::from_nanos(t);
    }
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
}
pub fn old(path: &Path, secs: u64) -> bool {
    path.symlink_metadata()
        .and_then(|m| m.modified())
        .is_ok_and(|t| t.elapsed().is_ok_and(|a| a.as_secs() > secs))
}
pub fn valid(id: &str) -> bool {
    id.len() == 8 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn mask(mode: u32) -> u32 {
    // SAFETY: umask is changed only in single-threaded processes.
    unsafe { libc::umask(mode as _) as u32 }
}

fn check(path: &Path, meta: fs::Metadata, dir: bool) -> Result<()> {
    // SAFETY: geteuid takes no arguments.
    let own = meta.uid() == unsafe { libc::geteuid() };
    let p = path.display();
    if dir && (!own || !meta.is_dir() || meta.mode() & 0o777 != 0o700) {
        return Err(format!("{p} must be a private folder of your own; chmod 700 {p} or set BOCK_HOME to another folder").into());
    }
    if !dir && (!own || !meta.is_file() || meta.nlink() != 1) {
        return Err(format!("{p}: expected a regular file of yours with one link").into());
    }
    Ok(())
}
pub fn directory(path: &Path) -> Result<()> {
    check(
        path,
        path.symlink_metadata()
            .map_err(|e| format!("{}: {e}", path.display()))?,
        true,
    )
}
fn local(path: &Path) -> Result<()> {
    let dir = File::open(path)?;
    let mut buf = std::mem::MaybeUninit::<libc::statfs>::uninit();
    // SAFETY: dir remains open and the buffer is read only after successful fstatfs.
    let st = unsafe {
        if libc::fstatfs(dir.as_raw_fd(), buf.as_mut_ptr()) != 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        buf.assume_init()
    };
    #[cfg(target_os = "macos")]
    let remote = st.f_flags & libc::MNT_LOCAL as u32 == 0;
    #[cfg(target_os = "linux")]
    let remote = matches!(
        st.f_type as u32,
        0x6969
            | 0xff534d42
            | 0xfe534d42
            | 0x517b
            | 0x73757245
            | 0x65735546
            | 0x01021997
            | 0x00c36400
            | 0x5346414f | 0x6b414653 // AFS
            | 0x0bd00bd0 | 0x47504653 // Lustre, GPFS
            | 0x7461636f | 0x01161970 // OCFS2, GFS2
            | 0x19830326 | 0x564c // BeeGFS, NCP
    );
    if remote {
        return Err(format!(
            "{}: state directory must be on a local disk",
            path.display()
        )
        .into());
    }
    Ok(())
}

pub fn open(path: &Path, create: bool) -> Result<Option<File>> {
    let parent = path.parent().unwrap();
    if let Some(jobs) = parent.parent().filter(|p| p.ends_with("jobs")) {
        directory(jobs)?;
    }
    directory(parent)?;
    let f = match OpenOptions::new()
        .read(true)
        .append(create)
        .create(create)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Err(e) if !create && e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) if e.raw_os_error() == Some(libc::ELOOP) && path.ends_with("room.toml") => {
            return Err(format!(
                "{} is a link; copy your regular file there instead of linking it",
                path.display()
            )
            .into());
        }
        Err(e) if e.kind() == ErrorKind::StorageFull => return Err(e.into()),
        r => r.map_err(|e| format!("{}: {e}", path.display()))?,
    };
    check(path, f.metadata()?, false)?;
    Ok(Some(f))
}
pub fn required(path: &Path) -> Result<File> {
    open(path, false)?.ok_or_else(|| format!("missing {}", path.display()).into())
}
pub fn file(path: &Path) -> Result<File> {
    Ok(open(path, true)?.unwrap())
}
pub fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    let Some(mut f) = open(path, false)? else {
        return Ok(None);
    };
    let mut bytes = vec![];
    f.read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}
pub fn save(path: &Path, value: &impl Serialize) -> Result<()> {
    replace(path, value)??;
    Ok(())
}
// The inner result concerns durability only: the replacement is already visible.
pub fn replace(path: &Path, value: &impl Serialize) -> Result<std::io::Result<()>> {
    open(path, false)?;
    let temp = path.with_extension("tmp");
    let mut f = file(&temp)?;
    f.set_len(0)?;
    f.write_all(&serde_json::to_vec(value)?)?;
    f.sync_all()?;
    fs::rename(temp, path)?;
    Ok(File::open(path.parent().unwrap()).and_then(|d| d.sync_all()))
}

#[derive(Serialize, Deserialize)]
pub struct Outcome {
    pub code: u8,
    pub reason: String,
    #[serde(skip)]
    pub wait: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub delivery: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used_cpu: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub used_mem_gb: Option<f64>,
}
impl Outcome {
    pub fn new(code: u8, reason: &str) -> Self {
        Self {
            code,
            reason: reason.into(),
            wait: None,
            delivery: None,
            used_cpu: None,
            used_mem_gb: None,
        }
    }
    pub fn lost(who: &str) -> Self {
        Self::new(
            76,
            &format!(
                "{who} lost: the job watcher ended; the job may have done part of its work; check bock status"
            ),
        )
    }
    pub fn retry(code: u8, reason: &str, id: &str) -> Self {
        let mut end = Self::new(code, reason);
        end.wait = Some(id.into());
        end
    }
    pub fn failed(name: &str, e: std::io::Error) -> Self {
        Self::new(
            if e.kind() == ErrorKind::NotFound {
                127
            } else {
                126
            },
            &format!("can't start {name}: {e}"),
        )
    }
    pub fn command(code: u8) -> Self {
        Self::new(code, "command exited")
    }
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Config {
    #[serde(default)]
    pub things: Things,
    #[serde(default)]
    hours: Vec<toml::Value>,
    #[serde(default)]
    outside: Vec<crate::outside::Rule>,
    cpu: Option<u64>,
    mem_gb: Option<u64>,
    #[serde(default)]
    pub front: Vec<String>,
    pub keep_days: Option<u64>,
    pub keep_free_gb: Option<u64>,
}
pub struct Store(pub PathBuf, pub String);
pub struct Locked<'a> {
    _lock: File,
    store: &'a Store,
    pub q: Queue,
    pub held: std::collections::BTreeMap<String, i32>,
}
impl Store {
    fn home() -> Result<PathBuf> {
        let home = if let Some(p) = env::var_os("BOCK_HOME") {
            PathBuf::from(p)
        } else {
            let state = match env::var_os("XDG_STATE_HOME") {
                Some(p) => PathBuf::from(p),
                None => PathBuf::from(env::var_os("HOME").ok_or("set HOME or BOCK_HOME")?)
                    .join(".local/state"),
            };
            state.join("bock")
        };
        // Strip trailing slashes so lstat cannot follow a final symlink.
        let home: PathBuf = home.components().collect();
        if !home.is_absolute() {
            return Err(format!(
                "BOCK_HOME (or XDG_STATE_HOME) must be an absolute path: {home:?}"
            )
            .into());
        }
        Ok(home)
    }
    pub fn existing_home() -> Result<Option<PathBuf>> {
        let home = Self::home()?;
        if !home.try_exists()? {
            return Ok(None);
        }
        directory(&home)?;
        local(&home)?;
        Ok(Some(home))
    }
    pub fn existing() -> Result<Option<Self>> {
        let Some(home) = Self::existing_home()? else {
            return Ok(None);
        };
        if !home.join("jobs").try_exists()? {
            return Ok(None);
        }
        Ok(Some(Self(home, process::boot()?)))
    }
    pub fn open() -> Result<Self> {
        let home = Self::home()?;
        fs::create_dir_all(&home)?;
        directory(&home)?;
        local(&home)?;
        let store = Self(home, process::boot()?);
        {
            let lock = file(&store.0.join("lock"))?;
            lock.lock()?;
            let jobs = store.0.join("jobs");
            let calls = store.0.join("calls");
            fs::create_dir_all(&calls)?;
            directory(&calls)?;
            let queue = store.0.join("queue.json");
            // jobs/ comes last: with it but without queue.json, something was lost.
            if !jobs.try_exists()? {
                if open(&queue, false)?.is_none() {
                    save(&queue, &Queue::empty())?
                }
                fs::create_dir(&jobs)?;
            }
        }
        store.clean(&store.lock()?.q)?;
        for e in fs::read_dir(&store.0)?.flatten() {
            let p = e.path();
            if e.file_name()
                .to_string_lossy()
                .strip_prefix("transfer-")
                .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                && let Ok(pin) = store.lock().and_then(|_l| file(&p.join("pin")))
                && pin.try_lock().is_ok()
            {
                let _ = fs::remove_dir_all(p);
            }
        }
        Ok(store)
    }
    pub fn dir(&self, id: &str) -> PathBuf {
        self.0.join("jobs").join(id)
    }
    fn clean(&self, q: &Queue) -> Result<()> {
        for e in fs::read_dir(self.0.join("calls"))?.flatten() {
            let path = e.path();
            if path
                .extension()
                .is_some_and(|s| matches!(s.to_str(), Some("json" | "tmp" | "pin")))
                && path.file_stem().and_then(|s| s.to_str()).is_some_and(valid)
                && let Ok(Some(_)) = open(&path, false)
                && old(&path, 172800)
                && open(&path.with_extension("pin"), false)
                    .is_ok_and(|pin| pin.is_none_or(|f| f.try_lock().is_ok()))
            {
                let _ = fs::remove_file(path);
            }
        }
        for e in fs::read_dir(self.0.join("jobs"))?.flatten() {
            let id = e.file_name().to_string_lossy().into_owned();
            let p = e.path();
            if !valid(&id) || q.jobs.iter().any(|j| j.job.id == id) || directory(&p).is_err() {
                continue;
            }
            let end = p.join("result.json");
            let expired = old(&p, 86400) || old(&end, 86400);
            let results = p.join("results");
            if results.is_dir() && (expired || old(&end, 7200)) {
                let trash = self.0.join("trash");
                fs::create_dir_all(&trash)?;
                directory(&trash)?;
                fs::rename(results, trash.join(crate::files::random()?))?;
            }
            if !expired {
                continue;
            }
            let Ok(alive) = open(&p.join("alive"), false) else {
                continue;
            };
            if alive.as_ref().is_some_and(|f| f.try_lock().is_err()) {
                continue;
            }
            if open(&p.join("copying"), false)?.is_some_and(|f| f.try_lock().is_err()) {
                continue;
            }
            for name in [
                "plan.json",
                "plan.tmp",
                "results.json",
                "results.tmp",
                "copying",
                "request.json",
                "request.tmp",
                "alive",
                "output",
                "started",
                "cancel",
                "lease",
                "result.json",
                "result.tmp",
            ] {
                let _ = fs::remove_file(p.join(name));
            }
            let _ = fs::remove_dir(p);
        }
        Ok(())
    }
    pub fn config(&self) -> Result<Config> {
        let path = self.0.join("room.toml");
        if let Some(bytes) = read(&path)? {
            let config: Config = toml::from_str(
                std::str::from_utf8(&bytes).map_err(|e| format!("{}: {e}", path.display()))?,
            )
            .map_err(|e| format!("{}: {e}", path.display()))?;
            for (n, count) in &config.things {
                if !thing(n) || *count == 0 {
                    return Err(format!("room.toml: invalid thing {n} or count").into());
                }
            }
            crate::outside::validate(&config.outside)?;
            return Ok(config);
        }
        Ok(Config::default())
    }
    pub fn room(&self) -> Result<crate::hours::Week> {
        let c = self.config()?;
        let r = process::capacity();
        let base = Room {
            cpu: c.cpu.unwrap_or((r.cpu * 3 / 4).max(1)),
            mem_gb: c.mem_gb.unwrap_or((r.mem_gb * 3 / 4).max(1)),
        };
        let mut week = crate::hours::Week::new(base, c.things, c.hours)?;
        week.outside = c.outside;
        Ok(week)
    }
    pub fn lock(&self) -> Result<Locked<'_>> {
        self.lock_with(file(&self.0.join("lock"))?)
    }
    fn lock_with(&self, lock: File) -> Result<Locked<'_>> {
        lock.lock()?;
        directory(&self.0)?;
        directory(&self.0.join("jobs"))?;
        let path = self.0.join("queue.json");
        let bytes = read(&path)?.ok_or_else(|| {
            format!(
                "{} missing; remove the state folder when nothing runs any more",
                path.display()
            )
        })?;
        let damaged = |why: String| {
            format!(
                "{} is damaged ({why}); bock won't guess. When no jobs run, move {} aside and run bock again",
                path.display(),
                self.0.display()
            )
        };
        let mut q: Queue = serde_json::from_slice(&bytes).map_err(|e| damaged(e.to_string()))?;
        if !matches!(q.version, 1 | 2) {
            return Err(format!(
                "{} was written by a newer bock; use that version or let its jobs finish first",
                path.display()
            )
            .into());
        }
        for e in &q.jobs {
            // Older queues only recorded projects that had started.
            q.turns.entry(e.job.project.clone()).or_insert(e.arrival);
            if e.job.uses.len() > 1
                || e.job.uses.iter().any(|(n, v)| {
                    q.version != 2 || !thing(n) || v.is_some() != e.running || *v == Some(0)
                })
                || !valid(&e.job.id)
                || e.guard.is_some_and(|g| g.pid <= 1)
            {
                return Err(damaged(format!("invalid queue entry {:?}", e.job.id)).into());
            }
        }
        Ok(Locked {
            held: Default::default(),
            _lock: lock,
            store: self,
            q,
        })
    }
    pub fn look(&self) -> Result<Locked<'_>> {
        Ok(self.lock()?.look())
    }
    pub fn look_existing(&self) -> Result<Locked<'_>> {
        Ok(self.lock_with(required(&self.0.join("lock"))?)?.look())
    }
}
impl Locked<'_> {
    fn look(mut self) -> Self {
        for i in (0..self.q.jobs.len()).rev() {
            let _ = self.recover(i);
        }
        self
    }
    fn recover(&mut self, i: usize) -> Result<()> {
        let e = &self.q.jobs[i];
        if e.boot == self.store.1 {
            let path = self.store.dir(&e.job.id).join("alive");
            let alive = open(&path, false)?.ok_or("missing alive")?;
            alive.try_lock()?;
            if let Some(g) = e.guard
                && !process::reused(g)
            {
                if process::matches(g, g.pid)
                    || e.command.is_some_and(|c| process::matches(c, g.pid))
                {
                    process::send(g.pid, libc::SIGKILL);
                    return Ok(());
                }
                if !process::gone(g.pid) {
                    self.held.insert(e.job.id.clone(), g.pid);
                    return Ok(());
                }
            }
        }
        let reason = if e.running {
            "lost, it may have done part of its work"
        } else {
            "never started, safe to run again"
        };
        self.finish(i, Outcome::new(76, reason)).inspect_err(|_| {
            let e = &self.q.jobs[i];
            if !e.running {
                self.q.dead_waiters.insert(e.job.id.clone());
            }
        })
    }
    pub fn save(&mut self) -> Result<()> {
        self.q.version = if self.q.jobs.iter().any(|e| !e.job.uses.is_empty()) {
            2
        } else {
            1
        };
        save(&self.store.0.join("queue.json"), &self.q)
    }
    pub fn finish(&mut self, i: usize, result: Outcome) -> Result<()> {
        let e = &self.q.jobs[i];
        let dir = self.store.dir(&e.job.id);
        let path = dir.join("result.json");
        if dir.try_exists()? && open(&path, false)?.is_none() {
            let mut record = serde_json::json!(result);
            if dir
                .join("output")
                .symlink_metadata()
                .is_ok_and(|m| m.len() > 0)
            {
                record["printed"] = true.into();
            }
            save(&path, &record)?;
            let end = now();
            let start = if e.running { e.job.since } else { end };
            let line = serde_json::json!({"end":end,"job":e.job,"waited":start.saturating_sub(e.queued),"ran":end.saturating_sub(start),"result":record});
            writeln!(file(&self.store.0.join("history.jsonl"))?, "{line}")?;
        }
        let e = self.q.jobs.remove(i);
        self.save().inspect_err(|_| self.q.jobs.insert(i, e))
    }
}
