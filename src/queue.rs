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
}

impl Queue {
    pub fn empty() -> Self {
        Self {
            version: 1,
            counter: 0,
            turns: BTreeMap::new(),
            jobs: vec![],
        }
    }

    pub fn start(&mut self, index: usize, now: u64) {
        let entry = &mut self.jobs[index];
        entry.running = true;
        entry.job.since = now;
        self.counter += 1;
        self.turns.insert(entry.job.project.clone(), self.counter);
    }

    pub fn busy(&self, j: &Job) -> bool {
        j.warm.is_some() && self.running().any(|r| r.warm == j.warm)
    }

    pub fn waiting(&self) -> Vec<&Job> {
        let mut line: Vec<_> = self.jobs.iter().filter(|e| !e.running).collect();
        line.sort_by_key(|e| {
            (
                self.busy(&e.job),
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

    pub fn blocked(&self, first: &Job, room: Room) -> Option<String> {
        if self.busy(first) {
            return Some("warm folder in use".into());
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
            q.blocked(q.waiting()[0], room).unwrap(),
            "needs 1 GB, 0 are free"
        );
        room.mem_gb = 2;
        assert!(q.blocked(q.waiting()[0], room).is_none());
        q.jobs[1].job.alone = true;
        assert!(q.blocked(q.waiting()[0], room).is_some());
        q.jobs[1].job.alone = false;
        q.jobs[0].job.alone = true;
        assert!(q.blocked(q.waiting()[0], room).is_some());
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
        assert_eq!(q.waiting()[0].id, "3");
        q.start(2, 0);
        assert!(
            q.blocked(q.waiting()[0], Room { cpu: 6, mem_gb: 6 })
                .is_some()
        );
        q.jobs.remove(0);
        q.jobs[0].job.priority = Priority::Normal;
        assert_eq!(q.waiting()[0].id, "2");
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
        assert_eq!(q.waiting()[0].id, "4");
        q.start(2, 0);
        let line = q.waiting();
        assert_eq!(line[0].id, "3");
        let room = Room { cpu: 6, mem_gb: 8 };
        assert!(q.blocked(line[0], room).is_some());
        assert!(q.blocked(line[1], room).is_none());
        add(&mut q, "new", Night, 1);
        add(&mut q, "studio", Now, 1);
        assert!(q.waiting()[0].priority == Now);
        assert_eq!(q.waiting().last().unwrap().project, "new");
    }
}
