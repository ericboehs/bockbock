mod caller;
mod keeper;
mod process;
mod queue;
mod status;
mod store;

use std::{
    env,
    io::{self, Write},
    time::Duration,
};
use store::{Outcome, Store};
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

struct Timing {
    lease: Duration,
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
            patience: ms("BOCK_TEST_PATIENCE_MS", 10000),
            look: ms("BOCK_TEST_LOOK_MS", 1000),
        }
    }
    fn tick(&self) -> Duration {
        self.look.min(Duration::from_millis(50))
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
            "run [--here] [--project NAME] [--what WORDS] [--cpu N] [--mem GB] [--alone] [--now | --night] [--limit Ns|Nm|Nh] -- PROGRAM [ARG ...]\nstatus [--json]\ncancel ID\n--help | --version"
        )?,
        ("--version", []) => writeln!(io::stdout(), "{}", env!("CARGO_PKG_VERSION"))?,
        ("status", []) => status::show(&Store::open()?, false)?,
        ("status", [flag]) if flag == "--json" => status::show(&Store::open()?, true)?,
        ("cancel", [id]) if !id.is_empty() && id.bytes().all(|b| b.is_ascii_hexdigit()) => {
            status::cancel(&Store::open()?, id)?
        }
        ("run", _) => {
            let opts = caller::parse(rest)?;
            return Ok(Some(caller::run(opts, mask)?));
        }
        _ => return Ok(Some(Outcome::new(2, "invalid command; try --help"))),
    }
    Ok(None)
}

fn main() {
    let end = match dispatch() {
        Ok(None) => return,
        Ok(Some(o)) => o,
        Err(e) => Outcome::new(2, &e.to_string()),
    };
    if !process::CANCEL.load(std::sync::atomic::Ordering::Relaxed)
        || process::writable(2, Duration::from_millis(100))
    {
        let _ = writeln!(
            io::stderr(),
            "bock: {} ({})",
            end.reason.replace(char::is_control, " "),
            end.code
        );
    }
    std::process::exit(end.code.into());
}
