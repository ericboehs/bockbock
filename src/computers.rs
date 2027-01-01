use crate::{Result, Store, process, store, wire};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::{File, TryLockError},
    io::{self, Read, Write},
    path::Path,
    thread,
    time::Duration,
};

#[derive(Deserialize, Serialize)]
struct Computer {
    name: String,
}

#[derive(Serialize)]
struct List {
    version: u8,
    computers: Vec<Computer>,
}

const LIMIT: usize = 64 * 1024;

// Held only to read and replace the list, so a job never waits for the queue's lock here.
fn lock(home: &Path) -> Result<File> {
    let file = store::file(&home.join("computers.lock"))?;
    for _ in 0..50 {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) => thread::sleep(Duration::from_millis(10)),
            Err(e) => return Err(e.into()),
        }
    }
    Err("computers.lock is busy".into())
}

fn read(path: &Path) -> Result<Vec<Computer>> {
    let Some(file) = store::open(path, false)? else {
        return Ok(vec![]);
    };
    let mut bytes = vec![];
    file.take(LIMIT as u64 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > LIMIT {
        return Err("computers.json: too large".into());
    }
    let computers: Vec<Computer> =
        serde_json::from_slice(&bytes).map_err(|e| format!("computers.json: {e}"))?;
    let mut seen = HashSet::new();
    for c in &computers {
        if wire::check_host(&c.name).is_err() || !seen.insert(&c.name) {
            return Err("computers.json: invalid or repeated computer name".into());
        }
    }
    Ok(computers)
}

fn save(path: &Path, computers: &[Computer]) -> Result<()> {
    if serde_json::to_vec(computers)?.len() > LIMIT {
        return Err("computers.json would be too large".into());
    }
    store::save(path, &computers)
}

pub fn show(json: bool) -> Result<()> {
    let computers = match Store::existing_home()? {
        Some(home) => read(&home.join("computers.json"))?,
        None => vec![],
    };
    let mut out = io::stdout().lock();
    if json {
        let list = List {
            version: 1,
            computers,
        };
        serde_json::to_writer(&mut out, &list)?;
        writeln!(out)?;
    } else {
        for c in computers {
            writeln!(out, "{}", c.name)?;
        }
    }
    Ok(())
}

pub fn remove(host: &str) -> Result<()> {
    wire::check_host(host)?;
    let unknown = || format!("unknown computer {host}");
    let home = Store::existing_home()?.ok_or_else(unknown)?;
    let _lock = lock(&home)?;
    let path = home.join("computers.json");
    let mut computers = read(&path)?;
    let i = computers
        .iter()
        .position(|c| c.name == host)
        .ok_or_else(unknown)?;
    computers.remove(i);
    save(&path, &computers)
}

pub fn remember(host: &str) {
    let add = || -> Result<()> {
        let home = Store::existing_home()?.ok_or("missing state folder")?;
        let _lock = lock(&home)?;
        let path = home.join("computers.json");
        let mut computers = read(&path)?;
        if !computers.iter().any(|c| c.name == host) {
            computers.push(Computer { name: host.into() });
            save(&path, &computers)?;
        }
        Ok(())
    };
    if let Err(e) = add()
        && process::writable(2, Duration::ZERO)
    {
        let why = crate::clean(&e.to_string());
        let _ = writeln!(io::stderr(), "bock: cannot remember {host}: {why}");
    }
}
