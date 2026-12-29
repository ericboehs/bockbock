use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Default, Serialize, Deserialize, Debug, PartialEq)]
pub struct Room {
    pub cpu: u64,
    pub mem_gb: u64,
}

impl Room {
    pub fn fits(self, room: Self) -> bool {
        self.cpu <= room.cpu && self.mem_gb <= room.mem_gb
    }

    fn remaining(self, used: Self) -> Self {
        Self {
            cpu: self.cpu.saturating_sub(used.cpu),
            mem_gb: self.mem_gb.saturating_sub(used.mem_gb),
        }
    }
}

#[derive(Default, Clone, Copy, Serialize, Deserialize, PartialOrd, Ord, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Priority {
    Now,
    #[default]
    Normal,
    Night,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Job {
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub uses: BTreeMap<String, Option<u64>>,
    pub id: String,
    pub project: String,
    pub what: String,
    #[serde(flatten)]
    pub needs: Room,
    pub alone: bool,
    pub priority: Priority,
    pub since: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warm: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Copy)]
pub struct Identity {
    pub pid: i32,
    pub start: u64,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Entry {
    #[serde(flatten)]
    pub job: Job,
    pub arrival: u64,
    pub queued: u64,
    pub running: bool,
    pub boot: String,
    pub keeper: i32,
    pub guard: Option<Identity>,
    pub command: Option<Identity>,
}

#[derive(Serialize, Deserialize)]
pub struct Queue {
    pub version: u32,
    pub counter: u64,
    pub turns: BTreeMap<String, u64>,
    pub jobs: Vec<Entry>,
    #[serde(skip)]
    pub dead_waiters: std::collections::BTreeSet<String>,
}

pub type Things = BTreeMap<String, u64>;
pub fn thing(n: &str) -> bool {
    n.len() <= 30
        && n.starts_with(|c: char| c.is_ascii_lowercase())
        && n.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
        && !matches!(n, "job" | "cpu" | "mem_gb" | "home" | "ssh")
        && !n.starts_with("test_")
}
impl Job {
    pub fn command(&self, args: &[String]) -> std::process::Command {
        let mut c = std::process::Command::new(&args[0]);
        c.args(&args[1..]);
        for (k, _) in std::env::vars_os() {
            if let Some(n) = k.to_str().and_then(|k| k.strip_prefix("BOCK_"))
                && thing(&n.to_ascii_lowercase())
            {
                c.env_remove(k);
            }
        }
        for (n, number) in &self.uses {
            c.env(
                format!("BOCK_{}", n.to_ascii_uppercase()),
                number.unwrap().to_string(),
            );
        }
        c
    }
}
impl Queue {
    pub fn empty() -> Self {
        Self {
            version: 1,
            counter: 0,
            turns: BTreeMap::new(),
            jobs: vec![],
            dead_waiters: Default::default(),
        }
    }

    pub fn start(&mut self, index: usize, now: u64) {
        if let Some(name) = self.jobs[index].job.uses.keys().next().cloned() {
            let number =
                (1..).find(|n| !self.running().any(|j| j.uses.get(&name) == Some(&Some(*n))));
            self.jobs[index].job.uses.insert(name, number);
        }
        let entry = &mut self.jobs[index];
        entry.running = true;
        entry.job.since = now;
        self.counter += 1;
        self.turns.insert(entry.job.project.clone(), self.counter);
    }

    pub fn busy(&self, j: &Job, room: Room, things: &Things) -> Option<String> {
        if self.dead_waiters.contains(&j.id) {
            return Some("keeper lost, cannot save result".into());
        }
        let Room { cpu, mem_gb } = j.needs;
        if cpu > room.cpu {
            return Some(format!(
                "needs {cpu} processors, {} are given at this hour",
                room.cpu
            ));
        }
        if mem_gb > room.mem_gb {
            return Some(format!(
                "needs {mem_gb} GB, {} are given at this hour",
                room.mem_gb
            ));
        }
        if let Some(name) = j.uses.keys().next() {
            let count = things.get(name).copied().unwrap_or(0);
            let used = self
                .running()
                .filter(|r| r.uses.get(name).is_some_and(|n| *n <= Some(count)))
                .count() as u64;
            if used >= count {
                return Some(format!("needs a {name}, {used} of {count} are in use"));
            }
        }
        (j.warm.is_some() && self.running().any(|r| r.warm == j.warm))
            .then(|| "warm folder in use".into())
    }

    pub fn waiting(&self, room: Room, things: &Things) -> Vec<&Job> {
        let mut line: Vec<_> = self.jobs.iter().filter(|e| !e.running).collect();
        line.sort_by_key(|e| {
            (
                self.busy(&e.job, room, things).is_some(),
                e.job.priority,
                self.turns.get(&e.job.project),
                e.arrival,
            )
        });
        line.into_iter().map(|e| &e.job).collect()
    }

    pub fn running(&self) -> impl Iterator<Item = &Job> {
        self.jobs.iter().filter(|e| e.running).map(|e| &e.job)
    }

    pub fn used(&self) -> Room {
        self.running().fold(Room::default(), |sum, j| Room {
            cpu: sum.cpu + j.needs.cpu,
            mem_gb: sum.mem_gb + j.needs.mem_gb,
        })
    }

    pub fn blocked(&self, first: &Job, room: Room, things: &Things) -> Option<String> {
        if let Some(reason) = self.busy(first, room, things) {
            return Some(reason);
        }
        if first.alone && self.running().next().is_some() {
            return Some("runs alone, waits until nothing runs".into());
        }
        if let Some(j) = self.running().find(|j| j.alone) {
            return Some(format!("{}: {} runs alone", j.project, j.what));
        }
        let free = room.remaining(self.used());
        let Room { cpu, mem_gb } = first.needs;
        if cpu > free.cpu {
            Some(format!("needs {cpu} processors, {} are free", free.cpu))
        } else if mem_gb > free.mem_gb {
            Some(format!("needs {mem_gb} GB, {} are free", free.mem_gb))
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const FULL: Room = Room { cpu: 8, mem_gb: 8 };
    fn add(q: &mut Queue, project: &str, priority: Priority, cpu: u64) {
        q.counter += 1;
        q.jobs.push(Entry {
            job: Job {
                id: q.counter.to_string(),
                project: project.into(),
                what: "test".into(),
                needs: Room { cpu, mem_gb: 1 },
                priority,
                alone: false,
                since: 0,
                warm: None,
                label: None,
                uses: Default::default(),
            },
            arrival: q.counter,
            queued: 0,
            running: false,
            boot: String::new(),
            keeper: 1,
            guard: None,
            command: None,
        });
    }
    #[test]
    fn memory_and_exclusivity() {
        let mut q = Queue::empty();
        add(&mut q, "studio", Priority::Normal, 2);
        add(&mut q, "shop", Priority::Normal, 1);
        q.start(0, 0);
        let mut room = Room { cpu: 4, mem_gb: 1 };
        assert_eq!(
            q.blocked(q.waiting(FULL, &Things::new())[0], room, &Things::new())
                .unwrap(),
            "needs 1 GB, 0 are free"
        );
        room.mem_gb = 2;
        assert!(
            q.blocked(q.waiting(FULL, &Things::new())[0], room, &Things::new())
                .is_none()
        );
        q.jobs[1].job.alone = true;
        assert!(
            q.blocked(q.waiting(FULL, &Things::new())[0], room, &Things::new())
                .is_some()
        );
        q.jobs[1].job.alone = false;
        q.jobs[0].job.alone = true;
        assert!(
            q.blocked(q.waiting(FULL, &Things::new())[0], room, &Things::new())
                .is_some()
        );
        assert_eq!(room.remaining(Room { cpu: 8, mem_gb: 4 }), Room::default());
    }

    #[test]
    fn warm_folder_keeps_arrival() {
        let mut q = Queue::empty();
        for p in ["one", "one", "two", "one"] {
            add(&mut q, p, Priority::Normal, 1);
        }
        for i in [0, 1, 3] {
            q.jobs[i].job.warm = Some("one".into());
        }
        q.jobs[1].job.priority = Priority::Now;
        q.start(0, 0);
        assert_eq!(q.waiting(FULL, &Things::new())[0].id, "3");
        q.start(2, 0);
        assert!(
            q.blocked(
                q.waiting(FULL, &Things::new())[0],
                Room { cpu: 6, mem_gb: 6 },
                &Things::new()
            )
            .is_some()
        );
        q.jobs.remove(0);
        q.jobs[0].job.priority = Priority::Normal;
        assert_eq!(q.waiting(FULL, &Things::new())[0].id, "2");
    }
    #[test]
    fn things_keep_turns_and_priority() {
        use Priority::*;
        let mut q = Queue::empty();
        let things = Things::from([("phone".into(), 1)]);
        for (p, priority) in [
            ("shop", Normal),
            ("shop", Normal),
            ("studio", Normal),
            ("shop", Now),
        ] {
            add(&mut q, p, priority, 1);
            q.jobs
                .last_mut()
                .unwrap()
                .job
                .uses
                .insert("phone".into(), None);
        }
        q.start(0, 0);
        add(&mut q, "other", Night, 1);
        assert_eq!(q.waiting(FULL, &things)[0].id, "6");
        q.jobs.remove(0);
        assert_eq!(q.waiting(FULL, &things)[0].id, "4");
        q.jobs.remove(2);
        assert_eq!(q.waiting(FULL, &things)[0].id, "3");
    }
    #[test]
    fn turns_and_priority() {
        use Priority::*;
        let mut q = Queue::empty();
        add(&mut q, "shop", Normal, 1);
        q.start(0, 0);
        add(&mut q, "shop", Normal, 6);
        add(&mut q, "studio", Normal, 1);
        add(&mut q, "studio", Normal, 1);
        assert_eq!(q.waiting(FULL, &Things::new())[0].id, "4");
        q.start(2, 0);
        let line = q.waiting(FULL, &Things::new());
        assert_eq!(line[0].id, "3");
        let room = Room { cpu: 6, mem_gb: 8 };
        assert!(q.blocked(line[0], room, &Things::new()).is_some());
        assert!(q.blocked(line[1], room, &Things::new()).is_none());
        add(&mut q, "new", Night, 1);
        add(&mut q, "studio", Now, 1);
        assert!(q.waiting(FULL, &Things::new())[0].priority == Now);
        assert_eq!(
            q.waiting(FULL, &Things::new()).last().unwrap().project,
            "new"
        );
    }
}
