use crate::{
    Result, Timing,
    process::{self as p, clock},
    queue::*,
    store::{self, Outcome, Store},
};
use std::{
    fs::File,
    io::{ErrorKind, Read, Write},
    net::Shutdown,
    os::unix::{net::UnixStream, process::CommandExt},
    process::Stdio,
    sync::atomic::Ordering,
    thread::sleep,
    time::{Duration, SystemTime},
};

pub struct Task<'a> {
    pub store: &'a Store,
    pub job: Job,
    pub plan: Option<crate::folders::Plan>,
    pub args: Vec<String>,
    pub env: std::collections::BTreeMap<String, String>,
    pub limit: Duration,
    pub time: Timing,
    pub mask: u32,
    pub room: crate::hours::Week,
}

struct Lease {
    last: Option<SystemTime>,
    seen: Duration,
}
impl Task<'_> {
    fn stop_reason(&self, lease: &mut Lease) -> Result<Option<&'static str>> {
        let dir = self.store.dir(&self.job.id);
        let meta = dir.join("lease").symlink_metadata()?;
        let current = Some(meta.modified()?);
        if lease.last != current {
            lease.seen = clock();
            lease.last = current;
        }
        let ttl = if meta.len() == 0 {
            self.time.lease
        } else {
            self.time.extended
        };
        if p::CANCEL.load(Ordering::Relaxed) || dir.join("cancel").try_exists()? {
            return Ok(Some("cancelled"));
        }
        Ok((clock() - lease.seen >= ttl).then_some("caller gone"))
    }

    pub fn keep(mut self) -> Result<()> {
        self.run()?;
        if self.plan.is_some() {
            let _ = crate::folders::clean(self.store);
        } else {
            let _ = crate::folders::empty_trash(self.store);
        }
        Ok(())
    }
    fn run(&mut self) -> Result<()> {
        let dir = self.store.dir(&self.job.id);
        if std::env::var_os("BOCK_TEST_ADMIT_GATE").is_some() {
            store::file(&dir.join("admitting"))?;
            crate::folders::gate("BOCK_TEST_ADMIT_GATE")?;
        }
        // Both supervisor processes inherit this open description. Never explicitly unlock it.
        let mut l = self.store.look()?;
        let alive = store::file(&dir.join("alive"))?;
        alive.try_lock()?;
        let mut lease = Lease {
            last: None,
            seen: clock(),
        };
        {
            let q = &mut l.q;
            if self.index(q).is_ok() || store::read(&dir.join("result.json"))?.is_some() {
                return Err("job already claimed".into());
            }
            self.job.since = store::now();
            q.counter += 1;
            q.enqueue(Entry {
                job: self.job.clone(),
                arrival: q.counter,
                queued: self.job.since,
                running: false,
                boot: self.store.1.clone(),
                keeper: std::process::id() as i32,
                guard: None,
                command: None,
            });
            l.save()?;
            drop(l);
        }

        let mut last = clock();
        let mut cancelled = None;
        let mut sample = None;
        let mut probe = crate::outside::Probe::default();
        loop {
            let previous = sample.take();
            let look = self.store.look();
            cancelled =
                cancelled.or_else(|| self.stop_reason(&mut lease).unwrap_or(Some("cancelled")));
            match look {
                Ok(mut l) => {
                    last = clock();
                    let i = self.index(&l.q)?;
                    if let Some(reason) = cancelled {
                        return l.finish(i, Outcome::new(143, reason));
                    }
                    if let Ok(w) = self.store.room() {
                        self.room = w;
                    }
                    let things = &self.room.things;
                    let (now, room, pause) = self.store.snapshot(&self.room, store::wall())?;
                    if let Some(n) = self.job.uses.keys().next()
                        && !things.contains_key(n)
                    {
                        return l.finish(i, Outcome::new(2, &self.room.missing(n)));
                    }
                    if !self.room.fits(self.job.needs) {
                        let why = self.room.exceeds(self.job.needs, &self.store.0);
                        let msg = format!("room.toml changed while it waited: {why}");
                        return l.finish(i, Outcome::new(2, &msg));
                    }
                    if pause == Ok(None)
                        && l.q.waiting(room, things)[0].id == self.job.id
                        && l.q.blocked(&self.job, room, things).is_none()
                    {
                        if !self.room.outside.is_empty() {
                            let rules = &self.room.outside;
                            let Some((old, capacity, look, used)) = previous else {
                                let groups = crate::outside::groups(&l.q);
                                let look = crate::outside::Look::new(&l.q, clock());
                                drop(l);
                                let used = probe.read(rules, room, &groups).used;
                                sample = Some((rules.clone(), room, look, used));
                                continue;
                            };
                            if old != *rules
                                || capacity != room
                                || !look.current(&l.q, clock())
                                || l.q.blocked_with(&self.job, room, things, used).is_some()
                            {
                                drop(l);
                                sleep(self.time.look);
                                continue;
                            }
                        }
                        l.q.start(i, now.as_secs());
                        self.job = l.q.jobs[i].job.clone();
                        l.save()?;
                        break;
                    }
                }
                Err(e) if clock() - last >= Duration::from_secs(60) => return Err(e),
                Err(_) => {}
            }
            sleep(self.time.look);
        }
        let result = self.execute(&mut lease)?;
        let mut l = self.store.lock()?;
        l.finish(self.index(&l.q)?, result)
    }

    fn execute(&self, lease: &mut Lease) -> Result<Outcome> {
        if let Some(plan) = &self.plan {
            if let Err(e) = plan.prepare(self.store) {
                return Ok(Outcome::new(
                    2,
                    &format!("cannot prepare work folder: {e}; nothing ran"),
                ));
            }
            if let Some(reason) = self.stop_reason(lease).unwrap_or(Some("cancelled")) {
                return Ok(Outcome::new(143, reason));
            }
        }
        let (mut end, released) = self.supervise(lease)?;
        if released
            && let Some(plan) = &self.plan
            && let Err(e) = plan.collect(self.store, &self.store.dir(&self.job.id))
        {
            end.delivery = Some(format!("cannot collect results: {e}"));
        }
        Ok(end)
    }
    fn index(&self, q: &Queue) -> Result<usize> {
        Ok(q.jobs
            .iter()
            .position(|e| e.job.id == self.job.id)
            .ok_or("missing job")?)
    }

    fn supervise(&self, lease: &mut Lease) -> Result<(Outcome, bool)> {
        let seconds = self.limit.as_secs();
        let (n, u) = if seconds.is_multiple_of(3600) {
            (seconds / 3600, "h")
        } else if seconds.is_multiple_of(60) {
            (seconds / 60, "m")
        } else {
            (seconds, "s")
        };
        let limit = format!("stopped after --limit {n}{u} of running");
        let start = clock();
        let (mut control, other) = UnixStream::pair()?;
        let group = p::fork()?;
        if group == 0 {
            drop(control);
            let ok = self.guard(other).is_ok();
            std::process::exit(if ok { 0 } else { 76 });
        }
        drop(other);
        let mut result = None;
        let mut released = false;
        let peak = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
        let mut exited = false;
        let mut cpu = vec![];
        control.set_read_timeout(Some(self.time.look.min(Duration::from_millis(100))))?;
        loop {
            let mut byte = [0];
            match control.read(&mut byte) {
                Ok(0) => break,
                Ok(_) if !exited && !released && byte[0] == 0 => {
                    result = Some(Outcome::new(143, "cancelled"));
                    break;
                }
                Ok(_) if exited => cpu.push(byte[0]),
                Ok(_) if !released => {
                    released = true;
                    // Last fork is behind us. Never join a sampler on the supervision path.
                    let peak = peak.clone();
                    let _ = std::thread::Builder::new().spawn(move || {
                        loop {
                            sleep(Duration::from_secs(2));
                            if std::sync::Arc::strong_count(&peak) == 1 {
                                break;
                            }
                            if let Some(n) = p::sample(group) {
                                peak.fetch_max(n, Ordering::Relaxed);
                            }
                        }
                    });
                }
                Ok(_) => {
                    let mut errno = [0; 4];
                    if control.read_exact(&mut errno).is_err() {
                        break;
                    }
                    let n = i32::from_ne_bytes(errno);
                    released = n == 0;
                    exited = true;
                    result.get_or_insert_with(|| {
                        if n == 0 {
                            Outcome::command(byte[0])
                        } else {
                            Outcome::failed(&self.args[0], std::io::Error::from_raw_os_error(n))
                        }
                    });
                }
                Err(e) if retry(e.kind()) => {}
                Err(_) => break,
            }
            if result.is_none()
                && let Some(reason) = (clock() - start >= self.limit)
                    .then_some(limit.as_str())
                    .or_else(|| self.stop_reason(lease).unwrap_or(Some("cancelled")))
            {
                result = Some(Outcome::new(143, reason));
                let _ = control.shutdown(Shutdown::Write);
            }
        }
        // The unreaped guard pins the group number even if it died in mid-cleanup.
        p::send(group, libc::SIGKILL);
        while p::members(group).unwrap_or(true) {
            sleep(self.time.tick())
        }
        let bytes = peak.load(Ordering::Relaxed);
        p::wait(group, true, false)?;
        let mut end = result.unwrap_or_else(|| Outcome::lost("guard"));
        if released {
            if let Ok(cpu) = cpu.try_into() {
                end.used_cpu = Some(f64::from_ne_bytes(cpu)).filter(|n| n.is_finite());
            }
            end.used_mem_gb = (bytes > 0).then_some(bytes as f64 / 1073741824.);
        }
        Ok((end, released))
    }

    fn stop(&self, group: i32) -> Result<()> {
        p::send(group, libc::SIGTERM);
        let start = clock();
        while p::members(group).unwrap_or(true) {
            if clock() - start >= self.time.patience {
                p::send(group, libc::SIGKILL);
                break;
            }
            sleep(self.time.tick());
        }
        Ok(())
    }

    fn guard(&self, mut control: UnixStream) -> Result<()> {
        p::lead()?;
        control.set_read_timeout(Some(self.time.tick()))?;
        let group = std::process::id() as i32;
        let out = store::file(&self.store.dir(&self.job.id).join("output"))?;
        let (mut go, mut gate) = UnixStream::pair()?;
        let child = p::fork()?;
        if child == 0 {
            drop(go);
            drop(control);
            p::signals(true);
            if gate.read_exact(&mut [0]).is_ok() {
                let err = self.exec(out);
                let _ = gate.write_all(&err.raw_os_error().unwrap_or(libc::EIO).to_ne_bytes());
            }
            std::process::exit(76)
        }
        drop(gate);
        // Gate exec on durable identities, even if both supervisors die at once.
        let started = {
            let mut l = self.store.lock()?;
            let i = self.index(&l.q)?;
            l.q.jobs[i].guard = Some(p::identify(group, group)?);
            l.q.jobs[i].command = Some(p::identify(child, group)?);
            l.save()?;
            let dir = self.store.dir(&self.job.id);
            let Some(start) = release_unless_cancelled(&dir, &mut control, &mut go)? else {
                return Ok(());
            };
            start
        };
        loop {
            if let Some((code, time)) = p::wait(child, false, true)? {
                let elapsed = (clock() - started).as_secs_f64();
                let mut message = [0; 13];
                message[0] = code;
                let _ = go.read_exact(&mut message[1..5]);
                // Keep the original five bytes usable on their own even if
                // measurement failed or the guard dies mid-write.
                let size = if let Some(time) = time {
                    message[5..].copy_from_slice(&(time / elapsed).to_ne_bytes());
                    13
                } else {
                    5
                };
                let _ = control.write_all(&message[..size]);
                break;
            }
            match control.read(&mut [0]) {
                Err(e) if retry(e.kind()) => {}
                _ => break,
            }
        }
        self.stop(group)
    }

    fn exec(&self, out: File) -> std::io::Error {
        store::mask(self.mask);
        self.job
            .command(&self.args)
            .envs(&self.env)
            .env("BOCK_JOB", &self.job.id)
            .env("BOCK_CPU", self.job.needs.cpu.to_string())
            .env("BOCK_MEM_GB", self.job.needs.mem_gb.to_string())
            .stdin(Stdio::null())
            .stdout(out.try_clone().unwrap())
            .stderr(out)
            .exec()
    }
}

fn retry(k: ErrorKind) -> bool {
    matches!(
        k,
        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
    )
}
fn release_unless_cancelled(
    dir: &std::path::Path,
    control: &mut UnixStream,
    gate: &mut UnixStream,
) -> Result<Option<Duration>> {
    if dir.join("cancel").try_exists()? {
        control.write_all(&[0])?;
        return Ok(None);
    }
    release(control, gate, &dir.join("started"))
}
#[test]
fn cancel_before_release_keeps_gate_closed() {
    let marker = std::env::temp_dir().join(crate::files::random().unwrap());
    std::fs::create_dir(&marker).unwrap();
    File::create_new(marker.join("cancel")).unwrap();
    let (mut keeper, mut control) = UnixStream::pair().unwrap();
    let (mut go, mut gate) = UnixStream::pair().unwrap();
    let released = release_unless_cancelled(&marker, &mut control, &mut go).unwrap();
    assert!(!marker.join("started").exists());
    std::fs::remove_dir_all(marker).unwrap();
    drop((go, control));
    assert!(released.is_none());
    assert_eq!(gate.read(&mut [0]).unwrap(), 0);
    let mut b = [1];
    keeper.read_exact(&mut b).unwrap();
    assert_eq!(b, [0]);
}
fn release(
    control: &mut UnixStream,
    gate: &mut UnixStream,
    marker: &std::path::Path,
) -> Result<Option<Duration>> {
    control.set_nonblocking(true)?;
    if !matches!(control.read(&mut [0]),Err(e) if e.kind()==ErrorKind::WouldBlock) {
        return Ok(None);
    }
    control.set_nonblocking(false)?;
    let _ = File::create_new(marker);
    let start = clock();
    gate.write_all(&[1])?;
    control.write_all(&[1])?;
    Ok(Some(start))
}

#[test]
fn reports_release() {
    let (mut keeper, mut control) = UnixStream::pair().unwrap();
    let (mut go, mut gate) = UnixStream::pair().unwrap();
    let marker = std::env::temp_dir().join(crate::files::random().unwrap());
    assert!(release(&mut control, &mut go, &marker).unwrap().is_some());
    std::fs::remove_file(marker).unwrap();
    for stream in [&mut keeper, &mut gate] {
        let mut b = [0];
        stream.read_exact(&mut b).unwrap();
        assert_eq!(b, [1]);
    }
}
#[test]
fn closed_control_blocks_exec() {
    for cancel in [true, false] {
        let (keeper, mut control) = UnixStream::pair().unwrap();
        let (mut go, mut gate) = UnixStream::pair().unwrap();
        if cancel {
            keeper.shutdown(Shutdown::Write).unwrap()
        } else {
            drop(keeper)
        }
        assert!(
            release(&mut control, &mut go, &std::env::temp_dir())
                .unwrap()
                .is_none()
        );
        drop(go);
        assert_eq!(gate.read(&mut [0]).unwrap(), 0);
    }
}
