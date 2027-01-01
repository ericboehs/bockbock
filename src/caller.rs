use crate::folders::{Destination, Plan, Scratch};
use crate::wire::{self, Frame, Link};
use crate::{
    Result, Timing,
    keeper::Task,
    process::{self as p, clock},
    queue::*,
    store::{self, Outcome, Store},
};
use lexopt::prelude::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    env, fs,
    io::{self, Read, Seek, SeekFrom, Write},
    os::{fd::AsFd, unix::process::CommandExt},
    path::Path,
    process::Stdio,
    sync::atomic::Ordering,
    thread::sleep,
    time::{Duration, SystemTime},
};

#[derive(Default, Serialize, Deserialize)]
pub struct Options {
    on: Option<String>,
    #[serde(skip)]
    no_copy: bool,
    #[serde(skip)]
    bring: Vec<String>,
    pub plan: Option<Plan>,
    #[serde(skip)]
    budget: Option<Duration>,
    parent: Option<String>,
    env: BTreeMap<String, String>,
    project: Option<String>,
    what: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    program: Option<String>,
    cpu: Option<u64>,
    mem: Option<u64>,
    #[serde(rename = "use")]
    thing: Option<String>,
    priority: Priority,
    alone: bool,
    limit: Duration,
    args: Vec<String>,
}

impl Options {
    fn check_program(&self) -> Result<()> {
        if let Some(s) = &self.program
            && !s.is_empty()
            && !valid_program(s)
        {
            return Err("program must start with a letter or digit and use 1-40 characters from A-Z a-z 0-9 . _ + -".into());
        }
        Ok(())
    }
    fn check_label(&mut self) -> Result<()> {
        self.label = self.label.take().filter(|s| !s.is_empty());
        if let Some(s) = &self.label
            && (s.contains(char::is_control) || s.chars().count() > 128)
        {
            return Err("label must be at most 128 characters without controls".into());
        }
        Ok(())
    }
}

mod named;
mod program;
pub use program::valid_program;
pub fn parse(mut rest: Vec<String>) -> Result<Options> {
    let mut name = None;
    let args = if let Some(sep) = rest.iter().position(|s| s == "--") {
        let args = rest.split_off(sep + 1);
        rest.pop();
        args
    } else {
        vec![]
    };
    let mut o = Options {
        parent: env::var("BOCK_JOB").ok().filter(|id| store::valid(id)),
        args,
        ..Default::default()
    };
    let mut here = false;
    let mut parser = lexopt::Parser::from_args(rest);
    while let Some(arg) = parser.next()? {
        match arg {
            Value(v) if name.is_none() => name = Some(v.string()?),
            Long("here") if o.on.is_none() => here = true,
            Long("on") if !here && o.on.is_none() => o.on = Some(parser.value()?.string()?),
            Long("no-copy") => o.no_copy = true,
            Long("bring") => o.bring.push(parser.value()?.string()?),
            Long("env") => {
                let name = parser.value()?.string()?;
                if name.is_empty() || name.contains('=') || name.starts_with("BOCK_") {
                    return Err("invalid environment name".into());
                }
                o.env.insert(
                    name.clone(),
                    env::var(&name).map_err(|_| format!("{name} missing or not UTF-8"))?,
                );
            }
            Long("project") => o.project = Some(parser.value()?.string()?),
            Long("program") => {
                o.program = Some(parser.value()?.string()?);
                o.check_program()?;
            }
            Long("label") => o.label = Some(parser.value()?.string()?),
            Long("what") => o.what = Some(parser.value()?.string()?),
            Long("cpu") => o.cpu = Some(parser.value()?.parse()?),
            Long("mem") => o.mem = Some(parser.value()?.parse()?),
            Long("use") if o.thing.is_none() => o.thing = Some(parser.value()?.string()?),
            Long("alone") => o.alone = true,
            Long("now") if o.priority == Priority::Normal => o.priority = Priority::Now,
            Long("night") if o.priority == Priority::Normal => o.priority = Priority::Night,
            Long("limit") => o.limit = duration("--limit", &parser.value()?.string()?)?,
            Long("for") => o.budget = Some(duration("--for", &parser.value()?.string()?)?),
            _ => return Err(arg.unexpected().into()),
        }
    }
    if let Some(name) = name {
        named::apply(&mut o, name, here)?;
    } else if o.args.first().is_none_or(String::is_empty) {
        return Err("expected -- PROGRAM".into());
    }
    for (flag, value) in [("--project", &o.project), ("--what", &o.what)] {
        if value.as_ref().is_some_and(|v| v.chars().count() > 128) {
            return Err(format!("{flag}: at most 128 characters").into());
        }
    }
    o.program = o
        .program
        .or_else(|| program::program(&o.args))
        .filter(|s| !s.is_empty());
    if o.label.is_none() {
        o.label = env::var_os("BOCK_LABEL").map(|s| s.string()).transpose()?;
    }
    if let Some(host) = &o.on {
        wire::check_host(host)?;
        o.check_label()?;
    }
    if o.limit.is_zero() {
        o.limit = Duration::from_secs(3600);
    }
    if o.thing.as_deref().is_some_and(|n| !thing(n)) {
        return Err("invalid thing name".into());
    }
    if o.cpu == Some(0) || o.mem == Some(0) {
        return Err("--cpu and --mem must be at least 1".into());
    }
    if (o.on.is_none() && (o.no_copy || !o.bring.is_empty())) || (o.no_copy && !o.bring.is_empty())
    {
        return Err("copy options require --on; --bring needs copying".into());
    }
    Ok(o)
}

pub fn duration(option: &str, value: &str) -> Result<Duration> {
    let (n, m) = ["s", "m", "h"]
        .into_iter()
        .zip([1, 60, 3600])
        .find_map(|(u, m)| value.strip_suffix(u).map(|s| (s, m)))
        .ok_or_else(|| format!("{option} {value}: add a unit: {value}s, {value}m or {value}h"))?;
    let secs = n
        .parse::<u64>()
        .ok()
        .and_then(|v| v.checked_mul(m))
        .filter(|n| *n > 0)
        .ok_or_else(|| {
            format!(
                "{option} {value}: expected positive whole seconds, minutes or hours, such as 90m"
            )
        })?;
    Ok(Duration::from_secs(secs))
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

#[derive(Serialize, Deserialize, Default)]
pub struct Request {
    pub id: String,
    pub offset: u64,
    pub token: Option<String>,
    #[serde(skip)]
    pub followed: bool,
    #[serde(skip)]
    pub announced: bool,
    #[serde(skip)]
    pub probe: bool,
    #[serde(skip)]
    pub remember_pending: bool,
    pub run: Option<Options>,
    pub status: Option<crate::status::Query>,
    #[serde(default)]
    pub cancel: bool,
    #[serde(default)]
    pub long: bool,
    #[serde(skip)]
    pub write_error: Option<String>,
    #[serde(skip)]
    pub next_poll: Duration,
    #[serde(skip)]
    pub dest: Option<Destination>,
    #[serde(skip)]
    pub scratch: Option<Scratch>,
}

#[derive(Serialize, Deserialize, Default)]
struct Call {
    dest: Option<Destination>,
    on: Option<String>,
    offset: u64,
}

pub fn run(mut o: Options, mask: u32, probe: bool) -> Result<Outcome> {
    let start = clock();
    let cwd = env::current_dir()?;
    o.project
        .get_or_insert_with(|| project(&cwd).chars().take(128).collect());
    o.what
        .get_or_insert_with(|| name(Path::new(&o.args[0])).chars().take(128).collect());
    let id = crate::files::random()?[..8].to_owned();
    let s = Store::open()?;
    let mut req = Request {
        id,
        probe,
        ..Default::default()
    };
    let mut dest = None;
    if o.on.is_some() && !o.no_copy {
        p::signals(false);
        let temp = Scratch::new(&s)?;
        let tick = Timing::new().tick();
        let planned = Plan::new(
            &s,
            o.project.as_ref().unwrap(),
            &o.bring,
            mask,
            &temp.path,
            || {
                req.check_stdout(tick);
                if p::CANCEL.load(Ordering::Relaxed) {
                    return Err("copy interrupted".into());
                }
                Ok(())
            },
        );
        req.check_stdout(tick);
        if p::CANCEL.load(Ordering::Relaxed) {
            return Ok(Outcome::new(143, "cancelled while copying, nothing ran"));
        }
        let (plan, target) = planned?;
        o.plan = Some(plan);
        req.scratch = Some(temp);
        dest = Some(target);
    }
    let call = Call {
        dest,
        on: o.on.take(),
        offset: 0,
    };
    let budget = o.budget;
    req.run = Some(o);
    invoke(&s, call, req, mask, start, budget)
}

// The note itself is replaced on each return, possibly by another waiter.
fn pin(s: &Store, id: &str) -> Result<fs::File> {
    let f = store::file(&s.0.join(format!("calls/{id}.pin")))?;
    f.try_lock_shared()?;
    Ok(f)
}
pub fn check_number(prefix: &str) -> Result<()> {
    if prefix.is_empty() || prefix.len() > 8 || !prefix.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("invalid job number; expected 1 to 8 hex digits".into());
    }
    Ok(())
}
pub fn resume(prefix: &str, cancel: bool, budget: Option<Duration>) -> Result<Outcome> {
    let start = clock();
    check_number(prefix)?;
    let s = Store::open()?;
    let l = s.look()?;
    let matches = |id: &str| store::valid(id) && id.starts_with(prefix);
    let ids = l.q.jobs.iter().map(|e| &e.job.id);
    let mut found: Vec<_> = ids.filter(|id| matches(id)).cloned().collect();
    let load = |id: &str| -> Result<Call> {
        let path = s.0.join(format!("calls/{id}.json"));
        let Some(data) = store::read(&path)? else {
            return Ok(Call::default());
        };
        Ok(serde_json::from_slice(&data)?)
    };
    for (dir, suffix) in [("calls", ".json"), ("jobs", "")] {
        if dir == "jobs" && !found.is_empty() {
            break;
        }
        for entry in fs::read_dir(s.0.join(dir))? {
            let entry = entry?;
            let name = entry.file_name();
            let Some(id) = name.to_str().and_then(|s| s.strip_suffix(suffix)) else {
                continue;
            };
            if !matches(id) {
                continue;
            }
            let candidate = if dir == "calls" {
                load(id)?.on.is_some()
            } else {
                cancel || store::read(&entry.path().join("result.json"))?.is_some()
            };
            if candidate {
                found.push(id.to_owned())
            }
        }
    }
    let id = match found.len() {
        0 => {
            return Ok(Outcome::new(
                if cancel { 2 } else { 76 },
                &crate::status::missing(prefix),
            ));
        }
        1 => found.pop().unwrap(),
        _ => return Err(format!("ambiguous job number: {}", found.join(", ")).into()),
    };
    let call = load(&id)?;
    let _pin = pin(&s, &id)?;
    drop(l);
    if cancel && call.on.is_none() {
        return crate::status::cancel(&s, &id);
    }
    let req = Request {
        id,
        cancel,
        ..Default::default()
    };
    invoke(&s, call, req, 0, start, budget)
}

fn invoke(
    s: &Store,
    mut call: Call,
    mut req: Request,
    mask: u32,
    start: Duration,
    budget: Option<Duration>,
) -> Result<Outcome> {
    p::signals(false);
    req.offset = call.offset;
    req.dest = call.dest.clone();
    req.token = req.dest.as_ref().map(|d| d.token.clone());
    if !req.cancel && req.dest.is_some() && req.scratch.is_none() {
        req.scratch = Some(Scratch::new(s)?);
    }
    req.long = budget.is_some() || req.probe;
    let deadline = budget.and_then(|d| start.checked_add(d));
    let path = s.0.join(format!("calls/{}.json", req.id));
    let _pin;
    if req.run.is_some() {
        let _lock = s.lock()?;
        if path.try_exists()? || s.dir(&req.id).try_exists()? {
            return Err("job number collision".into());
        }
        let space = |e: Box<dyn std::error::Error>| {
            if e.downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == io::ErrorKind::StorageFull)
            {
                format!(
                    "disk full at {}; nothing ran; free some space and run again",
                    s.0.display()
                )
                .into()
            } else {
                e
            }
        };
        _pin = pin(s, &req.id).map_err(space)?;
        store::save(&path, &call).map_err(space)?;
    }
    let mut end = if let Some(host) = &call.on {
        wire::remote(host, &mut req, deadline)?
    } else {
        serve(s, &mut req, mask, &mut Link::stdio(false)?, deadline, None)?
    };
    if !req.cancel {
        call.offset = req.offset;
        let id = &req.id;
        if let Some(e) = req.write_error
            && end.reason == "command exited"
        {
            let code = end.code;
            end.reason = format!("{id}: output failed: {e}; command exited ({code})");
            end.code = 76;
        }
        if let Err(e) = s.lock().and_then(|_lock| {
            if req.remember_pending
                && let Some(host) = &call.on
            {
                crate::computers::remember(host, crate::computers::Lock::Held);
            }
            store::save(&path, &call)
        }) {
            let warning = format!("cannot save call {id}: {e}; wait may show output again");
            let _ = writeln!(io::stderr(), "bock: {}", crate::clean(&warning));
        }
        // A cancelled results transfer suggests a plain wait, without a budget.
        if end.code != 143
            && let (Some(d), Some(args)) = (budget, &mut end.wait)
        {
            *args = format!("--for {}s {id}", d.as_secs());
        }
    }
    Ok(end)
}

fn unknown() -> Outcome {
    Outcome::new(
        76,
        "not known there; look at bock status before running it again",
    )
}

pub fn serve(
    store: &Store,
    r: &mut Request,
    mask: u32,
    link: &mut Link,
    deadline: Option<Duration>,
    started: Option<u64>,
) -> Result<Outcome> {
    let mut can_refuse = r.run.is_some();
    let result = (|| -> Result<Outcome> {
        let id = &r.id;
        if !store::valid(id) {
            return Err("invalid job number".into());
        }
        let dir = store.dir(id);
        let copy = if let Some(plan) = r.run.as_ref().and_then(|o| o.plan.as_ref()) {
            plan.check()?;
            Some(crate::files::hash(&mut serde_json::to_vec(plan)?.as_slice(), io::sink())?.0)
        } else {
            None
        };
        let mut l = store.look()?;
        let mut task = None;
        let queued = l.q.jobs.iter().any(|e| e.job.id == *id);
        let exists = dir.try_exists()?;
        can_refuse &= !exists;
        let done = exists && store::read(&dir.join("result.json"))?.is_some();
        if let Some(mut o) = r.run.take() {
            if o.args.first().is_none_or(String::is_empty)
                || o.env.iter().any(|(k, v)| {
                    k.is_empty()
                        || k.starts_with("BOCK_")
                        || k.contains(['=', '\0'])
                        || v.contains('\0')
                })
            {
                return Err("invalid request".into());
            }
            let cwd = env::current_dir()?;
            cwd.to_str().ok_or("working directory is not UTF-8")?;
            let parent = l.q.running().find(|j| Some(&j.id) == o.parent.as_ref());
            if let Some(parent) = parent {
                if let Some(n) = &o.thing
                    && !parent.uses.contains_key(n)
                {
                    return Err(format!("outer job does not use {n}").into());
                }
                let mut command = parent.command(&o.args);
                if link.far() {
                    return Err("would wait for itself; use bock run without --on".into());
                }
                drop(l);
                store::mask(mask);
                let saved = io::stderr().as_fd().try_clone_to_owned()?;
                let stderr = io::stdout().as_fd().try_clone_to_owned()?;
                let err = command.stdin(Stdio::null()).stderr(stderr).exec();
                // SAFETY: restore the saved diagnostic descriptor after failed exec.
                unsafe {
                    libc::dup2(std::os::fd::AsRawFd::as_raw_fd(&saved), 2);
                }
                return Ok(Outcome::failed(&o.args[0], err));
            }

            o.check_program()?;
            o.program = o.program.filter(|s| !s.is_empty());
            o.check_label()?;
            let mut request = serde_json::json!({"project":o.project,"what":o.what,"cpu":o.cpu,"mem":o.mem,"alone":o.alone,"priority":o.priority,
            "command":o.args,"folder":cwd,"limit":o.limit,"env":o.env.keys().collect::<Vec<_>>()});
            if let Some(n) = &o.thing {
                request["use"] = n.clone().into();
            }
            for (key, value) in [
                ("label", &o.label),
                ("program", &o.program),
                ("token", &r.token),
            ] {
                if let Some(s) = value {
                    request[key] = s.clone().into();
                }
            }
            if let Some(key) = copy {
                request["copy"] = key.into()
            }
            let path = dir.join("request.json");
            let old = if exists { store::read(&path)? } else { None };
            if let Some(bytes) = &old {
                if serde_json::from_slice::<serde_json::Value>(bytes)? != request {
                    return Err("different request for same number".into());
                }
            } else if queued || done {
                return Err("missing request".into());
            }
            if !queued && !done {
                if started.is_some_and(|t| wire::expired(t, store::now())) {
                    return Ok(Outcome::new(76, "connection too old to start a job"));
                }
                let week = store.room()?;
                let room = week.at_time(store::now())?;
                if let Some(n) = &o.thing
                    && !week.things.contains_key(n)
                {
                    return Err(week.missing(n).into());
                }
                let needs = Room {
                    cpu: o.cpu.unwrap_or((room.cpu / 2).max(1)),
                    mem_gb: o.mem.unwrap_or((room.mem_gb / 2).max(1)),
                };
                if !week.fits(needs) || needs.cpu == 0 || needs.mem_gb == 0 {
                    return Err(week.exceeds(needs, &store.0).into());
                }
                let job = Job {
                    uses: o.thing.into_iter().map(|n| (n, None)).collect(),
                    id: id.clone(),
                    project: o.project.ok_or("missing project")?,
                    what: o.what.ok_or("missing what")?,
                    needs,
                    priority: o.priority,
                    alone: o.alone,
                    since: 0, // Set by the keeper at admission.
                    label: o.label,
                    program: o.program,
                    warm: o.plan.as_ref().map(|p| p.name.clone()),
                };
                if !exists {
                    fs::create_dir(&dir)?;
                    can_refuse = false;
                }
                if old.is_none() {
                    store::save(&path, &request)?;
                }
                if let Some(plan) = &o.plan {
                    let plan_path = dir.join("plan.json");
                    if !plan_path.try_exists()? {
                        store::save(&plan_path, plan)?
                    }
                    let cache = plan.folder(store)?.join("blobs");
                    let pin = store::file(&dir.join("copying"))?;
                    pin.try_lock_shared()?;
                    drop(l);
                    link.upload(plan, &cache)?;
                    l = store.look()?;
                    // A retried upload can reuse every file, leaving an old directory time.
                    fs::File::open(&dir)?.set_modified(SystemTime::now())?;
                    if started.is_some_and(|t| wire::expired(t, store::now())) {
                        return Err("connection too old".into());
                    }
                }
                store::file(&dir.join("output"))?;
                let alive = store::file(&dir.join("alive"))?;
                if alive.try_lock().is_ok() {
                    task = Some(Task {
                        store,
                        job,
                        plan: o.plan,
                        args: store.config()?.front.into_iter().chain(o.args).collect(),
                        env: o.env,
                        limit: o.limit,
                        time: Timing::new(),
                        mask,
                        room: week,
                    });
                }
            }
        } else if !exists {
            return Ok(unknown());
        } else if link.far() {
            let data = store::read(&dir.join("request.json"))?.ok_or("missing request")?;
            if serde_json::from_slice::<serde_json::Value>(&data)?["token"].as_str()
                != r.token.as_deref()
            {
                return Err("different request for same number".into());
            }
        }
        let lease = store::file(&dir.join("lease"))?;
        if r.long && lease.metadata()?.len() == 0 {
            lease.set_len(1)?;
        }
        drop(l);
        let pid = if let Some(task) = task {
            let child = p::fork()?;
            if child == 0 {
                std::process::exit(if p::detach().is_ok() && task.keep().is_ok() {
                    0
                } else {
                    76
                });
            }
            Some(child)
        } else {
            None
        };
        follow(store, r, pid, link, deadline)
    })();
    Ok(result.unwrap_or_else(|e| {
        let refused =
            can_refuse && store::valid(&r.id) && matches!(store.dir(&r.id).try_exists(), Ok(false));
        Outcome::new(if refused { 2 } else { 76 }, &e.to_string())
    }))
}

impl Request {
    fn failed_output(&mut self, error: String) {
        self.write_error = Some(error);
        p::CANCEL.store(true, Ordering::Relaxed);
    }
    pub fn check_stdout(&mut self, tick: Duration) {
        if self.write_error.is_none() && clock() >= self.next_poll {
            self.next_poll = clock() + tick;
            if p::hung_up() {
                self.failed_output(io::Error::from_raw_os_error(libc::EPIPE).to_string());
            }
        }
    }
    pub fn announce(&mut self, link: &mut Link) -> Result<()> {
        if !self.announced {
            self.announced = true;
            if link.far() {
                link.send(Frame::Started)?;
            } else if p::writable(2, Duration::ZERO) {
                let line = format!("bock: started {}\n", self.id);
                let _ = io::stderr().write_all(line.as_bytes());
            }
        }
        Ok(())
    }
}

fn follow(
    store: &Store,
    r: &mut Request,
    mut pid: Option<i32>,
    link: &mut Link,
    deadline: Option<Duration>,
) -> Result<Outcome> {
    let dir = store.dir(&r.id);
    let lease = store::file(&dir.join("lease"))?;
    let mut output = store::file(&dir.join("output"))?;
    output.seek(SeekFrom::Start(r.offset))?;
    let time = Timing::new();
    let mut next = clock();
    let mut look = next;
    let marker = dir.join("started");
    let mut admitted = false;
    let mut dead = None;
    let mut cancelled = false;
    let mut result = None;
    let mark_cancel = || -> Result<()> {
        let _lock = store.lock();
        if !dir.join("result.json").exists() {
            store::file(&dir.join("cancel"))?;
        }
        Ok(())
    };
    let mut buf = [0; 16384];
    loop {
        if link.far() {
            loop {
                match link.receive() {
                    Ok(Some(Frame::Heartbeat(true))) => lease.set_modified(SystemTime::now())?,
                    Ok(Some(Frame::Cancel(true))) if result.is_none() => mark_cancel()?,
                    Ok(None) => break,
                    Ok(Some(Frame::Cancel(true))) => (),
                    // A dead peer may still hold the output pipe open. Don't flush into it.
                    _ => std::process::exit(0),
                }
            }
        } else {
            r.check_stdout(time.tick());
        }
        if !link.far() && p::CANCEL.load(Ordering::Relaxed) && !cancelled {
            if result.is_none() {
                mark_cancel()?;
            }
            cancelled = true;
            link.clear();
        }
        if let Some(child) = pid
            && p::wait(child, false, false)?.is_some()
        {
            pid = None;
            look = clock();
        }
        if result.is_none() {
            let l = if pid.is_none() && clock() >= look {
                look = clock() + time.look;
                Some(store.look()?)
            } else {
                None
            };
            if let Some(data) = store::read(&dir.join("result.json"))? {
                admitted = true;
                result = Some(serde_json::from_slice(&data)?);
            } else if let Some(l) = l {
                match store::file(&dir.join("alive"))?.try_lock() {
                    Ok(()) => {
                        let since = *dead.get_or_insert_with(clock);
                        let queued = l.q.jobs.iter().any(|e| e.job.id == r.id);
                        if !queued || clock() - since > time.patience + Duration::from_secs(5) {
                            result = Some(Outcome::lost("keeper"));
                        }
                    }
                    Err(fs::TryLockError::WouldBlock) => dead = None,
                    Err(e) => return Err(e.into()),
                }
            }
        }
        if !cancelled
            && deadline.is_some_and(|t| clock() >= t)
            && (result.is_none() || !link.empty())
        {
            if !r.announced && marker.exists() {
                r.announce(link)?;
            }
            lease.set_modified(SystemTime::now())?;
            return Ok(Outcome::retry(75, "not finished", &r.id));
        }
        if clock() >= next {
            next = clock() + time.beat();
            if !link.far() {
                lease.set_modified(SystemTime::now())?
            } else if link.empty() {
                // The first beat tells the caller it can discard the request.
                if !admitted && result.is_none() {
                    admitted = store.lock()?.q.jobs.iter().any(|e| e.job.id == r.id);
                }
                if admitted {
                    link.send(Frame::Heartbeat(true))?
                } else {
                    next = clock() + time.tick();
                    if env::var_os("BOCK_TEST_FOLLOW_GATE").is_some() && result.is_none() {
                        store::file(&dir.join("unconfirmed"))?;
                        crate::folders::gate("BOCK_TEST_FOLLOW_GATE")?;
                    }
                }
            }
        }
        if link.empty() {
            if link.far() && !admitted && result.is_none() {
                sleep(time.tick());
                continue;
            }
            let n = if cancelled { 0 } else { output.read(&mut buf)? };
            // The guard creates the marker before the command can write.
            // Check after reading, even at EOF with a result already in hand.
            if !r.announced && marker.exists() {
                r.announce(link)?;
            }
            if n != 0 {
                if link.far() {
                    link.send(Frame::Output(n))?
                }
                link.append(&buf[..n]);
            } else if let Some(end) = result {
                r.followed = true;
                return Ok(end);
            } else if link.empty() {
                sleep(time.tick());
                continue;
            }
        }
        link.deliver(r, time.tick())?;
    }
}
#[test]
fn cancel_before_failed_look() {
    use std::os::unix::fs::DirBuilderExt;
    let store = Store(
        env::temp_dir().join(crate::files::random().unwrap()),
        String::new(),
    );
    let mut r = Request {
        id: "abcd1234".into(),
        ..Request::default()
    };
    let dir = store.dir(&r.id);
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .unwrap();
    fs::write(store.0.join("queue.json"), "bad queue").unwrap();
    let mut link = Link::stdio(false).unwrap();
    p::CANCEL.store(true, Ordering::Relaxed);
    let outcome = follow(&store, &mut r, None, &mut link, None);
    p::CANCEL.store(false, Ordering::Relaxed);
    assert!(outcome.is_err());
    fs::remove_file(dir.join("cancel")).unwrap();
    let (input, mut peer) = io::pipe().unwrap();
    let mut remote = Link::new(
        Some(input.as_fd().try_clone_to_owned().unwrap().into()),
        fs::File::create(store.0.join("reply")).unwrap(),
    );
    peer.write_all(b"{\"heartbeat\":true}\n{\"cancel\":true}\n")
        .unwrap();
    assert!(follow(&store, &mut r, None, &mut remote, None).is_err());
    let marked = dir.join("cancel").is_file();
    fs::remove_dir_all(store.0).unwrap();
    assert!(marked);
}
impl Link {
    pub fn deliver(&mut self, r: &mut Request, tick: Duration) -> Result<()> {
        match self.flush(tick) {
            Ok(n) => r.offset += n as u64,
            Err(e) if self.far() => return Err(e),
            Err(e) => r.failed_output(e.to_string()),
        }
        Ok(())
    }
}
