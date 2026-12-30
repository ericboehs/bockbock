use crate::{
    Result,
    files::{self, Kind, List},
    store::{self, Store},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    fs::{self, File},
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Serialize, Deserialize, Clone)]
pub struct Plan {
    pub name: String,
    pub sub: String,
    pub bring: Vec<String>,
    pub list: List,
    pub mask: u32,
}
#[derive(Serialize, Deserialize, Clone)]
pub struct Destination {
    pub root: PathBuf,
    pub checkout: (u64, u64),
    pub called: SystemTime,
    pub token: String,
    pub bring: Vec<String>,
    pub mask: u32,
}
pub struct Scratch {
    pub path: PathBuf,
    _pin: File,
}
impl Scratch {
    pub fn new(s: &Store) -> Result<Self> {
        let p = s.0.join(format!("transfer-{}", files::random()?));
        let _lock = s.lock()?;
        fs::create_dir(&p)?;
        let pin = store::file(&p.join("pin"))?;
        pin.try_lock()?;
        Ok(Self { path: p, _pin: pin })
    }
}
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}
pub fn root() -> Result<PathBuf> {
    Ok(std::env::current_dir()?
        .ancestors()
        .find(|p| p.join(".git").exists())
        .ok_or("outside git; use --no-copy")?
        .to_owned())
}
fn suffix(id: &[u8], root: &Path) -> Result<String> {
    let key = [id, root.as_os_str().as_encoded_bytes()].concat();
    Ok(files::hash(&mut key.as_slice(), std::io::sink())?.0[..8].into())
}
#[test]
fn forget_identity() {
    let id = br#""0123456789abcdef0123456789abcdef""#;
    assert_eq!(suffix(id, Path::new("/shop")).unwrap(), "81404cd8");
}
pub fn identity(path: Option<&str>) -> Result<Option<String>> {
    let root = if let Some(path) = path {
        let absolute = std::env::current_dir()?.join(path);
        let mut prefix = absolute.as_path();
        while let Err(e) = prefix.symlink_metadata() {
            if e.kind() != std::io::ErrorKind::NotFound || prefix.file_name().is_none() {
                return Err(e.into());
            }
            prefix = prefix.parent().unwrap();
        }
        let mut root = prefix.canonicalize()?;
        root.extend(absolute.strip_prefix(prefix)?.components());
        root
    } else {
        root()?
    };
    store::read(&Store::open()?.0.join("caller-id"))?
        .map(|id| suffix(&id, &root))
        .transpose()
}
fn valid(n: &str) -> bool {
    n.rsplit_once('-').is_some_and(|(p, id)| {
        !n.bytes().any(|b| b.is_ascii_uppercase())
            && !p.is_empty()
            && p.len() <= 40
            && !p.starts_with('.')
            && p.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
            && store::valid(id)
    })
}
fn directory(p: &Path) -> Result<()> {
    fs::create_dir_all(p)?;
    store::directory(p)
}
impl Plan {
    pub fn new(
        s: &Store,
        project: &str,
        bring: &[String],
        mask: u32,
        cache: &Path,
        check: impl FnMut() -> Result<()>,
    ) -> Result<(Self, Destination)> {
        let called = SystemTime::now();
        let root = root()?;
        let (dir, checkout) = files::checkout(&root)?;
        let cwd = std::env::current_dir()?;
        let sub = cwd.strip_prefix(&root)?.to_str().ok_or("not UTF-8")?;
        let bring: Vec<_> = bring
            .iter()
            .map(|p| {
                let p = p.trim_start_matches("./").trim_end_matches('/');
                if sub.is_empty() {
                    p.into()
                } else {
                    format!("{sub}/{p}")
                }
            })
            .collect();
        let id = {
            let _lock = s.lock()?;
            let path = s.0.join("caller-id");
            if store::read(&path)?.is_none() {
                store::save(&path, &files::random()?)?
            }
            store::read(&path)?.unwrap()
        };
        let mut prefix: String = project
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || "._-".contains(*c))
            .skip_while(|c| *c == '.')
            .take(40)
            .collect();
        if prefix.is_empty() {
            prefix.push('_')
        }
        let name = format!("{}-{}", prefix.to_ascii_lowercase(), suffix(&id, &root)?);
        let plan = Self {
            name,
            sub: sub.into(),
            bring: bring.clone(),
            list: files::project(&root, Some(cache), check)?,
            mask,
        };
        plan.check()?;
        let dest = Destination {
            root,
            checkout,
            bring,
            mask,
            called,
            token: files::random()?,
        };
        for path in &dest.bring {
            if let Some((parent, _)) = path.rsplit_once('/') {
                files::walk(&dir, parent, None, false)?;
            }
            files::publish(s, &dest, path, None)?;
        }
        Ok((plan, dest))
    }
    pub fn check(&self) -> Result<()> {
        if !valid(&self.name)
            || (!self.sub.is_empty() && !files::valid(&self.sub))
            || self.list.iter().any(|(p, _)| files::below(&self.sub, p))
            || self.mask > 0o777
        {
            return Err("invalid warm folder".into());
        }
        files::check(&self.list, None)?;
        for (i, b) in self.bring.iter().enumerate() {
            let overlaps = |p: &str| files::overlaps(b, p);
            if !files::valid(b)
                || self.bring[..i].iter().any(|p| overlaps(p))
                || self.list.iter().any(|(p, _)| overlaps(p))
            {
                return Err(format!(
                    "cannot bring {b:?}; use a separate result path and add it to .gitignore"
                )
                .into());
            }
        }
        Ok(())
    }
    pub fn folder(&self, s: &Store) -> Result<PathBuf> {
        let folders = s.0.join("folders");
        directory(&folders)?;
        let p = folders.join(&self.name);
        directory(&p)?;
        directory(&p.join("blobs"))?;
        Ok(p)
    }
    fn work(&self, s: &Store) -> Result<File> {
        let path = self.folder(s)?.join("work");
        directory(&path)?;
        Ok(File::open(path)?)
    }
    pub fn prepare(&self, s: &Store) -> Result<()> {
        let folder = self.folder(s)?;
        let path = folder.join("files.json");
        let root = self.work(s)?;
        let mut union = previous(&path)?;
        let names: HashSet<_> = self.list.iter().map(|(p, _)| p).collect();
        union.retain(|(p, _)| !names.contains(p));
        let obsolete = union.len();
        union.extend_from_slice(&self.list);
        store::save(&path, &union)?;
        let mut dirty = HashSet::new();
        for (p, _) in &union[..obsolete] {
            if !files::valid(p) {
                return Err("bad old list".into());
            }
            files::delete(&root, p, &mut dirty)?
        }
        for parent in dirty {
            files::walk(&root, parent, None, true)?
                .ok_or("missing parent")?
                .sync_all()?
        }
        for (p, k) in &self.list {
            files::apply(&root, p, k, &folder.join("blobs"), self.mask)?
        }
        for path in &self.bring {
            files::clear(&root, path)?;
        }
        let cwd = files::walk(&root, &self.sub, Some(self.mask), true)?.unwrap();
        gate("BOCK_TEST_PREPARE_GATE")?;
        rustix::process::fchdir(cwd)?;
        store::save(&path, &self.list)
    }
    pub fn collect(&self, s: &Store, job: &Path) -> Result<()> {
        if self.bring.is_empty() {
            return Ok(());
        }
        let cache = job.join("results");
        fs::create_dir(&cache)?;
        let list = files::results(&self.work(s)?, &self.bring, &cache)?;
        store::save(&job.join("results.json"), &list)
    }
}
fn previous(p: &Path) -> Result<List> {
    Ok(serde_json::from_slice(
        &store::read(p)?.unwrap_or_else(|| b"[]".to_vec()),
    )?)
}
fn hashes(list: List) -> HashSet<String> {
    let mut hashes = HashSet::new();
    for (_, kind) in list {
        if let Kind::Data(h, ..) = kind {
            hashes.insert(h);
        }
    }
    hashes
}

pub fn clean(s: &Store) -> Result<()> {
    clean_with(s, || {}, || {})
}
fn clean_with(s: &Store, on_contention: impl FnOnce(), on_locked: impl FnOnce()) -> Result<()> {
    let cleaner = store::file(&s.0.join("cleaner"))?;
    match cleaner.try_lock() {
        Err(fs::TryLockError::WouldBlock) => {
            on_contention();
            cleaner.lock()?;
        }
        other => other?,
    }
    let cfg = s.config()?;
    let base = s.0.join("folders");
    directory(&base)?;
    let trash = s.0.join("trash");
    directory(&trash)?;
    empty_trash(s)?;
    on_locked();
    while let Some(p) = retire(s, &base, &trash, &cfg)? {
        files::remove(&File::open(&trash)?, p.file_name().unwrap())?;
    }
    Ok(())
}
pub fn gate(key: &str) -> Result<()> {
    if let Some(path) = std::env::var_os(key) {
        File::open(path)?.lock()?
    }
    Ok(())
}
pub fn sweep(s: &Store) -> Result<()> {
    let cleaner = store::file(&s.0.join("cleaner"))?;
    cleaner.lock()?;
    empty_trash(s)
}
pub fn empty_trash(s: &Store) -> Result<()> {
    gate("BOCK_TEST_TRASH_GATE")?;
    let trash = s.0.join("trash");
    store::directory(&trash)?;
    let d = File::open(&trash)?;
    for entry in fs::read_dir(trash)? {
        let name = entry?.file_name();
        let _ = files::remove(&d, name.as_os_str());
    }
    Ok(())
}
pub fn forget(s: &Store, key: &str) -> Result<usize> {
    if !store::valid(key) {
        return Err("invalid folder suffix".into());
    }
    let lock = s.look()?;
    let base = s.0.join("folders");
    let trash = s.0.join("trash");
    directory(&base)?;
    directory(&trash)?;
    let mut targets = Vec::new();
    for entry in fs::read_dir(base)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if valid(&name) && name.ends_with(key) {
            store::directory(&entry.path())?;
            targets.push((entry.path(), trash.join(files::random()?)));
        }
    }
    if targets.is_empty() {
        return Ok(0);
    }
    for e in &lock.q.jobs {
        if e.job.warm.as_ref().is_some_and(|n| n.ends_with(key))
            && store::read(&s.dir(&e.job.id).join("result.json"))?.is_none()
        {
            return Err(format!("warm folder in use by {}", e.job.id).into());
        }
    }
    unfinished(s, true, |id, dir, plan| {
        if plan.name.ends_with(key) {
            let busy = format!("warm folder in use by {id}");
            for pin in ["alive", "copying"] {
                if let Some(f) = store::open(&dir.join(pin), false)?
                    && f.try_lock().is_err()
                {
                    return Err(busy.into());
                }
            }
            if !store::old(dir, 900) || lock.q.jobs.iter().any(|e| e.job.id == id) {
                return Err(busy.into());
            }
        }
        Ok(())
    })?;
    for (i, (src, dest)) in targets.iter().enumerate() {
        if let Err(e) = fs::rename(src, dest) {
            for (from, to) in &targets[..i] {
                let _ = fs::rename(to, from);
            }
            return Err(e.into());
        }
    }
    Ok(targets.len())
}
fn unfinished(
    s: &Store,
    strict: bool,
    mut visit: impl FnMut(&str, &Path, Plan) -> Result<()>,
) -> Result<()> {
    for e in fs::read_dir(s.0.join("jobs"))? {
        let e = e?;
        let p = e.path();
        if !store::valid(&e.file_name().to_string_lossy())
            || !e.file_type()?.is_dir()
            || store::read(&p.join("result.json"))?.is_some()
        {
            continue;
        }
        if let Some(data) = store::read(&p.join("plan.json"))? {
            let plan: Plan = serde_json::from_slice(&data)?;
            if strict && !valid(&plan.name) {
                return Err("bad plan name".into());
            }
            visit(&e.file_name().to_string_lossy(), &p, plan)?;
        } else if strict && store::open(&p.join("copying"), false)?.is_some() {
            return Err("missing copy plan".into());
        }
    }
    Ok(())
}
fn retire(s: &Store, base: &Path, trash: &Path, cfg: &store::Config) -> Result<Option<PathBuf>> {
    let _lock = s.lock()?;
    let mut active = HashMap::<String, HashSet<String>>::new();
    unfinished(s, false, |_, _, plan| {
        active
            .entry(plan.name)
            .or_default()
            .extend(hashes(plan.list));
        Ok(())
    })?;
    let mut idle = vec![];
    for e in fs::read_dir(base)? {
        let e = e?;
        let name = e.file_name().to_string_lossy().into_owned();
        let p = e.path();
        if !valid(&name) || !e.file_type()?.is_dir() {
            continue;
        }
        store::directory(&p)?;
        let mut keep = hashes(previous(&p.join("files.json"))?);
        if let Some(extra) = active.remove(&name) {
            keep.extend(extra)
        } else {
            idle.push((e.metadata()?.modified()?, p.clone()))
        }
        let blobs = p.join("blobs");
        if matches!(blobs.symlink_metadata(), Err(e) if e.kind() == std::io::ErrorKind::NotFound) {
            continue;
        }
        store::directory(&blobs)?;
        for b in fs::read_dir(blobs)? {
            let b = b?;
            let h = b.file_name().to_string_lossy().into_owned();
            if h.starts_with(".part-") && store::old(&b.path(), 86400)
                || h.len() == 64 && h.bytes().all(|v| v.is_ascii_hexdigit()) && !keep.contains(&h)
            {
                fs::remove_file(b.path())?
            }
        }
    }
    idle.sort();
    if let Some((last, p)) = idle.into_iter().next() {
        let st = rustix::fs::statvfs(base)?;
        let free = std::env::var("BOCK_TEST_FREE_GB")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(st.f_bavail.saturating_mul(st.f_frsize) / 1_000_000_000);
        if SystemTime::now()
            .duration_since(last)
            .unwrap_or_default()
            .as_secs()
            / 86400
            < cfg.keep_days.unwrap_or(7)
            && free >= cfg.keep_free_gb.unwrap_or(20)
        {
            return Ok(None);
        }
        let dest = trash.join(files::random()?);
        fs::rename(p, &dest)?;
        return Ok(Some(dest));
    }
    Ok(None)
}
#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::DirBuilderExt;

    fn fixture() -> Store {
        let s = Store(
            std::env::temp_dir().join(files::random().unwrap()),
            String::new(),
        );
        for name in ["", "jobs", "folders", "trash", "folders/shop-12345678"] {
            fs::DirBuilder::new()
                .mode(0o700)
                .create(s.0.join(name))
                .unwrap();
        }
        store::save(&s.0.join("queue.json"), &crate::queue::Queue::empty()).unwrap();
        fs::write(s.0.join("room.toml"), "keep_days = 0").unwrap();
        s
    }
    #[test]
    fn retires_folder_without_blobs() {
        let s = fixture();
        clean(&s).unwrap();
        assert!(!s.0.join("folders/shop-12345678").exists());
        fs::remove_dir_all(s.0).unwrap();
    }
    #[test]
    fn duplicate_keeper_skips_cleanup() {
        let s = fixture();
        let dir = s.dir("abcd1234");
        fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let alive = store::file(&dir.join("alive")).unwrap();
        alive.lock().unwrap();
        let marker = s.0.join("trash/marker");
        File::create(&marker).unwrap();
        let task = || crate::keeper::Task {
            store: &s,
            job: serde_json::from_value(serde_json::json!({
                "id":"abcd1234","project":"shop","what":"test","cpu":1,"mem_gb":1,
                "alone":false,"priority":"normal","since":0
            }))
            .unwrap(),
            plan: Some(Plan {
                name: "shop-12345678".into(),
                sub: String::new(),
                bring: vec![],
                list: vec![],
                mask: 0,
            }),
            args: vec![],
            env: Default::default(),
            limit: std::time::Duration::ZERO,
            time: crate::Timing::new(),
            mask: 0,
            room: s.room().unwrap(),
        };
        let busy = task().keep();
        drop(alive);
        File::create(dir.join("result.json")).unwrap();
        let done = task().keep();
        let untouched = marker.exists();
        fs::remove_dir_all(s.0).unwrap();
        assert!(untouched);
        assert!(busy.is_err() && done.is_err());
    }

    #[test]
    fn retirement_waits_for_other_cleaner() {
        let s = fixture();
        let folder = s.0.join("folders/shop-12345678");
        fs::DirBuilder::new()
            .mode(0o700)
            .create(folder.join("blobs"))
            .unwrap();
        let lock = store::file(&s.0.join("cleaner")).unwrap();
        lock.lock().unwrap();
        std::thread::scope(|scope| {
            let (tx, rx) = std::sync::mpsc::channel();
            let (resume, paused) = std::sync::mpsc::channel();
            let store = &s;
            let timeout = std::time::Duration::from_secs(60);
            scope.spawn(move || {
                clean_with(
                    store,
                    || tx.send(()).unwrap(),
                    || {
                        tx.send(()).unwrap();
                        paused.recv_timeout(timeout).unwrap();
                    },
                )
                .unwrap()
            });
            let contention = rx.recv_timeout(timeout);
            drop(lock);
            contention.unwrap();
            rx.recv_timeout(timeout).unwrap();
            let probe = store::file(&s.0.join("cleaner")).unwrap();
            assert!(matches!(
                probe.try_lock(),
                Err(fs::TryLockError::WouldBlock)
            ));
            assert!(folder.exists());
            resume.send(()).unwrap();
        });
        assert!(!folder.exists());
        fs::remove_dir_all(s.0).unwrap();
    }
}
