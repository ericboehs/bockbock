use crate::{
    Result,
    queue::{Room, Things},
};
use std::{env, fs};

const DAY: usize = 1440;
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Hours {
    days: Option<Vec<String>>,
    from: String,
    to: String,
    cpu: Option<u64>,
    mem_gb: Option<u64>,
}
pub struct Week {
    rooms: Vec<Room>,
    pub things: Things,
    pub outside: Vec<crate::outside::Rule>,
}
fn minute(s: &str) -> Result<usize> {
    if let [
        a @ b'0'..=b'2',
        b @ b'0'..=b'9',
        b':',
        c @ b'0'..=b'5',
        d @ b'0'..=b'9',
    ] = *s.as_bytes()
    {
        let h = (a - 48) * 10 + b - 48;
        if h < 24 {
            return Ok(h as usize * 60 + ((c - 48) * 10 + d - 48) as usize);
        }
    }
    Err(format!("invalid time {s}, expected HH:MM").into())
}
impl Week {
    pub fn new(base: Room, things: Things, entries: Vec<toml::Value>) -> Result<Self> {
        // Paint in reverse order: even a completely shadowed entry cannot admit a job.
        let mut rooms = vec![base; if entries.is_empty() { 1 } else { 7 * DAY }];
        for (i, v) in entries.into_iter().enumerate().rev() {
            let apply = || -> Result<()> {
                let h: Hours = v.try_into()?;
                let start = minute(&h.from)?;
                let mut end = if h.to == "24:00" { DAY } else { minute(&h.to)? };
                if start == end || h.cpu == Some(0) || h.mem_gb == Some(0) {
                    return Err("expected different times and positive counts".into());
                }
                if end < start {
                    end += DAY;
                }
                let room = Room {
                    cpu: h.cpu.unwrap_or(base.cpu),
                    mem_gb: h.mem_gb.unwrap_or(base.mem_gb),
                };
                let days = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];
                for day in h.days.unwrap_or_else(|| days.map(String::from).into()) {
                    let offset = days
                        .iter()
                        .position(|d| *d == day)
                        .ok_or_else(|| format!("unknown day {day}"))?
                        * DAY;
                    for m in start..end {
                        rooms[(offset + m) % (7 * DAY)] = room;
                    }
                }
                Ok(())
            };
            apply().map_err(|e| format!("room.toml: hours entry {}: {e}", i + 1))?;
        }
        Ok(Self {
            rooms,
            things,
            outside: Vec::new(),
        })
    }
    fn at(&self, m: usize) -> Room {
        self.rooms[m % self.rooms.len()]
    }
    pub fn missing(&self, n: &str) -> String {
        let names = self.things.keys().cloned().collect::<Vec<_>>().join(", ");
        format!(
            "--use {n}: room.toml has no [things] entry {n:?} (available: {})",
            if names.is_empty() { "none" } else { &names }
        )
    }
    pub fn exceeds(&self, n: Room, state: &std::path::Path) -> String {
        let cpu = self.rooms.iter().map(|r| r.cpu).max().unwrap();
        let mem = self.rooms.iter().map(|r| r.mem_gb).max().unwrap();
        format!(
            "job needs {} processors and {} GB; no hour fits both (maxima: {cpu} processors, {mem} GB); lower --cpu/--mem or raise cpu/mem_gb in {}/room.toml",
            n.cpu,
            n.mem_gb,
            state.display()
        )
    }
    pub fn fits(&self, needs: Room) -> bool {
        self.rooms.iter().any(|r| needs.fits(*r))
    }
    pub fn change(&self, now: u64, room: Room) -> u64 {
        if self.rooms.iter().all(|r| *r == room) {
            return u64::MAX;
        }
        // Check elapsed minutes, including skipped or repeated local hours.
        let fixed = env::var_os("BOCK_TEST_MINUTE")
            .and_then(|p| fs::read_to_string(p).ok())
            .and_then(|s| s.trim().parse::<usize>().ok());
        let mut t = now - now % 60;
        for i in 1..=14 * DAY {
            t = t.saturating_add(60);
            let next = fixed.map_or_else(
                || self.at_time(t).ok(),
                |m| Some(self.at(m % self.rooms.len() + i)),
            );
            if next != Some(room) {
                break;
            }
        }
        t
    }
    pub fn at_time(&self, now: u64) -> Result<Room> {
        if let Some(path) = env::var_os("BOCK_TEST_MINUTE") {
            return Ok(self.at(fs::read_to_string(path)?.trim().parse()?));
        }
        unsafe extern "C" {
            fn tzset();
        }
        // SAFETY: scheduling runs single-threaded, before any sampler starts.
        // Use the machine zone, then restore the job's environment.
        let zone = env::var_os("TZ");
        let mut t = std::mem::MaybeUninit::uninit();
        let t = unsafe {
            env::remove_var("TZ");
            tzset();
            let result = libc::localtime_r(&(now as libc::time_t), t.as_mut_ptr());
            if let Some(zone) = zone {
                env::set_var("TZ", zone);
            }
            if result.is_null() {
                return Err(std::io::Error::last_os_error().into());
            }
            t.assume_init()
        };
        Ok(self.at((((t.tm_wday + 6) % 7 * 24 + t.tm_hour) * 60 + t.tm_min) as usize))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn week(entries: &[&str]) -> Result<Week> {
        Week::new(
            Room { cpu: 2, mem_gb: 4 },
            Things::new(),
            entries.iter().map(|s| toml::from_str(s).unwrap()).collect(),
        )
    }
    #[test]
    fn boundaries() {
        let w = week(&[
            "from='22:00'\nto='07:00'\ndays=['sun','tue']\ncpu=8",
            "from='00:00'\nto='24:00'\ndays=['mon']\nmem_gb=9",
            "from='00:00'\nto='12:00'\ndays=['mon']\ncpu=99",
        ])
        .unwrap();
        for (m, cpu, mem_gb) in [
            (0, 8, 4),
            (419, 8, 4),
            (420, 2, 9),
            (1439, 2, 9),
            (1440, 2, 4),
            (2 * DAY, 8, 4),
            (7 * DAY - 121, 2, 4),
            (7 * DAY - 120, 8, 4),
            (7 * DAY - 1, 8, 4),
        ] {
            assert_eq!(w.at(m), Room { cpu, mem_gb })
        }
        assert!(!w.fits(Room { cpu: 8, mem_gb: 9 }));
    }
    #[test]
    fn bad_entries() {
        let good = "from='00:00'\nto='24:00'";
        for bad in [
            "from='24:00'\nto='03:00'",
            "from='01:00'\nto='01:00'",
            "from='1:00'\nto='12:00'",
            "from='00:00'\nto='24:01'",
            "from='23:60'\nto='00:00'",
            "from='00:00'\nto='24:00'\ndays=['fri','bad']",
            "from='00:00'\nto='24:00'\ncpus=2",
            "from='00:00'\nto='24:00'\ncpu=0",
        ] {
            assert!(
                week(&[good, bad])
                    .err()
                    .unwrap()
                    .to_string()
                    .contains("entry 2")
            )
        }
    }
}
