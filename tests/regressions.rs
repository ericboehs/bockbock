mod common;
use common::*;
use std::fs;

#[cfg(target_os = "linux")]
#[test]
fn cancel_while_keeper_waits_for_lock() {
    let h = Home::new();
    let _holder = h.spawn("holder", &["--alone"], "echo $$ > ready; exec sleep 60");
    h.pid("ready");
    let mut waiting = h.spawn("waiting", &["--cpu", "4"], "touch ran");
    let job = h.find("waiting");
    let path = h.state.join("lock");
    let lock = fs::File::open(&path).unwrap();
    lock.lock().unwrap();
    // An open descriptor while we own the lock puts the keeper inside look().
    let fds = format!("/proc/{}/fd", job["keeper"]);
    until(|| {
        fs::read_dir(&fds).unwrap().flatten().any(|fd| {
            fs::read_link(fd.path()).is_ok_and(|target| target == path)
        })
    });
    let dir = h.state.join("jobs").join(job["id"].as_str().unwrap());
    write(&dir.join("cancel"), "");
    // Without a fresh check this turn would reject the job with 2 instead.
    h.room(2, 8);
    drop(lock);
    waiting.end(143);
    assert!(!h.root.join("ran").exists());
}
