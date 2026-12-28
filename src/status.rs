use crate::{
    Result, process,
    store::{self, Outcome, Store},
};
use serde_json::json;
use std::io::Write;

pub fn cancel(s: &Store, id: &str) -> Result<Outcome> {
    let l = s.look()?;
    let mut active = l.q.jobs.iter().filter(|e| e.job.id.starts_with(id));
    if let Some(e) = active.next() {
        if active.next().is_some() {
            return Err("ambiguous job number".into());
        }
        store::file(&s.dir(&e.job.id).join("cancel"))?;
        return Ok(Outcome::new(0, "cancel requested"));
    }
    let mut found = None;
    for item in std::fs::read_dir(s.0.join("jobs"))? {
        let item = item?;
        let name = item.file_name().to_string_lossy().into_owned();
        if store::valid(&name)
            && name.starts_with(id)
            && store::read(&item.path().join("result.json"))?.is_some()
            && found.replace(name).is_some()
        {
            return Err("ambiguous job number".into());
        }
    }
    drop(l);
    Ok(Outcome::new(
        0,
        &format!("{} already over", found.ok_or("unknown job")?),
    ))
}

pub fn show(s: &Store, json: bool, out: &mut impl Write) -> Result<()> {
    let room = s.room()?;
    let (q, held) = {
        let l = s.look()?;
        (l.q, l.held)
    };
    let line = q.waiting();
    let mut running = vec![];
    let mut waiting = vec![];
    let used = q.used();

    if !json {
        writeln!(
            out,
            "{} of {} processors, {} of {} GB in use\n",
            used.cpu, room.cpu, used.mem_gb, room.mem_gb
        )?;
        if q.jobs.is_empty() {
            writeln!(out, "Nothing runs, nothing waits.")?
        }
    }
    let project = q
        .jobs
        .iter()
        .map(|e| e.job.project.chars().count())
        .max()
        .unwrap_or(0);
    let what = q
        .jobs
        .iter()
        .map(|e| e.job.what.chars().count())
        .max()
        .unwrap_or(0);
    for j in q.running().chain(line.iter().copied()) {
        let mut row = j.clone();
        row.project = row.project.replace(char::is_control, " ");
        row.what = row.what.replace(char::is_control, " ");
        let mut value = json!(row);
        let seconds = store::now().saturating_sub(j.since);
        let age = if seconds < 60 {
            format!("{seconds}s")
        } else {
            format!("{}m {}s", seconds / 60, seconds % 60)
        };
        let (label, detail) = if let Some(i) = line.iter().position(|w| w.id == j.id) {
            let why = if i == 0 {
                q.blocked(j, room).unwrap_or_else(|| "ready".into())
            } else {
                format!("waits for {}: {}", line[0].project, line[0].what)
            };
            let why = why.replace(char::is_control, " ");
            value["place"] = json!(i + 1);
            value["why"] = json!(why);
            waiting.push(value);
            (
                if i == 0 { "NEXT" } else { "WAITS" },
                format!("waits {age}: {why}"),
            )
        } else {
            let row = if let Some(group) = held.get(&j.id) {
                value["held"] = json!(true);
                value["group"] = json!(group);
                (
                    "HELD",
                    format!("group {group} still exists; cannot identify a member"),
                )
            } else {
                ("RUNS", age)
            };
            running.push(value);
            row
        };
        if !json {
            writeln!(
                out,
                "{label:5}  {}  {:project$}  {:what$}  {:3} cpu  {:3} GB   {detail}",
                j.id, row.project, row.what, j.needs.cpu, j.needs.mem_gb
            )?
        }
    }
    if json {
        writeln!(
            out,
            "{}",
            json!({"version":1,"has":process::capacity(),"gives":room,"used":used,"running":running,"waiting":waiting})
        )?
    }
    Ok(())
}
