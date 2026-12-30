mod common;
use common::*;
use std::{
    fs::File,
    io,
    io::Read,
    net::Shutdown,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::net::UnixStream,
    },
    process::Stdio,
    ptr::null_mut,
    time::{Duration, Instant},
};

fn tty() -> (OwnedFd, OwnedFd) {
    let (mut master, mut slave) = (-1, -1);
    // SAFETY: two writable descriptors; default name, mode and size.
    unsafe {
        assert_eq!(
            libc::openpty(&mut master, &mut slave, null_mut(), null_mut(), null_mut()),
            0
        );
        for fd in [master, slave] {
            assert_eq!(libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC), 0);
        }
        (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave))
    }
}
fn events(label: &str, fd: &impl AsRawFd) -> i16 {
    let mut p = libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLOUT,
        revents: 0,
    };
    // SAFETY: p is a writable pollfd for a live descriptor.
    assert!(unsafe { libc::poll(&mut p, 1, 0) } >= 0);
    eprintln!("{label} POLLOUT -> {:#x}", p.revents);
    p.revents & (libc::POLLERR | libc::POLLHUP)
}
#[test]
fn socket_and_terminal() {
    let (a, b) = UnixStream::pair().unwrap();
    for (reader, writer) in [(OwnedFd::from(a), OwnedFd::from(b)), tty()] {
        let h = Home::new();
        let job = h
            .cmd()
            .env("BOCK_TEST_LEASE_MS", "30000")
            .args(["run", "--", "sh", "-c", "echo $$ >ready; exec sleep 10"])
            .stdout(writer)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let pid = h.pid("ready");
        drop(reader);
        let start = Instant::now();
        let o = job.wait_with_output().unwrap();
        assert_eq!(o.status.code(), Some(143), "{o:?}");
        assert!(start.elapsed() < Duration::from_secs(5) && h.empty() && !live(pid));
    }
}
#[test]
fn valid_readers() {
    let h = Home::new();
    let (a, b) = UnixStream::pair().unwrap();
    a.shutdown(Shutdown::Write).unwrap();
    for writer in [
        Stdio::from(OwnedFd::from(b)),
        Stdio::null(),
        File::create(h.root.join("out")).unwrap().into(),
    ] {
        let (r, w) = io::pipe().unwrap();
        drop(r);
        let (stdin, other) = io::pipe().unwrap();
        drop(other);
        let o = h
            .cmd()
            .args(["run", "--", "sh", "-c", "sleep .2; echo ok"])
            .stdin(stdin)
            .stderr(w)
            .stdout(writer)
            .output()
            .unwrap();
        assert!(o.status.success(), "{o:?}");
    }
    assert_eq!(std::fs::read(h.root.join("out")).unwrap(), b"ok\n");
}
#[test]
fn sleeping_reader() {
    let h = Home::new();
    let (mut r, w) = io::pipe().unwrap();
    let child = h
        .cmd()
        .args([
            "run",
            "--",
            "sh",
            "-c",
            "dd if=/dev/zero bs=1048576 count=2 2>/dev/null; echo $$ >ready; sleep .5",
        ])
        .stdout(w.try_clone().unwrap())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    h.pid("ready");
    let mut p = libc::pollfd {
        fd: w.as_raw_fd(),
        events: libc::POLLOUT,
        revents: 0,
    };
    // SAFETY: a single writable pollfd for the pipe, still open.
    until(|| unsafe { libc::poll(&mut p, 1, 0) == 0 });
    std::thread::sleep(Duration::from_millis(250));
    drop(w);
    let mut bytes = Vec::new();
    r.read_to_end(&mut bytes).unwrap();
    assert!(child.wait_with_output().unwrap().status.success());
    assert_eq!(bytes.len(), 2097152);
}
#[test]
fn poll_observations() {
    let h = Home::new();
    let (r, w) = io::pipe().unwrap();
    events("pipe", &w);
    drop(r);
    events("pipe closed", &w);
    let (r, w) = UnixStream::pair().unwrap();
    r.shutdown(Shutdown::Write).unwrap();
    events("socket half", &w);
    drop(r);
    events("socket closed", &w);
    let (r, w) = tty();
    events("tty", &w);
    drop(r);
    events("tty closed", &w);
    events("null", &File::create("/dev/null").unwrap());
    events("file", &File::create(h.root.join("out")).unwrap());
}
