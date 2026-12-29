use crate::{
    Result, process,
    store::{self, Outcome, Store},
};
use serde_json::json;
use std::{io::Write, time::Duration};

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

#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub enum Query {
    Status(bool),
    History(bool),
    Pause(u64),
    Resume,
    Forget(String),
}
const BAD: &str = "unreadable pause.json";
type Pause = std::result::Result<Option<Duration>, &'static str>;
impl Store {
    pub fn snapshot(
        &self,
        week: &crate::hours::Week,
        now: Duration,
    ) -> Result<(Duration, crate::queue::Room, Pause)> {
        Ok((now, week.at_time(now.as_secs())?, self.paused(now)))
    }
    fn paused(&self, now: Duration) -> Pause {
        let Some(b) = store::read(&self.0.join("pause.json")).map_err(|_| BAD)? else {
            return Ok(None);
        };
        let end: Duration = serde_json::from_slice(&b)
            .or_else(|_| serde_json::from_slice(&b).map(Duration::from_secs))
            .map_err(|_| BAD)?;
        Ok((now < end && end - now <= Duration::from_secs(86400)).then_some(end))
    }
}
impl Query {
    pub fn show(self, s: &Store, out: &mut impl Write) -> Result<Option<Outcome>> {
        let path = s.0.join("pause.json");
        let l = s.look()?;
        let mut sync = Ok(());
        let msg = match self {
            Self::Forget(_) => return Err("forget requires --on".into()),
            Self::History(json) => {
                drop(l);
                return crate::history::show(s, json, out).map(|_| None);
            }
            Self::Status(json) => return show(l, s, json, out).map(|_| None),
            Self::Pause(d @ 1..=86400) => {
                let end = store::wall() + Duration::from_secs(d);
                sync = store::replace(&path, &end)?;
                format!(
                    "Paused for {}; {} still running",
                    crate::history::age(d),
                    l.q.running().count()
                )
            }
            Self::Pause(_) => return Err("pause must be between 1s and 24h".into()),
            Self::Resume => {
                let bad = s.paused(store::wall()).is_err();
                match std::fs::remove_file(path) {
                    Ok(()) => sync = std::fs::File::open(&s.0).and_then(|d| d.sync_all()),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
                    Err(e) => return Err(e.into()),
                }
                if bad {
                    format!("Resumed; removed {BAD}")
                } else {
                    "Resumed".into()
                }
            }
        };
        drop(l);
        Ok(sync.and_then(|_| writeln!(out, "{msg}")).err().map(|e| {
            Outcome::new(
                76,
                &format!("{e}; may have taken effect; look at bock status"),
            )
        }))
    }
}
fn show(l: store::Locked<'_>, s: &Store, json: bool, out: &mut impl Write) -> Result<()> {
    let (q, held, now, room, things, pause) = {
        let locked = l;
        let week = s.room()?;
        let (now, room, pause) = s.snapshot(&week, store::wall())?;
        (locked.q, locked.held, now, room, week.things, pause)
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
        match pause {
            Ok(Some(end)) => writeln!(
                out,
                "Paused for another {}",
                crate::history::age((end - now).as_secs_f64().ceil() as u64)
            )?,
            Err(e) => writeln!(out, "Paused: {e}")?,
            _ => (),
        }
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
        let seconds = now.as_secs().saturating_sub(j.since);
        let age = crate::history::age(seconds);
        let (label, detail) = if let Some(i) = line.iter().position(|w| w.id == j.id) {
            let busy = q.busy(j, room, &things).is_some();
            let why = if !busy && pause != Ok(None) {
                "paused".into()
            } else if i == 0 || busy {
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
        let mut data = json!({"things":totals,"version":1,"has":process::capacity(),"gives":room,"used":used,"running":running,"waiting":waiting});
        match pause {
            Ok(Some(end)) => {
                data["paused_until"] = json!(end.as_secs() + u64::from(end.subsec_nanos() != 0))
            }
            Err(e) => {
                data["paused_until"] = json!(null);
                data["pause_error"] = json!(e)
            }
            _ => (),
        }
        writeln!(out, "{data}")?
    }
    Ok(())
}
