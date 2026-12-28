use crate::{
    Result, process,
    store::{self, Store},
};
use serde_json::json;
use std::io::{self, Write};

pub fn cancel(s: &Store, id: &str) -> Result<()> {
    let l = s.look()?;
    let mut found = l.q.jobs.iter().filter(|e| e.job.id.starts_with(id));
    let e = found.next().ok_or("unknown job")?;
    if found.next().is_some() {
        return Err("ambiguous job number".into());
    }
    store::file(&s.dir(&e.job.id).join("cancel"))?;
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
    let mut out = io::stdout().lock();
    if json {
        writeln!(
            out,
            "{}",
            json!({"version":1,"has":has,"gives":room,"used":used,"running":running,"waiting":waiting})
        )?;
    } else {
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
