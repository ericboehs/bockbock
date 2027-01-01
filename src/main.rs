mod caller;
mod computers;
mod files;
mod folders;
mod history;
mod hours;
mod keeper;
mod outside;
mod process;
mod queue;
mod status;
mod store;
mod wire;

use std::{
    env,
    io::{self, Write},
    time::Duration,
};
use store::{Outcome, Store};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

struct Timing {
    lease: Duration,
    extended: Duration,
    silence: Duration,
    retry: Duration,
    patience: Duration,
    look: Duration,
}
impl Timing {
    fn new() -> Self {
        let ms = |key, default: u64| {
            Duration::from_millis(
                env::var(key)
                    .ok()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(default)
                    .max(1),
            )
        };
        Self {
            lease: ms("BOCK_TEST_LEASE_MS", 120000),
            extended: ms("BOCK_TEST_EXTENDED_MS", 900000),
            silence: ms("BOCK_TEST_SILENCE_MS", 45000),
            retry: ms("BOCK_TEST_RETRY_MS", 1000),
            patience: ms("BOCK_TEST_PATIENCE_MS", 10000),
            look: ms("BOCK_TEST_LOOK_MS", 1000),
        }
    }
    fn beat(&self) -> Duration {
        (self.lease / 8).min(self.silence / 3)
    }
    fn tick(&self) -> Duration {
        self.look.min(Duration::from_millis(50))
    }
}

// Controls and marks that reorder text can make a name look like another one.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}
#[test]
fn hidden_names() {
    assert_eq!(clean("shop\u{202e}gpj.exe"), "shop\\u{202e}gpj.exe");
    assert_eq!(clean("a\u{1b}[2K"), "a\\u{1b}[2K");
    assert_eq!(clean("Cafe\u{301} \"1\""), "Cafe\u{301} \"1\"");
}
fn clean(s: &str) -> String {
    if s.contains(hidden) {
        s.escape_debug().to_string()
    } else {
        s.into()
    }
}

fn display_name(s: &str, json: bool) -> String {
    if json {
        s.replace(char::is_control, " ")
    } else {
        clean(s)
    }
}

fn dispatch() -> Result<Option<Outcome>> {
    let mut args = env::args_os()
        .skip(1)
        .map(|s| s.into_string().map_err(|_| "arguments must be UTF-8"))
        .collect::<std::result::Result<Vec<_>, _>>()?
        .into_iter();
    let action = args.next().unwrap_or_default();
    let rest: Vec<_> = args.collect();
    let mask = store::mask(0o077);
    match (action.as_str(), rest.as_slice()) {
        ("--help" | "-h", []) => writeln!(
            io::stdout(),
            "run [OPTIONS] -- PROGRAM [ARG ...]
run NAME [OPTIONS] [-- WORDS ...]   append words to a job from .bock.toml at the git root
  [--here | --on NAME] [--no-copy | --bring PATH ...] [--for DURATION] [--env NAME]
  [--project NAME] [--what WORDS] [--cpu N] [--mem GB] [--alone] [--now | --night]
  [--label TEXT]                    mark the job in JSON only (default: BOCK_LABEL)
  [--program NAME]                  name in JSON only (empty disables guessing)
  [--limit Ns|Nm|Nh] [--use NAME]   reserve one numbered thing from [things] in room.toml
status [--json] [--on NAME]       show the current room (including [[hours]] in room.toml)
pause [--on NAME] Ns|Nm|Nh         stop new starts for up to 24h; running jobs continue
resume [--on NAME]                 end a pause early
output [--json] [--tail BYTES] [--on NAME] ID
                                  read the last 65536 bytes by default (maximum 262144)
history [--json] [--on NAME]      compare requests with measured use over the last 14 days
files
forget --on NAME [PATH]           discard warm folders for this worktree
add NAME [--binary FILE]
computers [--json]                list other computers, oldest first, without connecting
remove NAME                       take a computer off the list without stopping jobs
wait [--for DURATION] ID
cancel ID
--help | --version"
        )?,
        ("--version", []) => writeln!(io::stdout(), "{}", env!("CARGO_PKG_VERSION"))?,
        ("files", []) => {
            let mut escaped = 0;
            for (path, _) in files::project(&folders::root()?, None, || Ok(()))? {
                if path.contains(hidden) {
                    writeln!(io::stdout(), "{path:?}")?;
                    escaped += 1;
                } else {
                    writeln!(io::stdout(), "{path}")?
                }
            }
            if escaped > 0 {
                let _ = writeln!(
                    io::stderr(),
                    "bock: {escaped} names contain hidden characters; shown escaped"
                );
            }
        }
        ("computers", []) => computers::show(false)?,
        ("computers", [flag]) if flag == "--json" => computers::show(true)?,
        ("remove", [host]) => computers::remove(host)?,
        ("add", [host]) => wire::add(host, env::current_exe()?)?,
        ("add", [host, flag, path]) if flag == "--binary" => wire::add(host, path.into())?,
        ("init-room", []) => {
            let s = Store::open()?;
            let path = s.0.join("room.toml");
            let room = s.room()?.at_time(store::now())?;
            if !path.try_exists()? {
                writeln!(
                    std::fs::File::create_new(path)?,
                    "cpu = {}\nmem_gb = {}",
                    room.cpu,
                    room.mem_gb
                )?
            }
        }
        ("far", []) => wire::far(mask)?,
        ("status" | "output" | "history" | "pause" | "resume" | "forget", _) => {
            use status::Query::*;
            let mut args: Vec<_> = rest.iter().map(String::as_str).collect();
            if args.last() == Some(&"--on") {
                return Err(format!("{action}: expected --on NAME").into());
            }
            let on = args
                .iter()
                .position(|a| *a == "--on")
                .map(|i| args.drain(i..i + 2).nth(1).unwrap());
            if let Some(host) = on {
                wire::check_host(host)?;
            }
            let args = args.as_slice();
            let query = match (action.as_str(), args) {
                ("output", _) => status::output(args)?,
                ("history", []) => History(false),
                ("history", ["--json"]) => History(true),
                ("status", []) => Status(false),
                ("status", ["--json"]) => Status(true),
                ("pause", [d]) => Pause(caller::duration("pause", d)?.as_secs()),
                ("pause", _) => {
                    return Err("pause: expected a time such as 2h (at most 24h)".into());
                }
                ("resume", []) => Resume,
                ("forget", [] | [_]) if on.is_some() => {
                    let path = args.first().copied();
                    if path.is_some_and(|p| p.is_empty() || p.starts_with('-')) {
                        return Err("expected forget --on NAME [PATH]".into());
                    }
                    let Some(key) = folders::identity(path)? else {
                        writeln!(io::stdout(), "No warm folder; nothing copied yet")?;
                        return Ok(None);
                    };
                    Forget(key)
                }
                _ => {
                    let usage = match action.as_str() {
                        "status" | "history" => "[--json] [--on NAME]",
                        "forget" => "--on NAME [PATH]",
                        _ => "[--on NAME]",
                    };
                    return Err(format!(
                        "{action}: unexpected arguments {args:?}; expected {action} {usage}"
                    )
                    .into());
                }
            };
            if let Some(host) = on {
                let mut req = caller::Request {
                    status: Some(query),
                    ..Default::default()
                };
                let end = wire::remote(host, &mut req, None)?;
                return Ok((end.code != 0).then_some(end));
            } else {
                return query.show(&mut io::stdout().lock());
            }
        }
        ("wait", args) => {
            let (id, budget) = match args {
                [id] => (id, None),
                [flag, d, id] if flag == "--for" => (id, Some(caller::duration("--for", d)?)),
                _ => return Err("expected wait [--for DURATION] ID".into()),
            };
            caller::check_number(id)?;
            return Ok(Some(
                caller::resume(id, false, budget)
                    .unwrap_or_else(|e| Outcome::new(76, &e.to_string())),
            ));
        }
        ("cancel", [id]) => {
            let end = caller::resume(id, true, None)?;
            if end.code != 0 {
                return Ok(Some(end));
            }
            if end.reason.ends_with("already over") {
                let reason = clean(&end.reason);
                writeln!(io::stderr(), "bock: {reason}")?
            }
        }
        ("run", _) => {
            let opts = caller::parse(rest)?;
            return Ok(Some(caller::run(opts, mask, false)?));
        }
        ("", _) => return Err("missing command; bock --help lists them".into()),
        (
            "cancel" | "files" | "add" | "computers" | "remove" | "--version" | "--help" | "-h",
            _,
        ) => {
            return Err(format!("{action}: wrong arguments; see bock --help").into());
        }
        _ => {
            let commands = "run, wait, cancel, status, output, history, pause, resume, files, forget, add, computers, remove";
            return Err(format!("unknown command {action:?}; try {commands} (bock --help)").into());
        }
    }
    Ok(None)
}

fn main() {
    // SAFETY: restore normal child reaping before any fork or spawn.
    unsafe { libc::signal(libc::SIGCHLD, libc::SIG_DFL) };
    let end = match dispatch() {
        Ok(None) => return,
        Ok(Some(o)) => o,
        Err(e) => Outcome::new(2, &e.to_string()),
    };
    if !process::CANCEL.load(std::sync::atomic::Ordering::Relaxed)
        || process::writable(2, Duration::from_millis(100))
    {
        let reason = clean(&end.reason.replace('\n', " "));
        let wait = end
            .wait
            .map(|a| format!("; bock wait {a}"))
            .unwrap_or_default();
        let _ = writeln!(io::stderr(), "bock: {reason} ({}){wait}", end.code);
    }
    std::process::exit(end.code.into());
}
