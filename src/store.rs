use crate::{Result, process, queue::*};
use serde::{Deserialize, Serialize};
use std::{
    env,
    fs::TryLockError,
    fs::{self, File, OpenOptions},
    io::{ErrorKind, Read, Write},
    os::unix::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawFd,
    },
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

pub fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
pub fn valid(id: &str) -> bool {
    id.len() == 8 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn mask(mode: u32) -> u32 {
    // SAFETY: umask is changed only in single-threaded processes.
    unsafe { libc::umask(mode as _) as u32 }
}

fn check(meta: fs::Metadata, dir: bool) -> Result<()> {
    // SAFETY: geteuid takes no arguments.
    if meta.uid() != unsafe { libc::geteuid() }
        || meta.mode() & 0o077 != 0
        || if dir {
            !meta.is_dir()
        } else {
            !meta.is_file() || meta.nlink() != 1
        }
    {
        return Err("unsafe owner, permissions or link in state directory".into());
    }
    Ok(())
}
fn tree(path: &Path) -> Result<()> {
    check(path.symlink_metadata()?, true)?;
    for e in fs::read_dir(path)? {
        let p = e?.path();
        let meta = p.symlink_metadata()?;
        if meta.is_dir() {
            tree(&p)?
        } else {
            check(meta, false)?
        }
    }
    Ok(())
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
    );
    if remote {
        return Err("state directory must be on a local disk".into());
    }
    Ok(())
}

pub fn file(path: &Path) -> Result<File> {
    let f = OpenOptions::new()
        .read(true)
        .append(true)
        .create(true)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;
    check(f.metadata()?, false)?;
    Ok(f)
}
pub fn read(path: &Path) -> Result<Option<Vec<u8>>> {
    let mut f = match OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
    {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        r => r?,
    };
    check(f.metadata()?, false)?;
    let mut bytes = vec![];
    f.read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}
fn save(path: &Path, value: &impl Serialize) -> Result<()> {
    let temp = path.with_extension("tmp");
    let mut f = file(&temp)?;
    f.set_len(0)?;
    f.write_all(&serde_json::to_vec(value)?)?;
    f.sync_all()?;
    fs::rename(temp, path)?;
    File::open(path.parent().unwrap())?.sync_all()?;
    Ok(())
}

#[derive(Serialize, Deserialize)]
pub struct Outcome {
    pub code: u8,
    pub reason: String,
}
impl Outcome {
    pub fn new(code: u8, reason: &str) -> Self {
        Self {
            code,
            reason: reason.into(),
        }
    }
    pub fn command(code: u8) -> Self {
        Self::new(code, "command exited")
    }
}

pub struct Store(pub PathBuf);
pub struct Locked<'a> {
    _lock: File,
    store: &'a Store,
    pub q: Queue,
}
impl Store {
    pub fn open() -> Result<Self> {
        let home = if let Some(p) = env::var_os("BOCK_HOME") {
            PathBuf::from(p)
        } else {
            let state = match env::var_os("XDG_STATE_HOME") {
                Some(p) => PathBuf::from(p),
                None => {
                    PathBuf::from(env::var_os("HOME").ok_or("missing HOME")?).join(".local/state")
                }
            };
            state.join("bock")
        };
        // Strip trailing slashes so lstat cannot follow a final symlink.
        let home: PathBuf = home.components().collect();
        fs::create_dir_all(&home)?;
        check(home.symlink_metadata()?, true)?;
        local(&home)?;
        fs::create_dir_all(home.join("jobs"))?;
        let store = Self(home);
        {
            let locked = store.lock()?;
            tree(&store.0)?;
            store.clean(&locked.q)?;
        }
        Ok(store)
    }
    pub fn dir(&self, id: &str) -> PathBuf {
        self.0.join("jobs").join(id)
    }
    fn clean(&self, q: &Queue) -> Result<()> {
        for e in fs::read_dir(self.0.join("jobs"))? {
            let e = e?;
            if !valid(&e.file_name().to_string_lossy()) || !e.file_type()?.is_dir() {
                continue;
            }
            if q.jobs
                .iter()
                .any(|j| j.job.id == e.file_name().to_string_lossy())
            {
                continue;
            }
            let p = e.path();
            if p.join("result.json").symlink_metadata().is_ok_and(|m| {
                m.is_file()
                    && m.modified()
                        .is_ok_and(|t| t.elapsed().is_ok_and(|a| a.as_secs() > 86400))
            }) && p.join("request.json").is_file()
                && p.join("alive").is_file()
            {
                let alive = file(&p.join("alive"))?;
                if alive.try_lock().is_ok() {
                    fs::remove_dir_all(p)?
                }
            }
        }
        Ok(())
    }
    pub fn room(&self) -> Result<Room> {
        if let Some(bytes) = read(&self.0.join("room.toml"))? {
            return Ok(toml::from_str(std::str::from_utf8(&bytes)?)?);
        }
        let r = process::capacity();
        Ok(Room {
            cpu: (r.cpu * 3 / 4).max(1),
            mem_gb: (r.mem_gb * 3 / 4).max(1),
        })
    }
    pub fn lock(&self) -> Result<Locked<'_>> {
        let lock = file(&self.0.join("lock"))?;
        lock.lock()?;
        check(self.0.symlink_metadata()?, true)?;
        check(self.0.join("jobs").symlink_metadata()?, true)?;
        let q: Queue = match read(&self.0.join("queue.json"))? {
            None => Queue::empty(),
            Some(bytes) => serde_json::from_slice(&bytes)?,
        };
        if q.version != 1 {
            return Err("unsupported queue version".into());
        }
        for e in &q.jobs {
            if !valid(&e.job.id) || e.guard.is_some_and(|g| g.pid <= 1) {
                return Err("invalid queue entry".into());
            }
            check(self.dir(&e.job.id).symlink_metadata()?, true)?;
        }
        Ok(Locked {
            _lock: lock,
            store: self,
            q,
        })
    }
    pub fn look(&self) -> Result<Locked<'_>> {
        let mut l = self.lock()?;
        for i in (0..l.q.jobs.len()).rev() {
            let e = &l.q.jobs[i];
            let dir = self.dir(&e.job.id);
            let alive = OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(dir.join("alive"))?;
            check(alive.metadata()?, false)?;
            match alive.try_lock() {
                Err(TryLockError::WouldBlock) => continue,
                Err(e) => return Err(e.into()),
                _ => {}
            }
            if let Some(g) = e.guard {
                if process::matches(g, g.pid)
                    || e.command.is_some_and(|c| process::matches(c, g.pid))
                {
                    process::send(g.pid, libc::SIGKILL);
                    continue;
                }
                // A new leader with the same number proves the old group is gone.
                if process::identify(g.pid, g.pid).is_err() && process::members(g.pid, true)? {
                    continue;
                }
            }
            let reason = if e.running {
                "job lost"
            } else {
                "never started"
            };
            l.finish(i, Outcome::new(76, reason))?;
        }
        Ok(l)
    }
}
impl Locked<'_> {
    pub fn save(&self) -> Result<()> {
        save(&self.store.0.join("queue.json"), &self.q)
    }
    pub fn finish(&mut self, i: usize, result: Outcome) -> Result<()> {
        let e = self.q.jobs.remove(i);
        let path = self.store.dir(&e.job.id).join("result.json");
        if !path.try_exists()? {
            save(&path, &result)?;
            let end = now();
            let start = if e.running { e.job.since } else { end };
            let line = serde_json::json!({"job":e.job,"waited":start.saturating_sub(e.queued),"ran":end.saturating_sub(start),"result":result});
            writeln!(file(&self.store.0.join("history.jsonl"))?, "{line}")?;
        }
        self.save()
    }
}
