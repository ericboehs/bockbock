use crate::{
    Result, Timing,
    keeper::Task,
    process::{self as p, clock},
    queue::*,
    store::{self, Outcome, Store},
};
use lexopt::prelude::*;
use std::{
    env,
    fs::{self, File},
    io::{self, ErrorKind, Read, Write},
    os::{fd::AsFd, unix::process::CommandExt},
    path::Path,
    process::{Command, Stdio},
    sync::atomic::Ordering,
    thread::sleep,
    time::{Duration, SystemTime},
};

pub struct Options {
    project: Option<String>,
    what: Option<String>,
    cpu: Option<u64>,
    mem: Option<u64>,
    priority: Priority,
    alone: bool,
    limit: Duration,
    args: Vec<String>,
}

pub fn parse(mut rest: Vec<String>) -> Result<Options> {
    let sep = rest
        .iter()
        .position(|s| s == "--")
        .ok_or("expected -- PROGRAM")?;
    let args = rest.split_off(sep + 1);
    if args.is_empty() || args[0].is_empty() {
        return Err("missing program".into());
    }
    rest.pop();
    let mut o = Options {
        project: None,
        what: None,
        cpu: None,
        mem: None,
        priority: Priority::Normal,
        alone: false,
        limit: Duration::from_secs(3600),
        args,
    };
    let mut parser = lexopt::Parser::from_args(rest);
    while let Some(arg) = parser.next()? {
        match arg {
            Long("here") => (),
            Long("project") => o.project = Some(parser.value()?.string()?),
            Long("what") => o.what = Some(parser.value()?.string()?),
            Long("cpu") => o.cpu = Some(parser.value()?.parse()?),
            Long("mem") => o.mem = Some(parser.value()?.parse()?),
            Long("alone") => o.alone = true,
            Long("now") if o.priority == Priority::Normal => o.priority = Priority::Now,
            Long("night") if o.priority == Priority::Normal => o.priority = Priority::Night,
            Long("limit") => {
                let value = parser.value()?.string()?;
                let (n, m) = ["s", "m", "h"]
                    .into_iter()
                    .zip([1, 60, 3600])
                    .find_map(|(u, m)| value.strip_suffix(u).map(|s| (s, m)))
                    .ok_or("expected seconds, minutes or hours")?;
                o.limit =
                    Duration::from_secs(n.parse::<u64>()?.checked_mul(m).ok_or("limit too large")?);
            }
            _ => return Err(arg.unexpected().into()),
        }
    }
    if o.cpu == Some(0) || o.mem == Some(0) || o.limit.is_zero() {
        return Err("needs and limit must be positive".into());
    }
    Ok(o)
}

fn name(path: &Path) -> String {
    path.file_name()
        .unwrap_or(path.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn project(cwd: &Path) -> String {
    let root = cwd
        .ancestors()
        .find(|p| p.join(".git").exists())
        .unwrap_or(cwd);
    if let Ok(s) = fs::read_to_string(root.join(".git"))
        && let Some((main, _)) = s
            .trim()
            .strip_prefix("gitdir: ")
            .and_then(|s| s.rsplit_once("/.git/worktrees/"))
    {
        let mut path = std::path::PathBuf::new();
        for part in root.join(main).components() {
            if part == std::path::Component::ParentDir {
                path.pop();
            } else {
                path.push(part);
            }
        }
        return name(&path);
    }
    name(root)
}

pub fn run(o: Options, mask: u32) -> Result<Outcome> {
    let store = Store::open()?;
    let cwd = env::current_dir()?;
    cwd.to_str().ok_or("working directory is not UTF-8")?;
    let room = store.room()?;
    let needs = Room {
        cpu: o.cpu.unwrap_or((room.cpu / 2).max(1)),
        mem_gb: o.mem.unwrap_or((room.mem_gb / 2).max(1)),
    };
    let mut random = File::open("/dev/urandom")?;
    let mut bytes = [0; 4];
    random.read_exact(&mut bytes)?;
    let id = format!("{:08x}", u32::from_ne_bytes(bytes));
    let dir = store.dir(&id);
    let job = Job {
        id,
        project: o.project.unwrap_or_else(|| project(&cwd)),
        what: o.what.unwrap_or_else(|| name(Path::new(&o.args[0]))),
        needs,
        priority: o.priority,
        alone: o.alone,
        since: store::now(),
    };
    let l = store.look()?;
    if let Ok(parent) = env::var("BOCK_JOB")
        && l.q.running().any(|j| j.id == parent)
    {
        drop(l);
        store::mask(mask);
        let saved = io::stderr().as_fd().try_clone_to_owned()?;
        let stderr = io::stdout().as_fd().try_clone_to_owned()?;
        let err = Command::new(&o.args[0])
            .args(&o.args[1..])
            .stdin(Stdio::null())
            .stderr(stderr)
            .exec();
        // SAFETY: restore the saved diagnostic descriptor after failed exec.
        unsafe {
            libc::dup2(std::os::fd::AsRawFd::as_raw_fd(&saved), 2);
        }
        return Ok(Outcome::failed(&o.args[0], err));
    }
    if !needs.fits(room) {
        return Ok(Outcome::new(2, "job exceeds room"));
    }
    p::signals(false);
    fs::create_dir(&dir)?;
    let request =
        serde_json::json!({"job":job,"command":o.args,"folder":cwd,"limit":o.limit.as_secs()});
    store::file(&dir.join("request.json"))?.write_all(&serde_json::to_vec(&request)?)?;
    store::file(&dir.join("alive"))?;
    store::file(&dir.join("output"))?;
    let lease = store::file(&dir.join("lease"))?;
    drop(l);
    let task = Task {
        store: &store,
        job,
        args: o.args,
        limit: o.limit,
        time: Timing::new(),
        mask,
        room,
    };
    let pid = p::fork()?;
    if pid == 0 {
        let mut registered = false;
        let ok = task.keep(&mut registered).is_ok();
        std::process::exit(if ok {
            0
        } else if registered {
            76
        } else {
            2
        })
    }
    Ok(follow(&task, pid, lease).unwrap_or_else(|e| Outcome::new(76, &e.to_string())))
}

fn follow(task: &Task, pid: i32, lease: File) -> Result<Outcome> {
    let store = task.store;
    let dir = store.dir(&task.job.id);
    let mut output = store::file(&dir.join("output"))?;
    let mut stdout = File::from(io::stdout().as_fd().try_clone_to_owned()?);
    let mut buf = [0; libc::PIPE_BUF];
    let mut pending = &[][..];
    let mut next = clock();
    let mut dead = None;
    let mut broken = false;
    let mut result = None;
    loop {
        if dead.is_none()
            && let Some(code) = p::wait(pid, false)?
        {
            if code == 2 {
                return Ok(Outcome::new(2, "cannot join queue"));
            }
            dead = Some(clock());
        }
        if result.is_none() && (dead.is_some() || pending.is_empty() || broken) {
            let look = dead.map(|_| store.look()).transpose()?;
            if let Some(data) = store::read(&dir.join("result.json"))? {
                result = Some(serde_json::from_slice(&data)?);
            } else if let (Some(l), Some(when)) = (look, dead)
                && (!l.q.jobs.iter().any(|e| e.job.id == task.job.id)
                    || clock() - when > task.time.patience + Duration::from_secs(5))
            {
                result = Some(Outcome::new(76, "keeper lost"));
            }
        }
        if p::CANCEL.load(Ordering::Relaxed) && !broken {
            store::file(&dir.join("cancel"))?;
            broken = true;
        }
        if clock() >= next {
            // A new time needs no space, so a build that fills the disk keeps its caller.
            lease.set_modified(SystemTime::now())?;
            next = clock() + (task.time.lease / 8).min(Duration::from_secs(15));
        }
        if !broken {
            if pending.is_empty() {
                let n = output.read(&mut buf)?;
                pending = &buf[..n];
            }
            if !pending.is_empty() {
                if p::writable(1, task.time.tick()) {
                    match stdout.write(pending) {
                        Ok(n) if n > 0 => pending = &pending[n..],
                        Err(e)
                            if matches!(
                                e.kind(),
                                ErrorKind::WouldBlock | ErrorKind::Interrupted
                            ) =>
                        {
                            sleep(task.time.tick())
                        }
                        _ => p::CANCEL.store(true, Ordering::Relaxed),
                    }
                }
                continue;
            }
        }
        if let Some(data) = result {
            if dead.is_none() {
                p::wait(pid, true)?;
            }
            return Ok(data);
        }
        sleep(task.time.tick())
    }
}
