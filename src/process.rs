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
        libc::signal(libc::SIGCHLD, libc::SIG_DFL);
        for s in [libc::SIGINT, libc::SIGTERM, libc::SIGHUP] {
            libc::signal(
                s,
                if reset {
                    libc::SIG_DFL
                } else {
                    cancel as *const () as libc::sighandler_t
                },
            );
        }
        if reset {
            libc::signal(libc::SIGPIPE, libc::SIG_DFL);
        }
    }
}

pub fn fork() -> io::Result<i32> {
    // SAFETY: bock is single-threaded; children exit without unwinding the parent's stack.
    match unsafe { libc::fork() } {
        -1 => Err(io::Error::last_os_error()),
        pid => Ok(pid),
    }
}

pub fn detach() -> io::Result<()> {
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

pub fn wait(pid: i32, block: bool) -> io::Result<Option<u8>> {
    let mut status = 0;
    loop {
        // SAFETY: status is writable and pid is our child.
        match unsafe { libc::waitpid(pid, &mut status, if block { 0 } else { libc::WNOHANG }) } {
            0 => return Ok(None),
            -1 => {
                let e = io::Error::last_os_error();
                if e.kind() != io::ErrorKind::Interrupted {
                    return Err(e);
                }
            }
            _ => return Ok(Some(code(ExitStatus::from_raw(status)))),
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
fn info(pid: i32) -> Option<(i32, u64)> {
    let stat = fs::read(format!("/proc/{pid}/stat")).ok()?;
    // The command name can contain arbitrary bytes, including parentheses.
    let tail = stat.rsplit(|&b| b == b')').next()?;
    let mut fields = std::str::from_utf8(tail).ok()?.split_whitespace();
    if fields.next()? == "Z" {
        return None;
    }
    Some((fields.nth(1)?.parse().ok()?, fields.nth(16)?.parse().ok()?))
}

#[cfg(target_os = "macos")]
fn info(pid: i32) -> Option<(i32, u64)> {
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
            return None;
        }
        data.assume_init()
    };
    (p.pbi_status != libc::SZOMB).then_some((
        p.pbi_pgid as i32,
        p.pbi_start_tvsec * 1_000_000 + p.pbi_start_tvusec,
    ))
}

pub fn identify(pid: i32, group: i32) -> io::Result<Identity> {
    info(pid)
        .filter(|p| p.0 == group)
        .map(|(_, start)| Identity { pid, start })
        .ok_or_else(|| io::Error::other("cannot identify process"))
}

pub fn matches(id: Identity, group: i32) -> bool {
    info(id.pid) == Some((group, id.start))
}

pub fn members(group: i32, include_leader: bool) -> io::Result<bool> {
    let live = |pid| (include_leader || pid != group) && info(pid).is_some_and(|p| p.0 == group);
    #[cfg(target_os = "linux")]
    {
        for entry in fs::read_dir("/proc")? {
            if entry?.file_name().to_string_lossy().parse().is_ok_and(live) {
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
            libc::proc_listpgrppids(group, ids.as_mut_ptr().cast(), (ids.len() * 4) as i32)
        };
        if n < 0 && io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH) {
            return Err(io::Error::last_os_error());
        }
        Ok(ids.into_iter().take(n.max(0) as usize).any(live))
    }
}
