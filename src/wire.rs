use crate::{
    Result, Timing,
    caller::{self, Request},
    files, folders,
    process::{self as p, clock},
    status,
    store::{self, Outcome, Store},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env,
    fs::{self, File},
    io::{self, ErrorKind, Read, Write},
    os::{
        fd::{AsFd, AsRawFd, OwnedFd},
        unix::process::CommandExt,
    },
    path::Path,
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
    Started,
    Output(usize),
    Status(Vec<String>),
    Text(String),
    Need(BTreeMap<String, u64>),
    Results(files::List),
    Refused(Outcome),
    End(Outcome),
}
const LARGE: usize = files::MAX + 4 * 1024 * 1024;
const MAX: usize = 4 * 1024 * 1024;
pub struct Link {
    input: Option<File>,
    output: File,
    incoming: Vec<u8>,
    pending: Vec<u8>,
    sent: usize,
    scanned: usize,
    interrupted: bool,
    drain_until: Option<Duration>,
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
    pub fn new(input: Option<File>, output: File) -> Self {
        Self {
            input,
            output,
            incoming: vec![],
            pending: vec![],
            sent: 0,
            scanned: 0,
            interrupted: false,
            drain_until: None,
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
        if data.len() > LARGE {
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
    // Only control frames may be discarded, never a request or copy confirmation.
    fn flush_control(&mut self, timeout: Duration) -> Result<()> {
        if let Err(e) = self.flush(timeout) {
            if !e
                .downcast_ref::<io::Error>()
                .is_some_and(|e| e.kind() == ErrorKind::BrokenPipe)
            {
                return Err(e);
            }
            self.clear();
            self.drain_until = Some(clock() + Duration::from_secs(5));
        }
        Ok(())
    }
    fn drained(&self) -> bool {
        self.drain_until.is_some_and(|end| clock() >= end)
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
        if let Some(n) = self.incoming[self.scanned..]
            .iter()
            .position(|b| *b == b'\n')
            .map(|n| n + self.scanned)
            && n <= max
        {
            self.scanned = 0;
            return Ok(Some(self.incoming.drain(..=n).collect()));
        }
        self.scanned = self.incoming.len();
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
    pub fn upload(&mut self, plan: &folders::Plan, cache: &Path) -> Result<()> {
        let mut missing = files::check(&plan.list, None)?;
        missing.retain(|h, n| {
            !store::required(&cache.join(h))
                .is_ok_and(|f| f.metadata().is_ok_and(|m| m.len() == *n))
        });
        self.send(Frame::Need(missing.clone()))?;
        let time = Timing::new();
        let mut last = clock();
        while !self.empty() {
            if self.flush(time.tick())? > 0 {
                last = clock()
            } else if clock() - last > time.silence {
                return Err("silent upload".into());
            }
        }
        self.contents(cache, &missing, false, None, || {})?;
        last = clock();
        while self.incoming.is_empty() {
            if !self.read(time.tick())? && clock() - last > time.silence {
                return Err("confirmation timed out".into());
            }
        }
        if self.incoming.remove(0) != b'+' {
            return Err("copy not confirmed".into());
        }
        Ok(())
    }
    fn contents(
        &mut self,
        cache: &Path,
        blobs: &BTreeMap<String, u64>,
        send: bool,
        deadline: Option<Duration>,
        mut check: impl FnMut(),
    ) -> Result<()> {
        let time = Timing::new();
        let mut last = clock();
        let mut buf = [0; 65536];
        for (h, &size) in blobs {
            let path = cache.join(h);
            let temp = cache.join(format!(".part-{}", std::process::id()));
            let cancelled = || p::CANCEL.load(Ordering::Relaxed);
            let mut f = if send {
                Some(store::required(&path)?)
            } else if cancelled() {
                None
            } else {
                let _ = fs::remove_file(&temp);
                Some(File::create_new(&temp)?)
            };
            let mut hash = Sha256::new();
            let mut left = size;
            let result = (|| -> Result<()> {
                while left > 0 || (send && !self.empty()) {
                    check();
                    if self.drained()
                        || clock() - last > time.silence
                        || if cancelled() {
                            send
                        } else {
                            deadline.is_some_and(|d| clock() >= d)
                        }
                    {
                        self.interrupted = true;
                        return Err("copy interrupted".into());
                    }
                    if send {
                        if self.empty() {
                            let n = left.min(buf.len() as u64) as usize;
                            f.as_mut().unwrap().read_exact(&mut buf[..n])?;
                            self.append(&buf[..n]);
                            left -= n as u64;
                        }
                        if self
                            .flush(time.tick())
                            .inspect_err(|_| self.interrupted = true)?
                            > 0
                        {
                            last = clock()
                        }
                    } else {
                        if self.incoming.is_empty()
                            && !self
                                .read(time.tick())
                                .inspect_err(|_| self.interrupted = true)?
                        {
                            continue;
                        }
                        let n = left.min(self.incoming.len() as u64) as usize;
                        if !cancelled() {
                            hash.update(&self.incoming[..n]);
                            f.as_mut().unwrap().write_all(&self.incoming[..n])?;
                        }
                        self.incoming.drain(..n);
                        left -= n as u64;
                        last = clock();
                    }
                }
                if !send && !cancelled() {
                    drop(f);
                    if format!("{:x}", hash.finalize()) != *h {
                        return Err("wrong checksum or size".into());
                    }
                    fs::rename(&temp, path)?;
                }
                Ok(())
            })();
            if !send && (result.is_err() || cancelled()) {
                let _ = fs::remove_file(temp);
            }
            result?;
        }
        Ok(())
    }
}

#[test]
fn closed_control_pipe() {
    let (input, mut peer) = io::pipe().unwrap();
    let (reader, output) = io::pipe().unwrap();
    drop(reader);
    peer.write_all(b"{\"end\":{\"code\":3,\"reason\":\"done\"}}\n")
        .unwrap();
    let mut link = Link::new(
        Some(OwnedFd::from(input).into()),
        OwnedFd::from(output).into(),
    );
    link.send(Frame::Heartbeat(true)).unwrap();
    link.flush_control(Duration::ZERO).unwrap();
    assert!(link.empty() && !link.drained());
    assert!(matches!(link.receive().unwrap(), Some(Frame::End(end)) if end.code == 3));
    link.drain_until = Some(clock());
    assert!(link.drained());
}

const MISMATCH: &str = "the two computers have different versions of bock";
pub fn far(mask: u32) -> Result<()> {
    let started = crate::store::now();
    let mut link = Link::stdio(true)?;
    link.send(Frame::Bock(8))?;
    let tick = Timing::new().tick();
    while !link.empty() {
        link.flush(tick)?;
    }
    let mut receive = || -> Result<Vec<u8>> {
        loop {
            if let Some(line) = link.line(LARGE)? {
                return Ok(line);
            }
            link.read(tick)?;
        }
    };
    if !matches!(serde_json::from_slice(&receive()?), Ok(Frame::Bock(8))) {
        return Err(MISMATCH.into());
    }
    let mut req: Request = serde_json::from_slice(&receive()?).map_err(|_| "invalid request")?;
    let query = req.status.is_some() || req.cancel;
    let mut sweep = None;
    let error = if query { 2 } else { 76 };
    let end = (|| -> Result<Outcome> {
        if let Some(query) = req.status.take() {
            let output = matches!(query, status::Query::Output(..));
            let mut data = vec![];
            if let status::Query::Forget(key) = query {
                let store = Store::open()?;
                let n = folders::forget(&store, &key)?;
                if n == 0 {
                    writeln!(data, "No warm folder")?;
                } else {
                    writeln!(data, "Warm folders forgotten: {n}")?;
                    sweep = Some(store);
                }
            } else if let Some(end) = query.show(&mut data)? {
                return Ok(end);
            }
            let status = String::from_utf8(data)?;
            link.send(if output {
                Frame::Text(status)
            } else {
                Frame::Status(status.lines().map(str::to_owned).collect())
            })?;
            return Ok(Outcome::new(0, "status"));
        }
        let store = Store::open()?;
        if req.cancel {
            if !crate::store::valid(&req.id) {
                return Err("invalid number".into());
            }
            return status::cancel(&store, &req.id);
        }
        if req.run.is_some() {
            env::set_current_dir(env::var_os("HOME").ok_or("missing HOME")?)?;
        }
        let mut end = caller::serve(&store, &mut req, mask, &mut link, None, Some(started))?;
        let dir = store.dir(&req.id);
        if req.followed
            && dir.join("result.json").exists()
            && let Some(data) = store::read(&dir.join("results.json"))?
        {
            let list: files::List = serde_json::from_slice(&data)?;
            let plan: folders::Plan = serde_json::from_slice(
                &store::read(&dir.join("plan.json"))?.ok_or("missing plan")?,
            )?;
            let blobs = files::check(&list, Some(&plan.bring))?;
            let cache = dir.join("results");
            if store::directory(&cache).is_err()
                || blobs.iter().any(|(h, n)| {
                    !store::required(&cache.join(h))
                        .and_then(|f| Ok(f.metadata()?.len()))
                        .is_ok_and(|size| size == *n)
                })
            {
                end.delivery = Some("results are gone".into());
                return Ok(end);
            }
            link.send(Frame::Results(list))?;
            if link.contents(&cache, &blobs, true, None, || {}).is_err() {
                std::process::exit(76)
            }
        }
        Ok(end)
    })()
    .unwrap_or_else(|e| Outcome::new(error, &e.to_string()));
    let answer = (|| -> Result<()> {
        link.send(if !query && !req.followed && end.code == 2 {
            Frame::Refused(end)
        } else {
            Frame::End(end)
        })?;
        while !link.empty() {
            link.flush(tick)?;
        }
        Ok(())
    })();
    if let Some(store) = sweep
        && p::fork()? == 0
    {
        if p::detach().is_ok() {
            let _ = folders::sweep(&store);
        }
        std::process::exit(0);
    }
    answer
}

pub fn expired(first: u64, now: u64) -> bool {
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
    copying: bool,
}
impl Session<'_> {
    fn stop(&mut self) -> Option<Outcome> {
        if self.req.status.is_none() && !self.req.cancel {
            self.req.check_stdout(self.time.tick());
        }
        if self.copying && p::CANCEL.load(Ordering::Relaxed) {
            return Some(Outcome::new(143, "cancelled while copying, nothing ran"));
        }
        if !p::CANCEL.load(Ordering::Relaxed) && self.deadline.is_some_and(|t| clock() >= t) {
            if self.copying {
                return Some(Outcome::new(2, "not copied in time, nothing ran"));
            }
            if self.sent.is_none() {
                return Some(Outcome::new(2, "not reached in time, nothing ran"));
            }
            return Some(Outcome::retry(75, "not finished", &self.req.id));
        }
        if clock() - self.heard >= self.time.lease && self.sent.is_some() {
            let reason = "lost connection; job may still be there";
            return Some(if self.req.status.is_some() || self.req.cancel {
                Outcome::new(76, reason)
            } else {
                Outcome::retry(76, reason, &self.req.id)
            });
        }
        None
    }
    fn transfer_error(
        &self,
        link: &Link,
        e: Box<dyn std::error::Error>,
        msg: &str,
    ) -> Result<Outcome> {
        if link.interrupted {
            return Err(e);
        }
        Ok(Outcome::new(76, &format!("{}: {msg}: {e}", self.req.id)))
    }
    fn talk(&mut self, mut link: Link, host: &str) -> Result<Outcome> {
        let retry = self.req.run.is_some() && self.sent.is_some();
        let mut stdout = Link::stdio(false)?;
        let mut results = None;
        let mut last = clock();
        let mut next = last;
        let mut banner = 65536;
        let mut ready = false;
        let mut cancel = false;
        let mut uploading = self.req.run.as_ref().is_some_and(|o| o.plan.is_some());
        let mut raw = 0;
        let tick = self.time.tick();
        loop {
            if let Some(end) = self.stop() {
                return Ok(end);
            }
            if link.drained() || clock() - last >= self.time.silence {
                return Err("silent connection".into());
            }
            if !ready && !link.empty() {
                let now = crate::store::now();
                if self.req.run.is_some() && self.sent.is_some_and(|t| expired(t, now)) {
                    return Ok(Outcome::new(76, "the computer may no longer know this job"));
                }
                link.flush(tick)?;
                if link.empty() {
                    self.sent.get_or_insert(now);
                    ready = true;
                }
                continue;
            }
            // A wait with broken stdout still needs to reach the existing job.
            if p::CANCEL.load(Ordering::Relaxed)
                && !cancel
                && (ready || self.req.run.is_some() || self.req.write_error.is_none())
            {
                if !ready {
                    return Err("interrupted".into());
                }
                if link.drain_until.is_none() {
                    link.send(Frame::Cancel(true))?;
                }
                cancel = true;
                stdout.clear();
            }
            if ready && !uploading && link.drain_until.is_none() && clock() >= next && link.empty()
            {
                link.send(Frame::Heartbeat(true))?;
                next = clock() + self.time.beat()
            }
            if ready && !uploading {
                link.flush_control(Duration::ZERO)?;
            }
            if !stdout.empty() {
                stdout.deliver(self.req, tick)?;
                last = clock();
                self.heard = last;
                continue;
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
                && let Some(line) = link.line(if ready { LARGE } else { banner + 32 })?
            {
                if !ready {
                    match serde_json::from_slice::<Frame>(&line) {
                        Ok(Frame::Bock(8)) => {
                            link.send(Frame::Bock(8))?;
                            link.send(&self.req)?;
                        }
                        Ok(_) => {
                            return Ok(Outcome::new(
                                if self.sent.is_some() { 76 } else { 2 },
                                &format!("{MISMATCH}; run bock add {host}"),
                            ));
                        }
                        Err(_) => {
                            banner = banner
                                .checked_sub(line.len())
                                .ok_or("login banner too long")?
                        }
                    }
                    continue;
                }
                let frame = serde_json::from_slice(&line).map_err(|_| "invalid frame")?;
                if matches!(frame, Frame::Heartbeat(true) | Frame::Started)
                    && self.req.run.take().is_some()
                    && !self.req.probe
                {
                    self.req.remember_pending = true;
                }
                if self.req.remember_pending {
                    self.req.remember_pending =
                        !crate::computers::remember(host, crate::computers::Lock::Try);
                }
                match frame {
                    Frame::Need(missing) if uploading => {
                        let plan = self.req.run.as_ref().unwrap().plan.as_ref().unwrap();
                        let allowed = files::check(&plan.list, None)?;
                        if missing.iter().any(|(h, n)| allowed.get(h) != Some(n)) {
                            return Ok(Outcome::new(2, "invalid content request"));
                        }
                        let cache = self.req.scratch.as_ref().unwrap().path.clone();
                        if let Err(e) = link.contents(&cache, &missing, true, self.deadline, || {
                            self.req.check_stdout(tick)
                        }) {
                            return self.transfer_error(&link, e, "copy failed");
                        }
                        self.heard = clock();
                        link.append(b"+");
                        while !link.empty() {
                            if let Some(end) = self.stop() {
                                return Ok(end);
                            }
                            link.flush(tick)?;
                        }
                        self.copying = false;
                        uploading = false;
                        last = clock();
                    }
                    Frame::Results(list) if !self.req.cancel => {
                        if results.is_some() {
                            return Ok(Outcome::new(76, "second results list"));
                        }
                        let Some(dest) = &self.req.dest else {
                            return Ok(Outcome::new(76, "unexpected results"));
                        };
                        let blobs = match files::check(&list, Some(&dest.bring)) {
                            Ok(b) => b,
                            Err(e) => return Ok(Outcome::new(76, &e.to_string())),
                        };
                        let cache = self.req.scratch.as_ref().unwrap().path.clone();
                        if let Err(e) = link.contents(&cache, &blobs, false, self.deadline, || {
                            self.req.check_stdout(tick)
                        }) {
                            return self.transfer_error(&link, e, "cannot receive results");
                        }
                        results = Some(list);
                        last = clock();
                    }
                    Frame::Started if self.req.status.is_none() && !self.req.cancel => {
                        if self.req.probe {
                            return Ok(Outcome::retry(75, "probe started", &self.req.id));
                        }
                        self.req.announce(&mut stdout)?
                    }
                    Frame::Output(n @ 1..=MAX) if self.req.status.is_none() && !self.req.cancel => {
                        raw = n
                    }
                    Frame::Refused(end) if retry && !self.copying => {
                        return Ok(Outcome::new(
                            76,
                            &format!("earlier request may still run; {}", end.reason),
                        ));
                    }
                    Frame::Refused(end) => return Ok(end),
                    Frame::End(mut end) => {
                        if let Some(list) = results {
                            if p::CANCEL.load(Ordering::Relaxed) {
                                if self.req.write_error.is_some() && end.reason == "command exited"
                                {
                                    return Ok(end); // invoke reports the output error.
                                }
                                let msg =
                                    format!("{} ({}); results not brought", end.reason, end.code);
                                if !list.is_empty() && end.delivery.is_none() {
                                    return Ok(Outcome::retry(143, &msg, &self.req.id));
                                }
                                return Ok(Outcome::new(143, &msg));
                            }
                            if let Err(e) = files::install(
                                self.req.dest.as_ref().unwrap(),
                                &list,
                                &self.req.scratch.as_ref().unwrap().path,
                            ) {
                                end.delivery = Some(format!("cannot bring results: {e}"));
                            }
                        } else if end.reason == "command exited"
                            && end.delivery.is_none()
                            && !p::CANCEL.load(Ordering::Relaxed)
                            && self.req.dest.as_ref().is_some_and(|d| !d.bring.is_empty())
                        {
                            end.delivery = Some("results are gone".into());
                        }
                        if let Some(reason) = end.delivery {
                            let msg =
                                format!("{}: {} ({}); {reason}", self.req.id, end.reason, end.code);
                            return Ok(Outcome::new(76, &msg));
                        }
                        return Ok(end);
                    }
                    Frame::Heartbeat(true) => {
                        // Only follow sends this. Even a buffered beat proves the job
                        // existed; after a long sleep it may already be forgotten.
                        uploading = false;
                        self.copying = false
                    }
                    Frame::Text(text)
                        if matches!(self.req.status, Some(status::Query::Output(..))) =>
                    {
                        io::stdout().write_all(text.as_bytes())?
                    }
                    Frame::Status(lines) if self.req.status.is_some() => {
                        for s in lines {
                            writeln!(io::stdout(), "{}", crate::clean(&s))?
                        }
                    }
                    _ => return Err("unexpected frame".into()),
                }
                self.heard = clock();
                continue;
            }
            let incoming = link.read(if link.empty() { tick } else { Duration::ZERO });
            if !ready
                && incoming
                    .as_ref()
                    .is_err_and(|e| e.to_string() == "connection closed")
            {
                return Err(format!("no answer from {host}; if ssh {host} works, run bock add {host} (its login shell must accept -lc)").into());
            }
            if incoming? {
                last = clock();
                if raw > 0 {
                    self.heard = last
                }
            } else if !link.empty() {
                if ready && !uploading {
                    link.flush_control(tick)?;
                } else {
                    link.flush(tick)?;
                }
            }
        }
    }
}

pub fn check_host(host: &str) -> Result<()> {
    if host.is_empty()
        || host.starts_with('-')
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-@:[%]".contains(&b))
    {
        return Err("invalid host".into());
    }
    Ok(())
}
fn ssh(host: &str, command: &str) -> Result<Command> {
    check_host(host)?;
    let mut c = Command::new(env::var_os("BOCK_SSH").unwrap_or_else(|| "ssh".into()));
    c.args("-T -o BatchMode=yes -o ConnectTimeout=10 -o ForwardAgent=no -o ClearAllForwardings=yes -o ControlMaster=no -o ServerAliveInterval=15 -o ServerAliveCountMax=3 --".split_whitespace()).args([host,command]);
    Ok(c)
}
pub fn add(host: &str, path: std::path::PathBuf) -> Result<()> {
    let binary = File::open(path)?;
    let script = format!(
        r#"sh -c 'set -eu
umask 077
mkdir -p ~/.local/bin
cd ~/.local/bin
t=$(mktemp .bock.XXXXXXXX)
trap "rm -f \"$t\"" EXIT
cat > "$t"
test "$(wc -c < "$t")" -eq {}
chmod 700 "$t"
"./$t" init-room
test ! -d bock
mv -f "$t" bock'"#,
        binary.metadata()?.len()
    );
    if !ssh(host, &script.replace('\n', "; "))?
        .stdin(binary)
        .status()?
        .success()
    {
        return Err("install failed; check --binary".into());
    }
    let mut args = vec!["--on".to_owned(), host.to_owned()];
    args.extend(
        "--no-copy --cpu 1 --mem 1 --now --project bock -- sleep 2"
            .split_whitespace()
            .map(String::from),
    );
    let probe = caller::run(caller::parse(args)?, 0o077, true)?;
    let id = probe
        .wait
        .filter(|_| probe.code == 75)
        .ok_or_else(|| format!("probe failed: {}", probe.reason))?;
    if caller::resume(&id, false, None)?.code != 0 {
        return Err("job did not survive disconnect; check KillUserProcesses".into());
    }
    crate::computers::remember(host, crate::computers::Lock::Wait);
    Ok(())
}

pub fn remote(host: &str, req: &mut Request, deadline: Option<Duration>) -> Result<Outcome> {
    let req_once = req.status.is_some() || req.cancel;
    let mutation = matches!(
        req.status,
        Some(status::Query::Pause(_) | status::Query::Resume | status::Query::Forget(_))
    );
    let sent = (req.run.is_none() && !mutation).then(crate::store::now);
    let mut session = Session {
        copying: req.run.as_ref().is_some_and(|o| o.plan.is_some()),
        req,
        time: Timing::new(),
        deadline,
        sent,
        heard: clock(),
    };
    let mut attempt = 0;
    loop {
        let child = ssh(host, "exec $SHELL -lc 'exec ~/.local/bin/bock far'")?
            .process_group(0)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn();
        let result = match child {
            Ok(mut c) => {
                let input = OwnedFd::from(c.stdout.take().unwrap());
                let output = OwnedFd::from(c.stdin.take().unwrap());
                let end = session.talk(Link::new(Some(input.into()), output.into()), host);
                // The unreaped child pins the process group, even on silence or a stopped ssh.
                p::send(c.id() as i32, libc::SIGKILL);
                c.wait().map_err(Into::into).and(end)
            }
            Err(e) => Err(e.into()),
        };
        if mutation && session.sent.is_some() && !matches!(&result,Ok(end) if end.code!=76) {
            if matches!(session.req.status, Some(status::Query::Forget(_))) {
                return Ok(Outcome::new(
                    76,
                    "forget may have taken effect; safe to ask again",
                ));
            }
            return Ok(Outcome::new(
                76,
                &format!("may have taken effect; look at bock status --on {host}"),
            ));
        }
        if result.is_err()
            && let Some(end) = session.stop()
        {
            return Ok(end);
        }
        if result.is_ok() || session.sent.is_none() || req_once {
            return result;
        }
        let delay = session.time.retry * [1, 2, 4, 10][attempt];
        attempt = (attempt + 1).min(3);
        let until = clock() + delay;
        while clock() < until {
            if let Some(end) = session.stop() {
                return Ok(end);
            }
            if p::CANCEL.load(Ordering::Relaxed) {
                return Ok(Outcome::retry(
                    76,
                    "disconnected; job will stop when lease expires",
                    &session.req.id,
                ));
            }
            sleep(session.time.tick().min(until.saturating_sub(clock())))
        }
    }
}
