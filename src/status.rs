use crate::{
    Result, process,
    store::{self, Outcome, Store},
};
use serde_json::json;
use std::{io::Write, time::Duration};

pub fn missing(id: &str) -> String {
    format!("no job {id} here (finished jobs are kept a day); bock status lists the jobs")
}
pub fn cancel(s: &Store, id: &str) -> Result<Outcome> {
    let _l = s.look()?;
    if s.dir(id).try_exists()? {
        if store::read(&s.dir(id).join("result.json"))?.is_some() {
            return Ok(Outcome::new(0, &format!("{id} already over")));
        }

        store::file(&s.dir(id).join("cancel"))?;
        return Ok(Outcome::new(0, "cancel requested"));
    }
    Err(missing(id).into())
}

#[derive(serde::Serialize, serde::Deserialize, Clone)]
pub enum Query {
    Status(bool),
    History(bool),
    Output(String, usize, bool),
    Pause(u64),
    Resume,
    Forget(String),
}
const MAX: usize = 262144;
pub fn output(args: &[&str]) -> Result<Query> {
    let (mut json, mut tail, mut id) = (false, None, "");
    let mut args = args.iter().copied();
    while let Some(arg) = args.next() {
        match arg {
            "--json" if !json => json = true,
            "--tail" if tail.is_none() => {
                let value = args.next().ok_or("--tail: expected a number of bytes")?;
                let n = value
                    .parse::<usize>()
                    .map_err(|_| format!("--tail {value}: expected a number of bytes"))?;
                if n > MAX {
                    return Err("tail exceeds 262144 bytes".into());
                }
                tail = Some(n);
            }
            _ if id.is_empty() && store::valid(arg) => id = arg,
            _ => return Err("invalid output option or job number".into()),
        }
    }
    if id.is_empty() {
        return Err("missing job number".into());
    }
    Ok(Query::Output(id.into(), tail.unwrap_or(65536), json))
}

fn tail(mut f: std::fs::File, n: usize) -> Result<(String, bool)> {
    use std::io::{Read, Seek, SeekFrom};
    let size = f.metadata()?.len();
    let offset = size.saturating_sub(n as u64 + 1);
    let mut bytes = vec![0; (size - offset) as usize];
    f.seek(SeekFrom::Start(offset))?;
    f.read_exact(&mut bytes)?;
    let cut = bytes.len() > n;
    let mut text = bytes.as_slice();
    if cut {
        let prev = text[0];
        text = &text[1..];
        if prev != b'\n' {
            if let Some(i) = text.iter().position(|b| *b == b'\n')
                && i + 1 < text.len()
            {
                text = &text[i + 1..];
            } else if prev >= 0x80 {
                // Skip only a possible fragment of the first character.
                let skip = text
                    .iter()
                    .take(3)
                    .take_while(|b| **b & 0xc0 == 0x80)
                    .count();
                text = &text[skip..];
            }
        }
    }
    Ok((String::from_utf8_lossy(text).into_owned(), cut))
}

fn peek(id: &str, n: usize) -> Result<(&'static str, String, bool)> {
    let gone = ("gone", String::new(), false);
    if !store::valid(id) || n > MAX {
        return Err("invalid output request".into());
    }
    let Some(s) = Store::existing()? else {
        return Ok(gone);
    };
    let dir = s.dir(id);
    let l = s.look_existing()?;
    if dir
        .symlink_metadata()
        .is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
    {
        return Ok(gone);
    }
    let result = store::open(&dir.join("result.json"), false)?;
    let state = if result.is_some() {
        "finished"
    } else if l.q.running().any(|j| j.id == id) {
        "running"
    } else {
        "waiting"
    };
    drop(l);
    let file = store::open(&dir.join("output"), false);
    if !dir.try_exists()? {
        return Ok(gone);
    }
    if let Some(f) = file? {
        let (text, cut) = tail(f, n)?;
        return Ok((state, text, cut));
    }
    if let Some(r) = result
        && serde_json::from_reader::<_, serde_json::Value>(r)?["printed"] == true
    {
        return Ok(gone);
    }
    Ok((state, String::new(), false))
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
    pub fn show(self, out: &mut impl Write) -> Result<Option<Outcome>> {
        if let Self::Output(id, n, json) = self {
            let (state, output, cut) = peek(&id, n)?;
            if json {
                writeln!(
                    out,
                    "{}",
                    json!({"version":1,"id":id,"state":state,"output":output,"cut":cut})
                )?;
            } else {
                out.write_all(output.as_bytes())?;
            }
            return Ok(None);
        }
        let s = &Store::open()?;
        let path = s.0.join("pause.json");
        let l = s.look()?;
        let mut sync = Ok(());
        let msg = match self {
            Self::Output(..) => unreachable!(),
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
    let (q, held, now, room, week, pause) = {
        let locked = l;
        let week = s.room()?;
        let (now, room, pause) = s.snapshot(&week, store::wall())?;
        (locked.q, locked.held, now, room, week, pause)
    };
    let outside =
        crate::outside::Probe::default().read(&week.outside, room, &crate::outside::groups(&q));
    let things = &week.things;
    let line = q.waiting(room, things);
    let guesses = if json
        && outside.work.is_empty()
        && outside.warnings.is_empty()
        && !line.is_empty()
        && pause == Ok(None)
        && let Ok(times) = crate::history::medians(s, now.as_secs())
    {
        let t = now.as_secs();
        q.starts(t, week.change(t, room), room, things, &held, &times)
    } else {
        Default::default()
    };
    let mut totals = json!({});
    for (n, count) in things {
        totals[n] = json!({"gives":count,"used":0});
    }
    for n in q.running().flat_map(|j| j.uses.keys()) {
        let used = totals[n]["used"].as_u64().unwrap_or(0);
        totals[n] = json!({"gives":things.get(n).copied().unwrap_or(0),"used":used+1});
    }
    let mut running = vec![];
    let mut waiting = vec![];
    let used = q.used();
    let total = used.plus(outside.used);

    if !json {
        writeln!(
            out,
            "{} of {} processors, {} of {} GB in use\n",
            total.cpu, room.cpu, total.mem_gb, room.mem_gb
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
        for work in &outside.work {
            writeln!(
                out,
                "outside  {}  {} cpu  {} GB",
                work.name, work.needs.cpu, work.needs.mem_gb
            )?;
        }
        for warning in &outside.warnings {
            writeln!(out, "outside  {warning}")?;
        }
        if q.jobs.is_empty() && outside.work.is_empty() {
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
    let clean = |s: &str| crate::display_name(s, json);
    for j in q.running().chain(line.iter().copied()) {
        let mut row = j.clone();
        row.project = clean(&row.project);
        row.what = clean(&row.what);
        let mut value = json!(row);
        let seconds = now.as_secs().saturating_sub(j.since);
        let age = crate::history::age(seconds);
        let (label, detail) = if let Some(i) = line.iter().position(|w| w.id == j.id) {
            let busy = q.busy(j, room, things).is_some();
            let why = if !busy && pause != Ok(None) {
                "paused".into()
            } else if i == 0 || busy {
                q.blocked_with(j, room, things, outside.used)
                    .unwrap_or_else(|| "ready".into())
            } else {
                format!("waits for {}: {}", line[0].project, line[0].what)
            };
            let why = clean(&why);
            if let Some(t) = guesses.get(&j.id) {
                value["starts_in_s"] = json!(t);
            }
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
                    format!("group {group} still exists; check ps -g {group} before stopping it"),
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
        if !week.outside.is_empty() {
            data["outside"] = json!(outside.work);
            data["available"] = json!(room.remaining(total));
            data["outside_warnings"] = json!(outside.warnings);
        }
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
