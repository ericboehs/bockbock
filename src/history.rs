use crate::{
    Result,
    caller::valid_program,
    store::{self, Outcome, Store},
};
use serde::Deserialize;
use serde_json::json;
use std::{
    collections::BTreeMap,
    io::{Read, Seek, SeekFrom, Write},
};

#[derive(Deserialize)]
struct Job {
    // Bad metadata must not change the existing aggregates.
    #[serde(default)]
    id: serde_json::Value,
    #[serde(default)]
    label: serde_json::Value,
    #[serde(default)]
    program: serde_json::Value,
    project: String,
    what: String,
    cpu: u64,
    mem_gb: u64,
    since: u64,
}
#[derive(Deserialize)]
struct Line {
    job: Job,
    waited: u64,
    ran: u64,
    result: Outcome,
    end: Option<u64>,
}

fn outcome(r: &Outcome) -> &'static str {
    match (r.reason.as_str(), r.code) {
        ("command exited", 0) => "passed",
        ("command exited", _) => "failed",
        (_, 143) => "stopped",
        (_, 76) => "lost",
        _ => "failed",
    }
}

#[derive(serde::Serialize)]
struct Recent {
    id: String,
    project: String,
    what: String,
    end: u64,
    ran_s: u64,
    cpu: u64,
    mem_gb: u64,
    outcome: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    program: Option<String>,
}

fn median(v: &mut [u64]) -> u64 {
    v.sort_unstable();
    if v.is_empty() {
        0
    } else {
        v[(v.len() - 1) / 2].midpoint(v[v.len() / 2])
    }
}
fn tail(s: &Store) -> Result<Vec<u8>> {
    const LIMIT: u64 = 8 * 1024 * 1024;
    let mut bytes = vec![];
    if let Some(mut f) = store::open(&s.0.join("history.jsonl"), false)? {
        let start = f.metadata()?.len().saturating_sub(LIMIT);
        f.seek(SeekFrom::Start(start))?;
        f.take(LIMIT).read_to_end(&mut bytes)?;
        // The first line may be partial. Never parse a fragment as a job.
        if start > 0 {
            let n = bytes
                .iter()
                .position(|b| *b == b'\n')
                .map_or(bytes.len(), |i| i + 1);
            bytes.drain(..n);
        }
    }
    Ok(bytes)
}
fn lines(data: &[u8], now: u64) -> impl Iterator<Item = Line> {
    data.split(|b| *b == b'\n')
        .filter_map(|b| serde_json::from_slice::<Line>(b).ok())
        .filter(move |l| {
            let time = l.end.unwrap_or_else(|| l.job.since.saturating_add(l.ran));
            time <= now && now - time <= 14 * 86400
        })
}
pub fn medians(s: &Store, now: u64) -> Result<crate::queue::Times> {
    let mut groups = BTreeMap::new();
    for l in lines(&tail(s)?, now) {
        if l.result.reason == "command exited" {
            groups
                .entry((l.job.project, l.job.what))
                .or_insert_with(Vec::new)
                .push(l.ran);
        }
    }
    Ok(groups
        .into_iter()
        .filter(|(_, v)| v.len() >= 3)
        .map(|(k, mut v)| (k, median(&mut v)))
        .collect())
}
pub fn show(s: &Store, json: bool, out: &mut impl Write) -> Result<()> {
    let mut groups = BTreeMap::new();
    let mut recent = Vec::<Recent>::new();
    let now = store::now();
    for Line {
        job,
        waited,
        ran,
        result,
        end,
    } in lines(&tail(s)?, now)
    {
        let clean = |s: &str| s.replace(char::is_control, " ");
        let project = clean(&job.project);
        let what = clean(&job.what);
        if json
            && let Some(end) = end
            && let Some(id) = job.id.as_str().filter(|id| store::valid(id))
        {
            // Insert before ties: the later line wins.
            let i = recent.partition_point(|r| r.end > end);
            if i < 50 {
                recent.insert(
                    i,
                    Recent {
                        id: id.to_owned(),
                        project: project.clone(),
                        what: what.clone(),
                        end,
                        ran_s: ran,
                        cpu: job.cpu,
                        mem_gb: job.mem_gb,
                        outcome: outcome(&result),
                        program: job.program.as_str().filter(|s| valid_program(s)).map(clean),
                        label: job.label.as_str().filter(|s| !s.is_empty()).map(clean),
                    },
                );
                recent.truncate(50);
            }
        }
        groups
            .entry((project, what))
            .or_insert_with(Vec::new)
            .push((job.cpu, job.mem_gb, waited, ran, result));
    }
    let mut jobs = vec![];
    let mut rows = vec![];
    let mut widths = [0; 6];
    for ((project, what), group) in groups {
        let (mut waits, mut times) = (vec![], vec![]);
        let mut failed = 0;
        let mut stopped = 0;
        let mut peak = [None::<f64>; 2];
        for (_, _, waited, ran, r) in &group {
            waits.push(*waited);
            if r.reason == "command exited" {
                times.push(*ran);
                failed += usize::from(r.code != 0);
            } else if matches!(r.code, 126 | 127) && r.reason.starts_with("can't start ") {
                failed += 1;
            } else {
                stopped += 1;
            }
            for (p, v) in peak.iter_mut().zip([r.used_cpu, r.used_mem_gb]) {
                if let Some(n) = v.filter(|n| *n >= 0. && *n <= u64::MAX as f64) {
                    *p = Some(n.max(p.unwrap_or_default()))
                }
            }
        }
        let runs = group.len();

        let (cpu, mem_gb, ..) = group.last().unwrap();
        let wait = median(&mut waits);
        let max = waits[runs - 1];
        let ran = median(&mut times);
        let mut row = json!({"project":project,"what":what,"runs":runs,"failed":failed,"stopped":stopped,"waited_s":wait,"waited_max_s":max,"ran_s":ran,"cpu":cpu,"mem_gb":mem_gb});
        let mut used = [String::from("-"), String::from("-")];
        for ((key, value), label) in ["used_cpu", "used_mem_gb"]
            .into_iter()
            .zip(peak)
            .zip(&mut used)
        {
            if let Some(v) = value {
                let n = (v * 10.).round() / 10.;
                row[key] = json!(n);
                *label = format!("{n:.1}");
            }
        }
        if json {
            jobs.push(row)
        } else {
            let reason = if stopped == 0 {
                String::new()
            } else {
                format!(", {stopped} stopped")
            };
            let [c, m] = used;
            let columns = [
                project,
                what,
                format!("{runs} runs, {failed} failed{reason}"),
                format!("waits {}, at most {}", age(wait), age(max)),
                format!("runs {}", age(ran)),
                format!("asked {cpu} cpu {mem_gb} GB"),
            ];
            for (i, (width, col)) in widths.iter_mut().zip(&columns).enumerate() {
                let n = col.chars().count();
                if i >= 2 || n <= 40 {
                    *width = (*width).max(n);
                }
            }
            rows.push((columns, format!("used {c} cpu {m} GB")));
        }
    }
    if json {
        writeln!(out, "{}", json!({"version":1,"jobs":jobs,"recent":recent}))?;
    }
    for (cols, used) in rows {
        for (i, (col, width)) in cols.iter().zip(widths).enumerate() {
            write!(out, "{col:width$}   {}", if i < 2 { " " } else { "" })?;
        }
        writeln!(out, "{used}")?;
    }
    Ok(())
}
pub fn age(seconds: u64) -> String {
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 3600 {
        format!("{}m {}s", seconds / 60, seconds % 60)
    } else {
        format!("{}h {}m", seconds / 3600, seconds / 60 % 60)
    }
}
