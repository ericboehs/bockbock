use crate::{
    Result, Timing,
    caller::{self, Request},
    process::{self as p, clock},
    status,
    store::{Outcome, Store},
};
use serde::{Deserialize, Serialize};
use std::{
    env,
    fs::File,
    io::{self, ErrorKind, Read, Write},
    os::{
        fd::{AsFd, AsRawFd, OwnedFd},
        unix::process::CommandExt,
    },
    process::{Command, Stdio},
    sync::atomic::Ordering,
    thread::sleep,
    time::Duration,
};

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Frame {
    Bock(u32),
    Heartbeat(bool),
    Cancel(bool),
    Output(usize),
    Status(Vec<String>),
    End(Outcome),
}
const MAX: usize = 4 * 1024 * 1024;
pub struct Link {
    input: Option<File>,
    output: File,
    incoming: Vec<u8>,
    pending: Vec<u8>,
    sent: usize,
}
impl Link {
    pub fn stdio(far: bool) -> Result<Self> {
        let input = if far {
            Some(io::stdin().as_fd().try_clone_to_owned()?.into())
        } else {
            None
        };
        let output = io::stdout().as_fd().try_clone_to_owned()?;
        Ok(Self::new(input, output.into()))
    }
    fn new(input: Option<File>, output: File) -> Self {
        Self {
            input,
            output,
            incoming: vec![],
            pending: vec![],
            sent: 0,
        }
    }
    pub fn far(&self) -> bool {
        self.input.is_some()
    }
    pub fn empty(&self) -> bool {
        self.pending.is_empty()
    }
    pub fn clear(&mut self) {
        self.pending.clear();
        self.sent = 0;
    }
    pub fn append(&mut self, data: &[u8]) {
        self.pending.extend_from_slice(data)
    }
    pub fn send(&mut self, value: impl Serialize) -> Result<()> {
        let data = serde_json::to_vec(&value)?;
        if data.len() > MAX {
            return Err("frame too large".into());
        }
        self.append(&data);
        self.pending.push(b'\n');
        Ok(())
    }
    pub fn flush(&mut self, timeout: Duration) -> Result<usize> {
        if self.empty() || !p::writable(self.output.as_raw_fd(), timeout) {
            return Ok(0);
        }
        let end = self.pending.len().min(self.sent + libc::PIPE_BUF);
        match self.output.write(&self.pending[self.sent..end]) {
            Ok(0) => Err("closed output".into()),
            Ok(n) => {
                self.sent += n;
                if self.sent == self.pending.len() {
                    self.clear()
                }
                Ok(n)
            }
            Err(e) if matches!(e.kind(), ErrorKind::Interrupted | ErrorKind::WouldBlock) => Ok(0),
            Err(e) => Err(e.into()),
        }
    }
    fn read(&mut self, timeout: Duration) -> Result<bool> {
        let src = self.input.as_mut().unwrap();
        if !p::ready(src.as_raw_fd(), libc::POLLIN, timeout) {
            return Ok(false);
        }
        let mut buf = [0; 16384];
        match src.read(&mut buf) {
            Ok(0) => Err("connection closed".into()),
            Ok(n) => {
                self.incoming.extend_from_slice(&buf[..n]);
                Ok(true)
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => Ok(false),
            Err(e) => Err(e.into()),
        }
    }
    fn line(&mut self, max: usize) -> Result<Option<Vec<u8>>> {
        if let Some(n) = self.incoming.iter().position(|b| *b == b'\n')
            && n <= max
        {
            return Ok(Some(self.incoming.drain(..=n).collect()));
        }
        if self.incoming.len() > max {
            return Err("frame too large".into());
        }
        Ok(None)
    }
    pub fn receive(&mut self) -> Result<Option<Frame>> {
        if !self.incoming.contains(&b'\n') {
            self.read(Duration::ZERO)?;
        }
        self.line(128)?
            .map(|line| serde_json::from_slice(&line).map_err(|_| "invalid frame".into()))
            .transpose()
    }
}

pub fn far(mask: u32) -> Result<()> {
    let mut link = Link::stdio(true)?;
    link.send(Frame::Bock(1))?;
    let tick = Timing::new().tick();
    while !link.empty() {
        link.flush(tick)?;
    }
    let mut req: Request = loop {
        link.read(tick)?;
        if let Some(line) = link.line(MAX)? {
            break serde_json::from_slice(&line).map_err(|_| "invalid request")?;
        }
    };
    let error = if req.status.is_some() || req.cancel {
        2
    } else {
        76
    };
    let end = (|| -> Result<Outcome> {
        let store = Store::open()?;
        if let Some(json) = req.status {
            let mut data = vec![];
            status::show(&store, json, &mut data)?;
            link.send(Frame::Status(
                String::from_utf8(data)?
                    .lines()
                    .map(str::to_owned)
                    .collect(),
            ))?;
            return Ok(Outcome::new(0, "status"));
        }
        if req.cancel {
            if !crate::store::valid(&req.id) {
                return Err("invalid number".into());
            }
            return status::cancel(&store, &req.id);
        }
        if req.run.is_some() {
            env::set_current_dir(env::var_os("HOME").ok_or("missing HOME")?)?;
        }
        caller::serve(&store, &mut req, mask, &mut link, None)
    })()
    .unwrap_or_else(|e| Outcome::new(error, &e.to_string()));
    link.send(Frame::End(end))?;
    while !link.empty() {
        link.flush(tick)?;
    }
    Ok(())
}

fn expired(first: u64, now: u64) -> bool {
    now.saturating_sub(first) > 12 * 3600
}
#[test]
fn retry_age() {
    assert!(!expired(20, 20 + 43200));
    assert!(expired(20, 20 + 43201));
}

struct Session<'a> {
    req: &'a mut Request,
    time: Timing,
    deadline: Option<Duration>,
    sent: Option<u64>,
    heard: Duration,
}
impl Session<'_> {
    fn stop(&self) -> Option<Outcome> {
        if !p::CANCEL.load(Ordering::Relaxed) && self.deadline.is_some_and(|t| clock() >= t) {
            if self.sent.is_none() {
                return Some(Outcome::new(2, "not reached in time, nothing ran"));
            }
            return Some(Outcome::new(75, "not finished"));
        }
        if clock() - self.heard >= self.time.lease && self.sent.is_some() {
            return Some(Outcome::new(76, "lost connection; job may still be there"));
        }
        None
    }
    fn talk(&mut self, mut link: Link) -> Result<Outcome> {
        let mut stdout = Link::stdio(false)?;
        let mut last = clock();
        let mut next = last;
        let mut banner = 65536;
        let mut ready = false;
        let mut cancel = false;
        let mut raw = 0;
        let tick = self.time.tick();
        loop {
            if let Some(end) = self.stop() {
                return Ok(end);
            }
            if p::CANCEL.load(Ordering::Relaxed) && !cancel {
                if !ready {
                    return Err("interrupted".into());
                }
                link.send(Frame::Cancel(true))?;
                cancel = true;
                stdout.clear();
            }
            if ready && clock() >= next && link.empty() {
                link.send(Frame::Heartbeat(true))?;
                next = clock() + self.time.beat()
            }
            link.flush(Duration::ZERO)?;
            if !stdout.empty() {
                match stdout.flush(tick) {
                    Ok(n) => self.req.offset += n as u64,
                    Err(e) => {
                        self.req.write_error = Some(e.to_string());
                        p::CANCEL.store(true, Ordering::Relaxed)
                    }
                }
                last = clock();
                self.heard = last;
                continue;
            }
            if clock() - last >= self.time.silence {
                return Err("silent connection".into());
            }
            if raw > 0 && !link.incoming.is_empty() {
                let n = raw.min(link.incoming.len());
                if !cancel {
                    stdout.append(&link.incoming[..n])
                }
                link.incoming.drain(..n);
                raw -= n;
                continue;
            }
            if raw == 0
                && let Some(line) = link.line(if ready { MAX } else { banner + 32 })?
            {
                if !ready {
                    match serde_json::from_slice::<Frame>(&line) {
                        Ok(Frame::Bock(1)) => {
                            let now = crate::store::now();
                            if self.req.run.is_some() && self.sent.is_some_and(|t| expired(t, now))
                            {
                                return Ok(Outcome::new(
                                    76,
                                    "the computer may no longer know this job",
                                ));
                            }
                            link.send(&self.req)?;
                            while !link.empty() {
                                if let Some(end) = self.stop() {
                                    return Ok(end);
                                }
                                if clock() - last >= self.time.silence {
                                    return Err("silent connection".into());
                                }
                                link.flush(tick)?;
                            }
                            self.sent.get_or_insert(now);
                            ready = true;
                        }
                        Ok(_) => return Err("unsupported protocol".into()),
                        Err(_) => {
                            banner = banner
                                .checked_sub(line.len())
                                .ok_or("login banner too long")?
                        }
                    }
                    continue;
                }
                match serde_json::from_slice(&line).map_err(|_| "invalid frame")? {
                    Frame::Output(n @ 1..=MAX) if self.req.status.is_none() && !self.req.cancel => {
                        raw = n
                    }
                    Frame::End(end) => return Ok(end),
                    Frame::Heartbeat(true) => (),
                    Frame::Status(lines) if self.req.status.is_some() => {
                        for s in lines {
                            writeln!(io::stdout(), "{}", s.replace(char::is_control, " "))?
                        }
                    }
                    _ => return Err("unexpected frame".into()),
                }
                self.heard = clock();
                continue;
            }
            if link.read(if link.empty() { tick } else { Duration::ZERO })? {
                last = clock();
                if raw > 0 {
                    self.heard = last
                }
            } else if !link.empty() {
                link.flush(tick)?;
            }
        }
    }
}

pub fn remote(host: &str, req: &mut Request, deadline: Option<Duration>) -> Result<Outcome> {
    if host.is_empty() || host.starts_with('-') {
        return Err("invalid host".into());
    }
    let sent = req.run.is_none().then(crate::store::now);
    let mut session = Session {
        req,
        time: Timing::new(),
        deadline,
        sent,
        heard: clock(),
    };
    let mut attempt = 0;
    loop {
        let child = Command::new(env::var_os("BOCK_SSH").unwrap_or_else(|| "ssh".into()))
            .args("-T -o BatchMode=yes -o ConnectTimeout=10 -o ForwardAgent=no -o ClearAllForwardings=yes -o ControlMaster=no -o ServerAliveInterval=15 -o ServerAliveCountMax=3 --".split_whitespace())
            .args([host,"exec ~/.local/bin/bock far"])
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn();
        let result = match child {
            Ok(mut c) => {
                let input = OwnedFd::from(c.stdout.take().unwrap());
                let output = OwnedFd::from(c.stdin.take().unwrap());
                let end = session.talk(Link::new(Some(input.into()), output.into()));
                // The unreaped child pins the process group, even on silence or a stopped ssh.
                p::send(c.id() as i32, libc::SIGKILL);
                c.wait()?;
                end
            }
            Err(e) => Err(e.into()),
        };
        if result.is_ok()
            || session.sent.is_none()
            || session.req.status.is_some()
            || session.req.cancel
        {
            return result;
        }
        let delay = session.time.retry * [1, 2, 4, 10][attempt];
        attempt = (attempt + 1).min(3);
        let until = clock() + delay;
        while clock() < until {
            if p::CANCEL.load(Ordering::Relaxed) {
                return Ok(Outcome::new(
                    76,
                    "disconnected; job will stop when lease expires",
                ));
            }
            if let Some(end) = session.stop() {
                return Ok(end);
            }
            sleep(session.time.tick().min(until.saturating_sub(clock())))
        }
    }
}
