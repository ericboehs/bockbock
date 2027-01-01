use crate::{Result, Store, process, store, wire};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashSet,
    fs::TryLockError,
    io::{self, Write},
    path::Path,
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

fn read(path: &Path) -> Result<Vec<Computer>> {
    let Some(file) = store::open(path, false)? else {
        return Ok(vec![]);
    };
    let computers: Vec<Computer> = serde_json::from_reader(io::BufReader::new(file))
        .map_err(|e| format!("computers.json: {e}"))?;
    let mut seen = HashSet::new();
    for c in &computers {
        if wire::check_host(&c.name).is_err() || !seen.insert(&c.name) {
            return Err("computers.json: invalid or repeated computer name".into());
        }
    }
    Ok(computers)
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
    let lock = store::file(&home.join("lock"))?;
    lock.lock()?;
    let path = home.join("computers.json");
    let mut computers = read(&path)?;
    let i = computers
        .iter()
        .position(|c| c.name == host)
        .ok_or_else(unknown)?;
    computers.remove(i);
    store::save(&path, &computers)
}

pub enum Lock {
    Try,
    Wait,
    Held,
}

pub fn remember(host: &str, mode: Lock) -> bool {
    let save = || -> Result<bool> {
        let home = Store::existing_home()?.ok_or("missing state folder")?;
        let lock;
        if !matches!(mode, Lock::Held) {
            lock = store::file(&home.join("lock"))?;
            if matches!(mode, Lock::Wait) {
                lock.lock()?;
            } else {
                match lock.try_lock() {
                    Ok(()) => (),
                    Err(TryLockError::WouldBlock) => return Ok(false),
                    Err(e) => return Err(e.into()),
                }
            }
        }
        let path = home.join("computers.json");
        let mut computers = read(&path)?;
        if !computers.iter().any(|c| c.name == host) {
            computers.push(Computer { name: host.into() });
            store::save(&path, &computers)?;
        }
        Ok(true)
    };
    save().unwrap_or_else(|e| {
        if process::writable(2, Duration::ZERO) {
            let why = crate::clean(&e.to_string());
            let _ = writeln!(io::stderr(), "bock: cannot remember {host}: {why}");
        }
        true
    })
}
