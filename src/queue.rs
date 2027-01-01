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

    pub fn plus(self, other: Self) -> Self {
        Self {
            cpu: self.cpu.saturating_add(other.cpu),
            mem_gb: self.mem_gb.saturating_add(other.mem_gb),
        }
    }

    pub fn remaining(self, used: Self) -> Self {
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub program: Option<String>,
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

pub type Times = BTreeMap<(String, String), u64>;
#[derive(Serialize, Deserialize, Clone)]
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

    pub fn enqueue(&mut self, entry: Entry) {
        self.turns
            .entry(entry.job.project.clone())
            .or_insert(entry.arrival);
        self.jobs.push(entry);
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
        if self.turns.len() > 100 {
            let active: std::collections::BTreeSet<_> =
                self.jobs.iter().map(|e| &e.job.project).collect();
            let mut idle: Vec<_> = self
                .turns
                .iter()
                .filter(|(p, _)| !active.contains(p))
                .map(|(p, t)| (*t, p.clone()))
                .collect();
            idle.sort_unstable();
            for (_, p) in idle.into_iter().rev().skip(100) {
                self.turns.remove(&p);
            }
        }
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
        line.sort_by_cached_key(|e| {
            (
                self.busy(&e.job, room, things).is_some(),
                e.job.priority,
                self.turns.get(&e.job.project),
                e.arrival,
            )
        });
        line.into_iter().map(|e| &e.job).collect()
    }

    pub fn starts(
        &self,
        now: u64,
        until: u64,
        room: Room,
        things: &Things,
        held: &BTreeMap<String, i32>,
        times: &Times,
    ) -> BTreeMap<String, u64> {
        let mut q = self.clone();
        let mut guesses = BTreeMap::new();
        let end = |j: &Job| {
            let ran = times.get(&(j.project.clone(), j.what.clone()))?;
            let t = j.since.checked_add(*ran)?;
            (t >= now && !held.contains_key(&j.id)).then_some(t)
        };
        let mut t = now;
        // One step per completion time; start everything ready at that time.
        while t < until {
            q.jobs.retain(|e| !e.running || end(&e.job) != Some(t));
            while let Some(&first) = q.waiting(room, things).first() {
                if q.counter == u64::MAX || q.blocked(first, room, things).is_some() {
                    break;
                }
                let i = q
                    .jobs
                    .iter()
                    .position(|e| std::ptr::eq(&e.job, first))
                    .unwrap();
                guesses.insert(first.id.clone(), t - now);
                q.start(i, t);
                if end(&q.jobs[i].job) == Some(t) {
                    q.jobs.remove(i);
                }
            }
            if let Some(next) = q.running().filter_map(end).min() {
                t = next;
            } else {
                break;
            }
        }
        guesses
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
        self.blocked_with(first, room, things, Room::default())
    }
    pub fn blocked_with(
        &self,
        first: &Job,
        room: Room,
        things: &Things,
        outside: Room,
    ) -> Option<String> {
        if let Some(reason) = self.busy(first, room, things) {
            return Some(reason);
        }
        if first.alone && (outside.cpu > 0 || self.running().next().is_some()) {
            return Some("runs alone, waits until nothing runs".into());
        }
        if let Some(j) = self.running().find(|j| j.alone) {
            return Some(format!("{}: {} runs alone", j.project, j.what));
        }
        let free = room.remaining(self.used()).remaining(outside);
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
    use std::time::Duration;
    const FULL: Room = Room { cpu: 8, mem_gb: 8 };
    fn add(q: &mut Queue, project: &str, priority: Priority, cpu: u64) {
        q.counter += 1;
        q.enqueue(Entry {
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
                program: None,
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
    fn outside_start_before_relock() {
        let mut q = Queue::empty();
        add(&mut q, "a", Priority::Normal, 5);
        add(&mut q, "b", Priority::Now, 2);
        let look = crate::outside::Look::new(&q, Duration::ZERO);
        q.start(1, 1);
        assert!(q.jobs[1].guard.is_none());
        assert!(!look.current(&q, Duration::from_millis(1)));
        let running = crate::outside::Look::new(&q, Duration::from_millis(1));
        q.jobs[1].guard = Some(Identity { pid: 42, start: 1 });
        assert!(running.current(&q, Duration::from_millis(2)));
        q.jobs.pop();
        assert!(!running.current(&q, Duration::from_millis(3)));
    }

    #[test]
    fn outside_quick_job_before_relock() {
        let mut q = Queue::empty();
        let look = crate::outside::Look::new(&q, Duration::ZERO);
        add(&mut q, "quick", Priority::Now, 2);
        assert!(look.current(&q, Duration::from_millis(1)));
        q.start(0, 1);
        q.jobs.pop();
        assert!(!look.current(&q, Duration::from_millis(2)));
    }

    #[test]
    fn outside_lock_delay() {
        let q = Queue::empty();
        let look = crate::outside::Look::new(&q, Duration::from_millis(500));
        assert!(look.current(&q, Duration::from_millis(2499)));
        assert!(!look.current(&q, Duration::from_millis(2500)));
    }

    #[test]
    fn start_table() {
        use Priority::*;
        let things = Things::from([("phone".into(), 1)]);
        let times = Times::from([
            (("a".into(), "test".into()), 10),
            (("b".into(), "test".into()), 4),
        ]);
        for (case, expected) in [
            ("free", vec![Some(0), Some(0), Some(0)]),
            ("turns", vec![Some(0), Some(14), Some(10)]),
            ("now", vec![Some(10), Some(20), Some(6)]),
            ("alone", vec![Some(6), Some(16), Some(16)]),
            ("phone", vec![Some(6), Some(0), Some(0)]),
            ("warm", vec![Some(6), Some(0), Some(0)]),
            ("unknown", vec![None, None, None]),
            ("overdue", vec![None, None, None]),
            ("held", vec![None, None, None]),
            ("change", vec![None, None, None]),
            ("pause", vec![None, None, None]),
            ("dead", vec![None, Some(0), Some(0)]),
            ("zero", vec![Some(0), Some(0), Some(0)]),
            ("odd", vec![None, None, None]),
        ] {
            let mut q = Queue::empty();
            let mut held = BTreeMap::new();
            let mut times = times.clone();
            let mut until = u64::MAX;
            for p in ["a", "a", "a", "b"] {
                add(&mut q, p, Normal, 1);
            }
            match case {
                "turns" | "zero" => {
                    q.jobs.remove(0);
                    for e in &mut q.jobs {
                        e.job.needs.cpu = 8;
                    }
                    if case == "zero" {
                        times.values_mut().for_each(|v| *v = 0);
                    }
                }
                _ => {
                    match case {
                        "now" => {
                            for e in &mut q.jobs {
                                e.job.needs.cpu = 8;
                            }
                            q.jobs[3].job.priority = Now;
                        }
                        "alone" => {
                            q.jobs[1].job.alone = true;
                            q.jobs[1].job.priority = Now;
                        }
                        "phone" => {
                            for e in &mut q.jobs[..2] {
                                e.job.uses.insert("phone".into(), None);
                            }
                        }
                        "warm" => {
                            for e in &mut q.jobs[..2] {
                                e.job.warm = Some("folder".into());
                            }
                        }
                        "dead" => {
                            q.dead_waiters.insert("2".into());
                        }
                        "pause" => until = 100,
                        "free" => (),
                        _ => q.jobs[0].job.alone = true,
                    }
                    if case == "unknown" {
                        q.jobs[0].job.what = "other".into();
                    }
                    if case == "change" {
                        until = 106;
                    }
                    if case == "held" {
                        held.insert("1".into(), 42);
                    }
                    q.start(
                        0,
                        match case {
                            "overdue" => 89,
                            "odd" => u64::MAX,
                            _ => 96,
                        },
                    );
                }
            }
            let got = q.starts(100, until, FULL, &things, &held, &times);
            assert_eq!(
                q.jobs
                    .iter()
                    .filter(|e| !e.running)
                    .map(|e| got.get(&e.job.id).copied())
                    .collect::<Vec<_>>(),
                expected,
                "{case}"
            );
        }
    }
    #[test]
    fn compare_starts() {
        let things = Things::from([("phone".into(), 2)]);
        let mut seed = 33u32;
        let mut roll = |n| {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            (seed >> 8) % n
        };
        for n in [1, 5, 8, 10, 12, 15, 18, 23, 50, 200] {
            let mut times = Times::new();
            let mut q = Queue::empty();
            for _ in 0..n {
                let p = format!("p{}", roll(6));
                times
                    .entry((p.clone(), "test".into()))
                    .or_insert(1 + roll(6) as u64);
                add(
                    &mut q,
                    &p,
                    [Priority::Normal, Priority::Night, Priority::Now][roll(3) as usize],
                    1 + roll(6) as u64,
                );
                let j = &mut q.jobs.last_mut().unwrap().job;
                j.alone = roll(7) == 0;
                if roll(3) == 0 {
                    j.warm = Some(format!("f{}", roll(2)));
                }
                if roll(2) == 0 {
                    j.uses.insert("phone".into(), None);
                }
            }
            let guesses = q.starts(0, u64::MAX, FULL, &things, &BTreeMap::new(), &times);
            let mut actual = BTreeMap::new();
            for t in 0..=6 * n {
                q.jobs.retain(|e| {
                    !e.running
                        || e.job.since + times[&(e.job.project.clone(), e.job.what.clone())] > t
                });
                while let Some(&j) = q.waiting(FULL, &things).first() {
                    if q.blocked(j, FULL, &things).is_some() {
                        break;
                    }
                    actual.insert(j.id.clone(), t);
                    q.start(q.jobs.iter().position(|e| e.job.id == j.id).unwrap(), t);
                }
                if q.jobs.is_empty() {
                    break;
                }
            }
            assert_eq!(actual.len(), n as usize);
            assert_eq!(guesses, actual);
        }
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
    fn quiet_and_pruned() {
        let mut q = Queue::empty();
        for i in 0..105 {
            add(&mut q, &format!("p{i}"), Priority::Normal, 1);
            q.start(0, 0);
            q.jobs.clear();
        }
        assert_eq!(q.turns.len(), 101);
        assert!(!q.turns.contains_key("p3"));
        add(&mut q, "shop", Priority::Normal, 1);
        add(&mut q, "p4", Priority::Normal, 1);
        assert_eq!(q.waiting(FULL, &Things::new())[0].project, "p4");
        q.start(0, 0);
        assert_eq!(q.turns.len(), 102);
        assert!(q.turns.contains_key("p4"));
    }
    #[test]
    fn fix1_newcomers() {
        let mut q = Queue::empty();
        add(&mut q, "shop", Priority::Normal, 1);
        q.start(0, 0);
        add(&mut q, "shop", Priority::Normal, 8);
        for i in 0..999 {
            add(&mut q, &format!("p{i}"), Priority::Normal, 1);
            assert_eq!(q.waiting(FULL, &Things::new())[0].project, "shop");
            q.jobs.pop();
        }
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
        assert_eq!(q.waiting(FULL, &Things::new())[0].id, "3");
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
