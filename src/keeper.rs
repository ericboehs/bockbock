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
    process::{Command, Stdio},
    sync::atomic::Ordering,
    thread::sleep,
    time::Duration,
};

pub struct Task<'a> {
    pub store: &'a Store,
    pub job: Job,
    pub args: Vec<String>,
    pub limit: Duration,
    pub time: Timing,
    pub mask: u32,
}

struct Lease {
    last: Vec<u8>,
    seen: Duration,
}
impl Task<'_> {
    fn cancelled(&self, lease: &mut Lease) -> Result<bool> {
        let dir = self.store.dir(&self.job.id);
        let current = store::read(&dir.join("lease"))?.ok_or("lease missing")?;
        if lease.last != current {
            lease.seen = clock();
            lease.last = current;
        }
        Ok(p::CANCEL.load(Ordering::Relaxed)
            || dir.join("cancel").try_exists()?
            || clock() - lease.seen >= self.time.lease)
    }

    pub fn keep(&self) -> Result<()> {
        p::detach()?;
        let dir = self.store.dir(&self.job.id);
        // Both supervisor processes inherit this open description. Never explicitly unlock it.
        let alive = store::file(&dir.join("alive"))?;
        alive.try_lock()?;
        let mut lease = Lease {
            last: vec![],
            seen: clock(),
        };
        {
            let mut l = self.store.look()?;
            let q = &mut l.q;
            q.counter += 1;
            q.jobs.push(Entry {
                job: self.job.clone(),
                arrival: q.counter,
                queued: self.job.since,
                running: false,
                keeper: std::process::id() as i32,
                guard: None,
                command: None,
            });
            l.save()?;
        }
        loop {
            {
                let mut l = self.store.look()?;
                let i = self.index(&l.q)?;
                if self.cancelled(&mut lease)? {
                    return l.finish(i, Outcome::new(143, "cancelled"));
                }
                let room = self.store.room()?;
                if !self.job.needs.fits(room) {
                    return l.finish(i, Outcome::new(2, "job exceeds room"));
                }
                if l.q.waiting()[0].id == self.job.id && l.q.blocked(&self.job, room).is_none() {
                    l.q.start(i, store::now());
                    l.save()?;
                    break;
                }
            }
            sleep(self.time.look);
        }
        let result = self.supervise(&mut lease)?;
        let mut l = self.store.lock()?;
        l.finish(self.index(&l.q)?, result)
    }

    fn index(&self, q: &Queue) -> Result<usize> {
        Ok(q.jobs
            .iter()
            .position(|e| e.job.id == self.job.id)
            .ok_or("missing job")?)
    }

    fn supervise(&self, lease: &mut Lease) -> Result<Outcome> {
        let start = clock();
        let (mut control, other) = UnixStream::pair()?;
        let group = p::fork()?;
        if group == 0 {
            drop(control);
            let ok = self.guard(other).is_ok();
            std::process::exit(if ok { 0 } else { 76 });
        }
        drop(other);
        let mut result = Outcome::new(76, "guard lost");
        let mut stopped = false;
        control.set_read_timeout(Some(self.time.look.min(Duration::from_millis(100))))?;
        loop {
            let mut byte = [0];
            match control.read(&mut byte) {
                Ok(0) => break,
                Ok(_) => {
                    if !stopped {
                        result = Outcome::command(byte[0]);
                    }
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                    ) =>
                {
                    ()
                }
                Err(_) => break,
            }
            if !stopped && result.reason != "command exited" {
                let over = clock() - start >= self.limit;
                if over || self.cancelled(lease).unwrap_or(true) {
                    result = Outcome::new(143, if over { "time limit" } else { "cancelled" });
                    stopped = true;
                    let _ = control.shutdown(Shutdown::Write);
                }
            }
        }
        // The unreaped guard pins the group number even if it died in mid-cleanup.
        if p::members(group, false)? {
            self.stop(group)?;
        }
        while p::members(group, false)? {
            sleep(self.time.tick())
        }
        p::wait(group, true)?;
        Ok(result)
    }

    fn stop(&self, group: i32) -> Result<()> {
        p::send(group, libc::SIGTERM);
        let start = clock();
        while p::members(group, false)? {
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
                self.exec(out)
            }
            std::process::exit(76)
        }
        drop(gate);
        // Gate exec on durable identities, even if both supervisors die at once.
        {
            let mut l = self.store.lock()?;
            let i = self.index(&l.q)?;
            l.q.jobs[i].guard = Some(p::identify(group, group)?);
            l.q.jobs[i].command = Some(p::identify(child, group)?);
            l.save()?;
        }
        go.write_all(&[1])?;
        loop {
            if let Some(code) = p::wait(child, false)? {
                let _ = control.write_all(&[code]);
                break;
            }
            match control.read(&mut [0]) {
                Err(e)
                    if matches!(
                        e.kind(),
                        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                    ) =>
                {
                    ()
                }
                _ => break,
            }
        }
        self.stop(group)
    }

    fn exec(&self, out: File) -> ! {
        store::mask(self.mask);
        let err = Command::new(&self.args[0])
            .args(&self.args[1..])
            .env("BOCK_JOB", &self.job.id)
            .env("BOCK_CPU", self.job.needs.cpu.to_string())
            .env("BOCK_MEM_GB", self.job.needs.mem_gb.to_string())
            .stdin(Stdio::null())
            .stdout(out.try_clone().unwrap())
            .stderr(out)
            .exec();
        eprintln!("bock: {err}");
        std::process::exit(127)
    }
}
