use crate::{
    Result, process,
    store::{self, Store},
};
use serde_json::json;
use std::io::{self, Write};

pub fn cancel(s: &Store, id: &str) -> Result<()> {
    let l = s.look()?;
    let mut found = None;
    for item in std::fs::read_dir(s.0.join("jobs"))? {
        let item = item?;
        let name = item.file_name().to_string_lossy().into_owned();
        if store::valid(&name)
            && name.starts_with(id)
            && item.file_type()?.is_dir()
            && found.replace(name).is_some()
        {
            return Err("ambiguous job number".into());
        }
    }
    let name = found.ok_or("unknown job")?;
    if l.q.jobs.iter().any(|e| e.job.id == name) {
        store::file(&s.dir(&name).join("cancel"))?;
    }
    Ok(())
}

pub fn show(s: &Store, json: bool) -> Result<()> {
    let room = s.room()?;
    let q = s.look()?.q;
    let line = q.waiting();
    let waiting: Vec<_> = line
        .iter()
        .enumerate()
        .map(|(i, j)| {
            let why = if i == 0 {
                q.blocked(j, room).unwrap_or_else(|| "ready".into())
            } else {
                format!("waits for {}: {}", line[0].project, line[0].what)
            };
            let mut value = json!(j);
            value["place"] = json!(i + 1);
            value["why"] = json!(why);
            value
        })
        .collect();
    let running: Vec<_> = q.running().collect();
    let used = q.used();
    let has = process::capacity();
    if json {
        let mut out = io::stdout().lock();
        writeln!(
            out,
            "{}",
            json!({"version":1,"has":has,"gives":room,"used":used,"running":running,"waiting":waiting})
        )?;
    } else {
        let mut out = io::stderr().lock();
        writeln!(
            out,
            "bock: using {}/{} processors, {}/{} GB",
            used.cpu, room.cpu, used.mem_gb, room.mem_gb
        )?;
        for j in running {
            writeln!(
                out,
                "bock: running {} {}: {} ({} processors, {} GB)",
                j.id, j.project, j.what, j.needs.cpu, j.needs.mem_gb
            )?
        }
        for (j, w) in line.iter().zip(waiting) {
            writeln!(
                out,
                "bock: waiting {} {}: {} — {}",
                j.id,
                j.project,
                j.what,
                w["why"].as_str().unwrap()
            )?
        }
    }
    Ok(())
}
