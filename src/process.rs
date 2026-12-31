use crate::queue::{Identity, Room};
use std::{
    fs, io,
    os::unix::process::ExitStatusExt,
    process::ExitStatus,
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};

pub static CANCEL: AtomicBool = AtomicBool::new(false);
extern "C" fn cancel(_: i32) {
    CANCEL.store(true, Ordering::Relaxed);
}

pub fn signals(reset: bool) {
    // SAFETY: the handler only stores to a lock-free atomic.
    unsafe {
        for s in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            let handler = if reset {
                libc::SIG_DFL
            } else {
                cancel as *const () as libc::sighandler_t
            };
            if libc::signal(s, handler) == libc::SIG_IGN && !reset {
                libc::signal(s, libc::SIG_IGN);
            }
        }
        if reset {
            libc::signal(libc::SIGPIPE, libc::SIG_DFL);
        }
    }
}

pub fn writable(fd: i32, timeout: Duration) -> bool {
    ready(fd, libc::POLLOUT, timeout)
}
pub fn ready(fd: i32, events: i16, timeout: Duration) -> bool {
    events_on(fd, events, timeout) != 0
}

fn events_on(fd: i32, events: i16, timeout: Duration) -> i16 {
    let mut poll = libc::pollfd {
        fd,
        events,
        revents: 0,
    };
    // SAFETY: poll points to one writable pollfd. ERR/HUP also wake a blocked caller.
    if unsafe { libc::poll(&mut poll, 1, timeout.as_millis() as i32) } > 0 {
        poll.revents
    } else {
        0
    }
}

pub fn hung_up() -> bool {
    events_on(1, libc::POLLOUT, Duration::ZERO) & (libc::POLLERR | libc::POLLHUP) != 0
}

pub fn fork() -> io::Result<i32> {
    // SAFETY: bock is single-threaded; children exit without unwinding the parent's stack.
    match unsafe { libc::fork() } {
        -1 => Err(io::Error::last_os_error()),
        pid => Ok(pid),
    }
}

pub fn detach() -> io::Result<()> {
    // SAFETY: single-threaded fork child; no inherited descriptors are used again.
    unsafe {
        libc::signal(libc::SIGTERM, cancel as *const () as libc::sighandler_t);
    }
    let mut fds = vec![];
    for entry in fs::read_dir("/dev/fd")? {
        if let Ok(fd @ 3..) = entry?.file_name().to_string_lossy().parse::<i32>() {
            fds.push(fd);
        }
    }
    for fd in fds {
        // SAFETY: the directory iterator has closed and no new files were opened.
        unsafe {
            libc::close(fd);
        }
    }
    let null = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/null")?;
    // SAFETY: null stays open across all three duplications.
    unsafe {
        if libc::setsid() < 0
            || (0..3).any(|fd| libc::dup2(std::os::fd::AsRawFd::as_raw_fd(&null), fd) < 0)
        {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
}

pub fn lead() -> io::Result<()> {
    // SAFETY: affects only this newly forked process.
    if unsafe { libc::setpgid(0, 0) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

pub fn send(group: i32, sig: i32) {
    assert!(group > 1);
    // SAFETY: caller owns the unreaped leader or has verified a recorded group member.
    unsafe {
        libc::kill(-group, sig);
    }
}

pub fn wait(pid: i32, block: bool, mut measure: bool) -> io::Result<Option<(u8, Option<f64>)>> {
    let mut status = 0;
    let options = if block { 0 } else { libc::WNOHANG };
    // SAFETY: zeros are valid for all rusage fields, including unused counters.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    loop {
        // SAFETY: pid is our child, and both output buffers are writable.
        let reaped = unsafe {
            if measure {
                libc::wait4(pid, &mut status, options, &mut usage)
            } else {
                libc::waitpid(pid, &mut status, options)
            }
        };
        match reaped {
            0 => return Ok(None),
            -1 => {
                let e = io::Error::last_os_error();
                if e.kind() != io::ErrorKind::Interrupted {
                    if !measure {
                        return Err(e);
                    }
                    // A failed usage request must not cost us the exit code.
                    measure = false;
                }
            }
            _ => {
                let time = measure.then(|| {
                    let seconds = |t: libc::timeval| t.tv_sec as f64 + t.tv_usec as f64 / 1e6;
                    seconds(usage.ru_utime) + seconds(usage.ru_stime)
                });
                return Ok(Some((code(ExitStatus::from_raw(status)), time)));
            }
        }
    }
}

pub fn code(status: ExitStatus) -> u8 {
    status
        .code()
        .unwrap_or_else(|| 128 + status.signal().unwrap()) as u8
}

pub fn clock() -> Duration {
    #[cfg(target_os = "macos")]
    let clock = libc::CLOCK_UPTIME_RAW;
    #[cfg(target_os = "linux")]
    let clock = libc::CLOCK_MONOTONIC;
    let mut t = libc::timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: t points to a writable timespec.
    assert_eq!(unsafe { libc::clock_gettime(clock, &mut t) }, 0);
    Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
}

#[cfg(target_os = "linux")]
fn memory() -> u64 {
    // SAFETY: sysconf takes integer selectors only.
    unsafe {
        (libc::sysconf(libc::_SC_PHYS_PAGES) * libc::sysconf(libc::_SC_PAGESIZE)).max(0) as u64
    }
}
#[cfg(target_os = "macos")]
fn memory() -> u64 {
    let mut bytes = 0u64;
    // SAFETY: buffer size matches the hw.memsize output type.
    unsafe {
        libc::sysctlbyname(
            c"hw.memsize".as_ptr(),
            (&raw mut bytes).cast(),
            &mut 8,
            std::ptr::null_mut(),
            0,
        );
    }
    bytes
}

pub fn capacity() -> Room {
    // SAFETY: sysconf takes an integer selector.
    let cpu = unsafe { libc::sysconf(libc::_SC_NPROCESSORS_ONLN) }.max(1) as u64;
    Room {
        cpu,
        mem_gb: (memory() >> 30).max(1),
    }
}

#[cfg(target_os = "linux")]
fn info(pid: i32) -> io::Result<Option<(i32, u64)>> {
    let stat = fs::read(format!("/proc/{pid}/stat"))?;
    parse_stat(&stat)
}
#[cfg(all(target_os = "linux", test))]
#[test]
fn zombie_with_worker_is_live() {
    for n in [1, 2] {
        let stat = format!("1 (test) Z 1 8 0 0 0 0 0 0 0 0 0 0 0 0 0 0 {n} 0 42");
        assert_eq!(
            parse_stat(stat.as_bytes()).unwrap(),
            (n == 2).then_some((8, 42))
        );
    }
}
#[cfg(target_os = "linux")]
fn parse_stat(stat: &[u8]) -> io::Result<Option<(i32, u64)>> {
    let tail = stat.rsplit(|&b| b == b')').next().unwrap();
    let fields: Vec<_> = std::str::from_utf8(tail)
        .unwrap_or_default()
        .split_whitespace()
        .collect();
    let bad = || io::Error::other("bad process stat");
    let number = |i: usize| {
        fields
            .get(i)
            .and_then(|s| s.parse::<u64>().ok())
            .ok_or_else(bad)
    };
    let start = number(19)?;
    Ok((fields[0] != "Z" || number(17)? > 1).then_some((number(2)? as i32, start)))
}

#[cfg(target_os = "macos")]
fn info(pid: i32) -> io::Result<Option<(i32, u64)>> {
    let mut data = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
    let size = size_of::<libc::proc_bsdinfo>() as i32;
    // SAFETY: read the structure only when libproc filled the entire buffer.
    let p = unsafe {
        if libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            data.as_mut_ptr().cast(),
            size,
        ) != size
        {
            return Err(io::Error::last_os_error());
        }
        data.assume_init()
    };
    Ok((p.pbi_status != libc::SZOMB).then_some((
        p.pbi_pgid as i32,
        p.pbi_start_tvsec * 1_000_000 + p.pbi_start_tvusec,
    )))
}

pub fn identify(pid: i32, group: i32) -> io::Result<Identity> {
    info(pid)?
        .filter(|p| p.0 == group)
        .map(|(_, start)| Identity { pid, start })
        .ok_or_else(|| io::Error::other("cannot identify process"))
}

pub fn reused(id: Identity) -> bool {
    matches!(info(id.pid),Ok(Some((_,start))) if start!=id.start)
}

pub fn matches(id: Identity, group: i32) -> bool {
    info(id.pid).ok().flatten() == Some((group, id.start))
}

pub fn gone(group: i32) -> bool {
    // SAFETY: signal zero only probes existence.
    unsafe {
        libc::kill(-group, 0) == -1
            && io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH)
    }
}

#[cfg(target_os = "linux")]
fn possible_member(group: i32, pgid: i32, errno: Option<i32>) -> bool {
    pgid == group || (pgid == -1 && errno != Some(libc::ESRCH))
}

#[cfg(all(target_os = "linux", test))]
#[test]
fn unreadable_stat_membership() {
    assert!(possible_member(42, 42, None));
    assert!(!possible_member(42, 41, Some(libc::EPERM)));
    assert!(!possible_member(42, -1, Some(libc::ESRCH)));
    assert!(possible_member(42, -1, Some(libc::EPERM)));
    assert!(possible_member(42, -1, None));
}

#[cfg(target_os = "linux")]
fn resident(pid: i32) -> Option<u64> {
    let stat = fs::read_to_string(format!("/proc/{pid}/statm")).ok()?;
    let pages: u64 = stat.split_whitespace().nth(1)?.parse().ok()?;
    // SAFETY: sysconf takes an integer selector.
    pages.checked_mul(
        unsafe { libc::sysconf(libc::_SC_PAGESIZE) }
            .try_into()
            .ok()?,
    )
}
#[cfg(target_os = "macos")]
fn resident(pid: i32) -> Option<u64> {
    let mut data = std::mem::MaybeUninit::<libc::rusage_info_v0>::uninit();
    // SAFETY: the buffer matches the requested libproc version; only read on success.
    unsafe {
        (libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V0, data.as_mut_ptr().cast()) == 0)
            .then(|| data.assume_init().ri_phys_footprint)
    }
}
pub fn sample(group: i32) -> Option<u64> {
    let mut sum = 0u64;
    let failed = visit(group, |pid| {
        // SAFETY: getpgid only queries membership; a process may exit during the read.
        let member = || unsafe { libc::getpgid(pid) } == group;
        if pid != group && member() {
            match resident(pid).and_then(|n| sum.checked_add(n)) {
                Some(n) if member() => sum = n,
                Some(_) => (),
                None => return member(),
            }
        }
        false
    })
    .ok()?;
    (!failed && sum > 0).then_some(sum)
}

pub fn members(group: i32) -> io::Result<bool> {
    visit(group, |pid| {
        pid != group
            && match info(pid) {
                Ok(p) => p.is_some_and(|p| p.0 == group),
                #[cfg(target_os = "linux")]
                Err(_) => {
                    // SAFETY: getpgid only queries the numeric PID from procfs.
                    let pgid = unsafe { libc::getpgid(pid) };
                    possible_member(group, pgid, io::Error::last_os_error().raw_os_error())
                }
                #[cfg(target_os = "macos")]
                Err(e) => !matches!(e.raw_os_error(), Some(libc::ENOENT | libc::ESRCH)),
            }
    })
}

fn visit(_group: i32, mut live: impl FnMut(i32) -> bool) -> io::Result<bool> {
    #[cfg(target_os = "linux")]
    {
        for entry in fs::read_dir("/proc")? {
            if entry?
                .file_name()
                .to_string_lossy()
                .parse()
                .is_ok_and(&mut live)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }
    #[cfg(target_os = "macos")]
    {
        let mut ids = vec![0i32; 65536];
        // SAFETY: libproc receives a writable array and its size in bytes.
        let n = unsafe {
            *libc::__error() = 0;
            libc::proc_listpgrppids(_group, ids.as_mut_ptr().cast(), (ids.len() * 4) as i32)
        };
        if n < 0 || n == 0 && io::Error::last_os_error().raw_os_error() != Some(0) {
            return Err(io::Error::last_os_error());
        }
        Ok(ids.into_iter().take(n as usize).any(&mut live))
    }
}

#[cfg(target_os = "linux")]
pub fn boot() -> io::Result<String> {
    let path = "/proc/sys/kernel/random/boot_id";
    fs::read_to_string(path)
        .map(|s| s.trim().into())
        .map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("cannot read {path}: {e}; bock needs /proc"),
            )
        })
}
#[cfg(target_os = "macos")]
pub fn boot() -> io::Result<String> {
    let mut buf = [0u8; 64];
    let mut len = buf.len();
    // SAFETY: buffer and length describe writable storage for a UUID string.
    if unsafe {
        libc::sysctlbyname(
            c"kern.bootsessionuuid".as_ptr(),
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    } != 0
    {
        return Err(io::Error::last_os_error());
    }
    Ok(String::from_utf8_lossy(&buf[..len])
        .trim_end_matches('\0')
        .into())
}
