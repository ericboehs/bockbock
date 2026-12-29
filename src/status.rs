use crate::{
    Result, process,
    store::{self, Outcome, Store},
};
use serde_json::json;
use std::io::Write;

pub fn cancel(s: &Store, id: &str) -> Result<Outcome> {
    let _l = s.look()?;
    if s.dir(id).try_exists()? {
        if store::read(&s.dir(id).join("result.json"))?.is_some() {
            return Ok(Outcome::new(0, &format!("{id} already over")));
        }

        store::file(&s.dir(id).join("cancel"))?;
        return Ok(Outcome::new(0, "cancel requested"));
    }
    Err("unknown job".into())
}

pub fn show(s: &Store, json: bool, out: &mut impl Write) -> Result<()> {
    let (q, held, room, things) = {
        let l = s.look()?;
        let week = s.room()?;
        (l.q, l.held, week.current()?, week.things)
    };
    let line = q.waiting(room, &things);
    let mut totals = json!({});
    for (n, count) in &things {
        totals[n] = json!({"gives":count,"used":0});
    }
    for n in q.running().flat_map(|j| j.uses.keys()) {
        let used = totals[n]["used"].as_u64().unwrap_or(0);
        totals[n] = json!({"gives":things.get(n).copied().unwrap_or(0),"used":used+1});
    }
    let mut running = vec![];
    let mut waiting = vec![];
    let used = q.used();

    if !json {
        writeln!(
            out,
            "{} of {} processors, {} of {} GB in use\n",
            used.cpu, room.cpu, used.mem_gb, room.mem_gb
        )?;
        for (n, v) in totals.as_object().unwrap() {
            writeln!(out, "{n}: {} of {} in use", v["used"], v["gives"])?;
        }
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
            let busy = q.busy(j, room, &things).is_some();
            let why = if i == 0 || busy {
                q.blocked(j, room, &things)
                    .unwrap_or_else(|| "ready".into())
            } else {
                format!("waits for {}: {}", line[0].project, line[0].what)
            };
            let why = why.replace(char::is_control, " ");
            value["place"] = json!(i + 1);
            value["why"] = json!(why);
            waiting.push(value);
            (
                if i == 0 && !busy { "NEXT" } else { "WAITS" },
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
            let mut detail = detail;
            for (n, v) in &j.uses {
                if let Some(v) = v {
                    detail.push_str(&format!(" {n} #{v}"));
                }
            }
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
            json!({"things":totals,"version":1,"has":process::capacity(),"gives":room,"used":used,"running":running,"waiting":waiting})
        )?
    }
    Ok(())
}
