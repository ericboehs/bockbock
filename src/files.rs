use crate::{
    Result,
    folders::Destination,
    store::{self, Store},
};
use rustix::{fs::*, io::Errno};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    fs::{self, File},
    io::{self, Read, Write},
    os::unix::fs::MetadataExt,
    path::Path,
    process::Command,
};

#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub enum Kind {
    Data(String, u64, bool),
    Link(String),
    Dir,
}
pub type List = Vec<(String, Kind)>;
pub const MAX: usize = 64 * 1024 * 1024;
pub fn valid(s: &str) -> bool {
    s.len() <= 4096
        && !s.contains('\0')
        && s.split('/')
            .all(|p| !matches!(p, "" | "." | "..") && !p.eq_ignore_ascii_case(".git"))
}
pub fn below(path: &str, root: &str) -> bool {
    Path::new(path).starts_with(root)
}
pub fn overlaps(a: &str, b: &str) -> bool {
    let (a, b) = (a.to_lowercase(), b.to_lowercase());
    below(&a, &b) || below(&b, &a)
}
pub fn check(list: &List, roots: Option<&[String]>) -> Result<BTreeMap<String, u64>> {
    if list.len() > 200000 || serde_json::to_vec(list)?.len() > MAX {
        return Err("list too large".into());
    }
    let mut seen = HashMap::new();
    let mut blobs = BTreeMap::new();
    for (path, k) in list {
        if !valid(path) || roots.is_some_and(|rs| !rs.iter().any(|r| below(path, r))) {
            return Err(format!("invalid path {path:?}").into());
        }
        for part in Path::new(path)
            .ancestors()
            .take_while(|p| !p.as_os_str().is_empty())
        {
            let p = part.to_str().unwrap();
            let key = p.to_lowercase();
            let dir = p != path || *k == Kind::Dir;
            let (original, is_dir, explicit) = seen.entry(key).or_insert((p, dir, false));
            if *original != p || *is_dir != dir || (*explicit && p == path) {
                return Err(format!("conflicting paths {original:?} and {path:?}").into());
            }
            *explicit |= p == path;
        }
        match k {
            Kind::Data(h, n, _)
                if h.len() == 64
                    && h.bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) =>
            {
                if blobs.insert(h.clone(), *n).is_some_and(|old| old != *n) {
                    return Err("inconsistent size".into());
                }
            }
            Kind::Link(t) if !t.is_empty() && !t.contains('\0') => (),
            Kind::Dir if roots.is_some() => (),
            _ => return Err("bad entry".into()),
        }
    }
    Ok(blobs)
}
pub fn random() -> Result<String> {
    let mut bytes = [0; 16];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(format!("{:032x}", u128::from_ne_bytes(bytes)))
}
pub fn hash(input: &mut impl Read, mut out: impl Write) -> Result<(String, u64)> {
    let mut h = Sha256::new();
    let mut buf = [0; 65536];
    let mut size = 0;
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        out.write_all(&buf[..n])?;
        size += n as u64;
    }
    Ok((format!("{:x}", h.finalize()), size))
}
fn kind(d: &File, n: impl rustix::path::Arg) -> rustix::io::Result<FileType> {
    Ok(FileType::from_raw_mode(
        statat(d, n, AtFlags::SYMLINK_NOFOLLOW)?.st_mode,
    ))
}
fn open(d: &File, n: impl rustix::path::Arg, flags: OFlags) -> Result<File> {
    let f: File = openat(
        d,
        n,
        flags | OFlags::NOFOLLOW | OFlags::CLOEXEC | OFlags::NONBLOCK,
        Mode::empty(),
    )?
    .into();
    if flags.contains(OFlags::DIRECTORY) {
        same_device(d.metadata()?.dev(), f.metadata()?.dev())?;
    }
    Ok(f)
}
fn same_device(a: u64, b: u64) -> rustix::io::Result<()> {
    if a != b {
        return Err(Errno::XDEV);
    }
    Ok(())
}
#[test]
fn devices() {
    assert!(same_device(1, 1).is_ok());
    assert!(same_device(1, 2).is_err());
}
fn writable(d: &File) -> Result<()> {
    let bits = d.metadata()?.mode() & 0o777;
    if bits & 0o700 != 0o700 {
        fchmod(d, Mode::from_raw_mode((bits | 0o700) as _))?
    }
    Ok(())
}
fn children(d: &File) -> Result<Vec<std::ffi::CString>> {
    let mut names = vec![];
    for e in Dir::read_from(d)? {
        let e = e?;
        let n = e.file_name();
        if n != c"." && n != c".." {
            names.push(n.to_owned())
        }
    }
    Ok(names)
}
pub fn remove(d: &File, n: impl rustix::path::Arg + Copy) -> Result<()> {
    let flags = match kind(d, n) {
        Err(Errno::NOENT) => return Ok(()),
        Ok(FileType::Directory) => {
            let sub = open(d, n, OFlags::DIRECTORY)?;
            writable(&sub)?;
            for name in children(&sub)? {
                remove(&sub, name.as_c_str())?
            }
            AtFlags::REMOVEDIR
        }
        other => {
            other?;
            AtFlags::empty()
        }
    };
    unlinkat(d, n, flags)?;
    Ok(())
}
// Each lookup consumes exactly one component relative to an already pinned directory.
pub fn walk(root: &File, path: &str, mask: Option<u32>, repair: bool) -> Result<Option<File>> {
    let mut d = root.try_clone()?;
    for part in path.split('/').filter(|p| !p.is_empty()) {
        if repair {
            writable(&d)?
        }
        let create = mask.is_some();
        match kind(&d, part) {
            Ok(FileType::Directory) => (),
            Err(Errno::NOENT) if !create => return Ok(None),
            Ok(_) if !create && repair => return Ok(None),
            Ok(_) if !create => return Err(Errno::NOTDIR.into()),
            other => {
                if !matches!(other, Err(Errno::NOENT)) {
                    other?;
                    if !repair {
                        return Err("unsafe result parent".into());
                    }
                    remove(&d, part)?
                }
                mkdir(&d, part, mask.unwrap())?;
            }
        }
        d = open(&d, part, OFlags::DIRECTORY)?;
    }
    if repair {
        writable(&d)?
    }
    Ok(Some(d))
}
fn mkdir(d: &File, n: &str, mask: u32) -> Result<()> {
    mkdirat(d, n, Mode::RWXU)?;
    fchmod(
        open(d, n, OFlags::DIRECTORY)?,
        Mode::from_raw_mode((0o777 & !mask) as _),
    )?;
    Ok(())
}
fn split(path: &str) -> (&str, &str) {
    path.rsplit_once('/').unwrap_or(("", path))
}
fn snapshot(
    d: &File,
    path: &str,
    list: &mut List,
    cache: Option<&Path>,
    recursive: bool,
) -> Result<()> {
    let n = split(path).1;
    let k = match kind(d, n) {
        Err(Errno::NOENT) => return Ok(()),
        Ok(FileType::Directory) if recursive => Kind::Dir,
        Ok(FileType::Directory) => return Ok(()),
        Ok(FileType::Symlink) => Kind::Link(readlinkat(d, n, Vec::new())?.into_string()?),
        Ok(FileType::RegularFile) => {
            let mut f = open(d, n, OFlags::RDONLY)?;
            let before = f.metadata()?;
            let (h, size) = if let Some(cache) = cache {
                let t = cache.join("content");
                let mut out = File::create_new(&t)?;
                let data = hash(&mut f, &mut out)?;
                fs::rename(t, cache.join(&data.0))?;
                data
            } else {
                hash(&mut f, io::sink())?
            };
            if recursive
                && (size != before.len() || before.modified()? != f.metadata()?.modified()?)
            {
                return Err("file changed during copy".into());
            }
            Kind::Data(h, size, before.mode() & 0o111 != 0)
        }
        other => {
            other?;
            return Err(format!("unsupported file {path:?}").into());
        }
    };
    if list.len() >= 200000 {
        return Err("list too large".into());
    }
    list.push((path.into(), k.clone()));
    if k == Kind::Dir {
        let sub = open(d, n, OFlags::DIRECTORY)?;
        for child in children(&sub)? {
            let child = format!("{path}/{}", child.to_str()?);
            snapshot(&sub, &child, list, cache, true)?
        }
    }
    Ok(())
}
pub fn results(root: &File, roots: &[String], cache: &Path) -> Result<List> {
    let mut list = vec![];
    for path in roots {
        if let Some(d) = walk(root, split(path).0, None, false)? {
            snapshot(&d, path, &mut list, Some(cache), true)?
        }
    }
    check(&list, Some(roots))?;
    Ok(list)
}
pub fn git_command() -> Command {
    let mut cmd = Command::new("git");
    for (key, _) in std::env::vars_os() {
        if key.as_encoded_bytes().starts_with(b"GIT_") {
            cmd.env_remove(key);
        }
    }
    cmd
}
fn git(
    root: &Path,
    prefix: &str,
    visit: &mut impl FnMut(&File, &str) -> Result<()>,
    quiet: bool,
) -> Result<()> {
    let base = root.join(prefix);
    let dir = File::open(&base)?;
    let output = |args: &[&str]| -> Result<Vec<String>> {
        let out = git_command()
            .current_dir(&base)
            .args(["ls-files", "-z"])
            .args(args)
            .output()?;
        if !out.status.success() {
            return Err(String::from_utf8_lossy(&out.stderr).into_owned().into());
        }
        out.stdout
            .split(|b| *b == 0)
            .filter(|b| !b.is_empty())
            .map(|b| {
                std::str::from_utf8(b)
                    .map(String::from)
                    .map_err(|_| format!("not UTF-8: {:?}", String::from_utf8_lossy(b)).into())
            })
            .collect()
    };
    let modules: std::collections::HashSet<_> = output(&["--stage"])?
        .into_iter()
        .filter(|s| s.starts_with("160000 "))
        .filter_map(|s| Some(s.split_once('\t')?.1.to_owned()))
        .collect();
    for entry in output(&["--cached", "--others", "--exclude-standard"])? {
        let path = entry.trim_end_matches('/');
        let full = format!("{prefix}{path}");
        if !valid(path) {
            return Err(format!("bad git path {path:?}").into());
        }
        if full.to_lowercase().split('/').any(|p| {
            p.starts_with(".env")
                || p.strip_prefix(".bock-")
                    .is_some_and(|v| v.len() == 32 && v.bytes().all(|b| b.is_ascii_hexdigit()))
                || [".pem", ".key", ".p8", ".p12", ".jks", ".keystore"]
                    .iter()
                    .any(|s| p.ends_with(s))
        }) {
            if !quiet {
                eprintln!("bock: omitted {full:?}");
            }
            continue;
        }
        let (parent, n) = split(path);
        let d = match walk(&dir, parent, None, false) {
            Ok(Some(d)) => d,
            Ok(None) => continue,
            Err(e) if e.downcast_ref() == Some(&Errno::NOTDIR) => continue,
            Err(e) => return Err(e),
        };
        if matches!(kind(&d, n), Ok(FileType::Directory)) {
            if modules.contains(path) && kind(&open(&d, n, OFlags::DIRECTORY)?, ".git").is_ok() {
                git(root, &format!("{full}/"), visit, quiet)?
            } else if !quiet && entry.ends_with('/') {
                eprintln!("bock: omitted nested repository {full:?}")
            }
        } else if kind(&d, n) != Err(Errno::NOENT) {
            visit(&d, &full)?
        }
    }
    Ok(())
}
type Stamp = (u64, u64, i64, i64, i64, i64, i64);
fn stamp(d: &File, p: &str) -> rustix::io::Result<Stamp> {
    let m = statat(d, split(p).1, AtFlags::SYMLINK_NOFOLLOW)?;
    Ok((
        m.st_dev as _,
        m.st_ino as _,
        m.st_size as _,
        m.st_mtime as _,
        m.st_mtime_nsec as _,
        m.st_ctime as _,
        m.st_ctime_nsec as _,
    ))
}
#[test]
fn pinned_stamp() {
    let root = std::env::temp_dir().join(random().unwrap());
    fs::create_dir(&root).unwrap();
    let old = File::open(&root).unwrap();
    fs::write(root.join("a"), "old").unwrap();
    let saved = root.with_extension("saved");
    fs::rename(&root, &saved).unwrap();
    fs::create_dir(&root).unwrap();
    fs::write(root.join("a"), "new").unwrap();
    assert_ne!(
        stamp(&old, "src/a").unwrap(),
        stamp(&File::open(&root).unwrap(), "src/a").unwrap()
    );
    fs::remove_dir_all(root).unwrap();
    fs::remove_dir_all(saved).unwrap();
}
pub fn project(
    root: &Path,
    cache: Option<&Path>,
    mut proceed: impl FnMut() -> Result<()>,
) -> Result<List> {
    proceed()?;
    for attempt in 1..=3 {
        let mut list = vec![];
        let mut seen = HashMap::new();
        let mut changed = false;
        let mut visit = |d: &File, p: &str| {
            proceed()?;
            let read = (|| {
                seen.insert(p.to_owned(), stamp(d, p)?);
                snapshot(d, p, &mut list, cache, false)
            })();
            match read {
                Err(e)
                    if e.downcast_ref() == Some(&Errno::NOENT)
                        || e.downcast_ref::<io::Error>()
                            .is_some_and(|e| e.kind() == io::ErrorKind::NotFound) =>
                {
                    changed = true;
                    Ok(())
                }
                other => other,
            }
        };
        git(root, "", &mut visit, attempt > 1)?;
        let mut recheck = |d: &File, p: &str| {
            proceed()?;
            changed |= seen.remove(p) != stamp(d, p).ok();
            Ok(())
        };
        git(root, "", &mut recheck, true)?;
        if changed || !seen.is_empty() {
            if attempt < 3 {
                continue;
            }
            eprintln!("bock: files changed while copying; using last list");
        }
        list.sort_by(|a, b| a.0.cmp(&b.0));
        list.dedup();
        check(&list, None)?;
        return Ok(list);
    }
    Err("files keep changing".into())
}
// Return true for a directory. Never upgrade an unlink to recursive removal.
fn unlink_leaf(d: &File, n: &str, seen: rustix::io::Result<FileType>) -> Result<bool> {
    match seen {
        Ok(FileType::Directory) => return Ok(true),
        Err(Errno::NOENT) => (),
        Err(e) => return Err(e.into()),
        Ok(_) => unlinkat(d, n, AtFlags::empty())?,
    }
    Ok(false)
}
pub fn clear(root: &File, path: &str) -> Result<()> {
    let mut d = root.try_clone()?;
    for part in split(path).0.split('/').filter(|p| !p.is_empty()) {
        writable(&d)?;
        if !unlink_leaf(&d, part, kind(&d, part))? {
            return Ok(());
        }
        d = open(&d, part, OFlags::DIRECTORY)?;
    }
    writable(&d)?;
    remove(&d, split(path).1)
}
pub fn delete<'a>(root: &File, path: &'a str, dirty: &mut HashSet<&'a str>) -> Result<()> {
    let (mut parent, n) = split(path);
    let Some(d) = walk(root, parent, None, true)? else {
        while !parent.is_empty() {
            parent = split(parent).0;
            if walk(root, parent, None, true)?.is_some() {
                break;
            }
        }
        dirty.insert(parent);
        return Ok(());
    };
    let seen = kind(&d, n);
    if unlink_leaf(&d, n, seen)? {
        return Ok(());
    }
    dirty.insert(parent);
    if seen == Err(Errno::NOENT) {
        return Ok(());
    }
    while !parent.is_empty() {
        let (up, name) = split(parent);
        let dir = walk(root, up, None, true)?.ok_or("missing parent")?;
        match unlinkat(&dir, name, AtFlags::REMOVEDIR) {
            Err(Errno::NOTEMPTY | Errno::EXIST) => break,
            r => r?,
        }
        dirty.remove(parent);
        dirty.insert(up);
        parent = up;
    }
    Ok(())
}
#[test]
fn refuses_leaf_replaced_by_directory() {
    let path = std::env::temp_dir().join(random().unwrap());
    fs::create_dir(&path).unwrap();
    let d = File::open(&path).unwrap();
    let cache = path.join("cache");
    let missing = kind(&d, "cache");
    fs::write(&cache, "").unwrap();
    let blocker = kind(&d, "cache");
    fs::remove_file(&cache).unwrap();
    fs::create_dir(&cache).unwrap();
    fs::write(cache.join("product"), "").unwrap();
    assert!(!unlink_leaf(&d, "cache", missing).unwrap());
    assert!(unlink_leaf(&d, "cache", blocker).is_err());
    assert!(cache.join("product").exists());
    fs::remove_dir_all(path).unwrap();
}
#[test]
fn syncs_nearest_surviving_ancestor() {
    let path = std::env::temp_dir().join(random().unwrap());
    fs::create_dir_all(path.join("keep")).unwrap();
    let d = File::open(&path).unwrap();
    let mut dirty = HashSet::new();
    delete(&d, "keep/src/lib/a", &mut dirty).unwrap();
    delete(&d, "src/a", &mut dirty).unwrap();
    assert_eq!(dirty, ["keep", ""].into());
    fs::remove_dir_all(path).unwrap();
}
#[test]
fn sync_once() {
    let path = std::env::temp_dir().join(random().unwrap());
    fs::create_dir_all(path.join("src")).unwrap();
    let d = File::open(&path).unwrap();
    let mut dirty = std::collections::HashSet::new();
    for p in ["src/a", "src/b", "src/c"] {
        fs::write(path.join(p), "").unwrap();
    }
    for p in ["src/a", "src/b"] {
        delete(&d, p, &mut dirty).unwrap();
    }
    assert_eq!(dirty, ["src"].into());
    delete(&d, "src/c", &mut dirty).unwrap();
    assert_eq!(dirty, [""].into());
    fs::remove_dir(path).unwrap();
}
pub fn apply(root: &File, path: &str, k: &Kind, cache: &Path, mask: u32) -> Result<()> {
    let (parent, n) = split(path);
    let d = walk(root, parent, Some(mask), true)?.unwrap();
    let current = kind(&d, n);
    match k {
        Kind::Link(t)
            if matches!(current, Ok(FileType::Symlink))
                && readlinkat(&d, n, Vec::new())?.as_bytes() == t.as_bytes() =>
        {
            return Ok(());
        }
        Kind::Data(h, size, x)
            if matches!(current, Ok(FileType::RegularFile))
                && let Ok(mut f) = open(&d, n, OFlags::RDONLY) =>
        {
            let m = f.metadata()?;
            if m.nlink() == 1
                && m.len() == *size
                && (m.mode() & 0o111 != 0) == *x
                && hash(&mut f, io::sink())?.0 == *h
            {
                return Ok(());
            }
        }
        Kind::Dir if matches!(current, Ok(FileType::Directory)) => return Ok(()),
        _ => (),
    }
    remove(&d, n)?;
    match k {
        Kind::Dir => mkdir(&d, n, mask)?,
        Kind::Link(t) => symlinkat(t.as_str(), &d, n)?,
        Kind::Data(h, size, x) => {
            let mut out: File = openat(
                &d,
                n,
                OFlags::CREATE | OFlags::EXCL | OFlags::WRONLY | OFlags::NOFOLLOW,
                Mode::RWXU,
            )?
            .into();
            let mut input = store::required(&cache.join(h))?;
            if hash(&mut input, &mut out)? != (h.clone(), *size) {
                fs::remove_file(cache.join(h))?;
                return Err("stored copy was damaged and removed; run again".into());
            }
            fchmod(
                &out,
                Mode::from_raw_mode(((if *x { 0o777 } else { 0o666 }) & !mask) as _),
            )?;
        }
    }
    Ok(())
}
pub fn publish(
    s: &Store,
    dest: &Destination,
    path: &str,
    stage: Option<(&File, &File, &str, &mut bool)>,
) -> Result<()> {
    use std::time::SystemTime;
    let _lock = s.lock()?;
    let db = s.0.join("brought.json");
    type Identity = (u64, u64, Option<SystemTime>);
    let mut map: BTreeMap<std::path::PathBuf, (Identity, SystemTime)> =
        serde_json::from_slice(&store::read(&db)?.unwrap_or_else(|| b"{}".to_vec()))?;
    let before = map.len();
    map.retain(|p, _| !matches!(p.symlink_metadata(),Err(e) if e.kind()==io::ErrorKind::NotFound));
    let target = dest.root.join(path);
    if map.iter().any(|(p, (_, time))| {
        *time > dest.called && overlaps(&target.to_string_lossy(), &p.to_string_lossy())
    }) {
        return Err(format!("{path}: newer results already brought").into());
    }
    let identity = |p: &Path| {
        p.symlink_metadata()
            .map(|m| (m.dev(), m.ino(), m.created().ok()))
    };
    let old = match identity(&target) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Ok(id) if map.get(&target).is_some_and(|v| v.0 == id) => Some(id),
        Ok(_) => {
            return Err(format!("{path} exists and wasn't brought by bock; move it away").into());
        }
        Err(e) => return Err(e.into()),
    };
    let Some((d, tmp, name, keep)) = stage else {
        if before != map.len() {
            store::save(&db, &map)?
        }
        return Ok(());
    };
    let dir = target.with_file_name(name);
    let new = identity(&dir.join("new"))?;
    let n = split(path).1;
    let exchange = || renameat_with(tmp, "new", d, n, RenameFlags::EXCHANGE);
    let place = |from: &str| match renameat_with(tmp, from, d, n, RenameFlags::NOREPLACE) {
        Err(Errno::INVAL | Errno::NOTSUP | Errno::NOSYS) => renameat(tmp, from, d, n),
        other => other,
    };
    if std::env::var_os("BOCK_TEST_PUBLISH_GATE").is_some() {
        mkdirat(tmp, "ready", Mode::RWXU)?;
        crate::folders::gate("BOCK_TEST_PUBLISH_GATE")?;
    }
    let mut exchanged = false;
    let mut installed = false;
    let commit = (|| -> Result<io::Result<()>> {
        if old.is_some() {
            match exchange() {
                Err(Errno::INVAL | Errno::NOTSUP | Errno::NOSYS) => renameat(d, n, tmp, "old")?,
                Ok(()) => exchanged = true,
                Err(e) => return Err(e.into()),
            }
            *keep = true;
        }
        if !exchanged {
            place("new")?;
        }
        installed = true;
        if let Some(expected) = old
            && identity(&dir.join(if exchanged { "new" } else { "old" }))? != expected
        {
            return Err("result changed during publication".into());
        }
        map.insert(target, (new, dest.called));
        store::replace(&db, &map)
    })();
    if let Ok(Err(e)) = &commit {
        let _ = writeln!(
            io::stderr(),
            "bock: warning: brought.json installed but directory sync failed: {e}"
        );
    }
    if let Err(e) = &commit
        && (installed || *keep)
    {
        let rollback = (|| -> Result<()> {
            if exchanged {
                exchange()?
            } else {
                if installed {
                    renameat(d, n, tmp, "new")?
                }
                if old.is_some() {
                    place("old")?
                }
            }
            if identity(&dir.join("new"))? != new {
                return Err("unexpected replacement".into());
            }
            Ok(())
        })();
        if let Err(r) = rollback {
            *keep = true;
            let path = dir.display();
            return Err(format!("{e}; rollback failed: {r}; preserved {path}").into());
        }
    }
    *keep = false;
    commit.map(|_| ())
}
pub fn checkout(path: &Path) -> Result<(File, (u64, u64))> {
    let flags = OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let d: File = rustix::fs::open(path, flags, Mode::empty())?.into();
    let m = d.metadata()?;
    Ok((d, (m.dev(), m.ino())))
}
pub fn install(dest: &Destination, list: &List, cache: &Path) -> Result<()> {
    let s = Store::open()?;
    let mask = dest.mask;
    let (root, id) = checkout(&dest.root)?;
    if id != dest.checkout {
        return Err("project folder changed".into());
    }
    for path in &dest.bring {
        if !list.iter().any(|(p, _)| p == path) {
            eprintln!("bock: missing result {path:?}");
            continue;
        }
        let (parent, _) = split(path);
        let d = walk(&root, parent, Some(mask), false)?.unwrap();
        let tmp = format!(".bock-{}", random()?);
        mkdirat(&d, tmp.as_str(), Mode::RWXU)?;
        let stage = open(&d, &tmp, OFlags::DIRECTORY)?;
        let mut keep = false;
        let result = (|| -> Result<()> {
            for (p, k) in list.iter().filter(|(p, _)| below(p, path)) {
                apply(&stage, &format!("new{}", &p[path.len()..]), k, cache, mask)?
            }
            publish(&s, dest, path, Some((&d, &stage, &tmp, &mut keep)))
        })();
        if !keep {
            remove(&d, tmp.as_str())?;
        }
        result?;
    }
    Ok(())
}
