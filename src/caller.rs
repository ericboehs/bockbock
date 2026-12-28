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
    io::{self, Read, Write},
    os::{fd::AsFd, unix::process::CommandExt},
    path::Path,
    process::{Command, Stdio},
    sync::atomic::Ordering,
    thread::sleep,
    time::Duration,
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

pub fn run(o: Options, mask: u32) -> Result<Outcome> {
    let store = Store::open()?;
    let cwd = env::current_dir()?;
    let room = store.room()?;
    let needs = Room {
        cpu: o.cpu.unwrap_or(room.cpu.div_ceil(2)),
        mem_gb: o.mem.unwrap_or(room.mem_gb.div_ceil(2)),
    };
    let mut random = File::open("/dev/urandom")?;
    let mut bytes = [0; 4];
    random.read_exact(&mut bytes)?;
    let id = format!("{:08x}", u32::from_ne_bytes(bytes));
    let dir = store.dir(&id);
    let job = Job {
        id,
        project: o.project.unwrap_or_else(|| {
            name(
                cwd.ancestors()
                    .find(|p| p.join(".git").exists())
                    .unwrap_or(&cwd),
            )
        }),
        what: o.what.unwrap_or_else(|| name(Path::new(&o.args[0]))),
        needs,
        priority: o.priority,
        alone: o.alone,
        since: store::now(),
    };
    let l = store.look()?;
    if let Ok(parent) = env::var("BOCK_JOB")
        && l.q.jobs.iter().any(|e| {
            e.running
                && e.job.id == parent
                && e.guard
                    .is_some_and(|g| p::identify(std::process::id() as i32, g.pid).is_ok())
        })
    {
        drop(l);
        store::mask(mask);
        let stderr = io::stdout().as_fd().try_clone_to_owned()?;
        let err = Command::new(&o.args[0])
            .args(&o.args[1..])
            .stdin(Stdio::null())
            .stderr(stderr)
            .exec();
        return Ok(Outcome::new(127, &err.to_string()));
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
    let mut lease = store::file(&dir.join("lease"))?;
    lease.write_all(b"0")?;
    drop(l);
    let task = Task {
        store: &store,
        job,
        args: o.args,
        limit: o.limit,
        time: Timing::new(),
        mask,
    };
    let pid = p::fork()?;
    if pid == 0 {
        let ok = task.keep().is_ok();
        std::process::exit(if ok { 0 } else { 76 })
    }
    let mut output = File::open(dir.join("output"))?;
    let mut stdout = io::stdout().lock();
    let mut next = clock();
    let mut count = 0u64;
    let mut dead = None;
    let mut broken = false;
    loop {
        if dead.is_none() && p::wait(pid, false)?.is_some() {
            dead = Some(clock());
        }
        if let Some(when) = dead {
            let l = store.look()?;
            // Unknown surviving group members still reserve the place, but the
            // caller cannot wait indefinitely for a result no one can establish.
            if (!l.q.jobs.iter().any(|e| e.job.id == task.job.id)
                || clock() - when > task.time.patience + Duration::from_secs(5))
                && !dir.join("result.json").try_exists()?
            {
                return Ok(Outcome::new(76, "keeper lost"));
            }
        }
        let result = store::read(&dir.join("result.json"))?;
        if !broken {
            let mut buf = [0; 65536];
            let mut left = if result.is_some() {
                u64::MAX
            } else {
                1024 * 1024
            };
            while left > 0 {
                let n = output.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                left = left.saturating_sub(n as u64);
                if stdout
                    .write_all(&buf[..n])
                    .and_then(|_| stdout.flush())
                    .is_err()
                {
                    broken = true;
                    p::CANCEL.store(true, Ordering::Relaxed);
                    break;
                }
            }
        }
        if let Some(data) = result {
            if dead.is_none() {
                p::wait(pid, true)?;
            }
            return Ok(serde_json::from_slice(&data)?);
        }
        if p::CANCEL.load(Ordering::Relaxed) {
            store::file(&dir.join("cancel"))?;
        }
        if clock() >= next {
            count += 1;
            lease.set_len(0)?;
            write!(lease, "{count}")?;
            next = clock() + (task.time.lease / 8).min(Duration::from_secs(15));
        }
        sleep(task.time.tick())
    }
}
