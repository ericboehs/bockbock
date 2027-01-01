<h1><img src="docs/images/banner.webp" alt="Bock Bock: a pecking order for builds and tests across machines" width="100%"></h1>

`bock` gives your projects and coding agents one shared queue for heavy commands on each computer.
It can also send a job over SSH to wait its turn on another one.

One build runs fine. Start three more from other terminals and even typing slows down.
Tell `bock` how much CPU and memory each command needs, and it lets projects take turns starting jobs that fit.

## Two jobs, six processors

Here the queue has six processors to share. Start these in separate terminals,
a second apart. `sleep` stands in for the real work.

```sh
bock run --project shop --what build --cpu 4 --mem 4 -- sleep 6
```

```sh
bock run --project studio --what tests --cpu 3 --mem 4 -- sleep 1
```

In a third terminal, `bock status` shows why the tests have to wait:

```text
4 of 6 processors, 4 of 12 GB in use

simulator: 0 of 1 in use
RUNS   41989a5a  shop    build    4 cpu    4 GB   2s
NEXT   f68b467a  studio  tests    3 cpu    4 GB   waits 1s: needs 3 processors, 2 are free
```

## Install

On macOS or Linux, use Rust 1.95 or newer:

```sh
cargo install --locked --git https://github.com/ericboehs/bockbock
```

Or from a checkout:

```sh
cargo install --locked --path .
```

By default, Cargo puts `bock` in `~/.cargo/bin`. Make sure that's on your `PATH`.

Without Rust, take a ready-made build from the [releases page](https://github.com/ericboehs/bockbock/releases).
For a Mac with Apple silicon:

```sh
curl -fL https://github.com/ericboehs/bockbock/releases/download/v0.2.0/bock-v0.2.0-aarch64-apple-darwin.tar.gz | tar xz
mkdir -p ~/.local/bin
mv bock-v0.2.0-aarch64-apple-darwin/bock ~/.local/bin/
```

The Mac builds aren't notarized, so macOS may block one you download with a browser. `curl` avoids that.

There's no service to start. To copy work to another computer, you need Git and SSH.
`bock add` installs `bock` in `~/.local/bin` there.

## Run your first job

In a project where `make test` runs the tests:

```sh
bock run --cpu 2 --mem 4 --what tests -- make test
```

Put your command after `--`. By default it runs here, in the current folder.
`bock` prints the output and returns the command's exit code.
`run` and `wait` print `bock: started ID` on stderr before the command’s first output.

- `--cpu 2 --mem 4` asks for two processors and 4 GB of memory. Omit either to ask for half the current allowance for that resource, rounded down but at least one.
- `--what tests` labels the job in status and history. `--project shop` sets whose turn it uses. Git worktrees normally share the main folder's name.
- `--now` goes ahead of normal jobs. `--night` goes last, even in daylight. Neither interrupts running jobs.
- `--alone` waits for other jobs to finish and keeps other queued jobs from starting beside it.
- `--limit 20m` stops the command after 20 minutes of running, not waiting. The default is one hour. Use `s`, `m` or `h`.

## Run on another computer

Choose a computer you can reach over SSH without a prompt. Install the tools your project needs there.
The login shell on the other computer must accept `-lc` (bash, zsh and fish do; csh and tcsh don't).
From your Git checkout:

```sh
bock add studio
bock files
bock run --on studio --for 9m --bring build/report.xml -- make test
```

`bock add studio` copies the local executable and checks that a job survives a disconnect.
For a different OS or processor, use `bock add studio --binary FILE` with a build for that computer.

`bock computers` lists the computers you've added or sent jobs to, without connecting.
`bock remove studio` takes it off the list until you send it work again. Jobs keep running.

**Check `bock files` before the first remote run.** It lists what would go without sending it.
Names with hidden characters are shown escaped, one path per line.
`--on studio` copies tracked files as they are on disk, including uncommitted edits,
plus new files Git doesn't ignore. It skips `.git` and never sends `.env*`, `*.pem`,
`*.key`, `*.p8`, `*.p12`, `*.jks` or `*.keystore`, regardless of case.

The command runs in a copy of your working folder. `bock` keeps that folder warm:
unchanged files keep their timestamps and build products stay for the next run.
Only one job runs in a given warm folder at a time.

Use `--bring` for each file or folder you want back, even if the tests fail.
Use a separate, Git-ignored output path. Start with no local file there:
`bock` won't overwrite a result it didn't bring back itself.

Warm folders go after a week without use. `bock forget --on studio` deletes the one for the
current checkout at once. If you've already removed the worktree, give its old root path:
`bock forget --on studio PATH`. A folder that a job still needs is left alone.

`--for 9m` limits how long you wait, not how long the job runs. If time runs out, `bock` exits
with 75, and its last line ends with the command that picks up where you left off:

```text
bock: not finished (75); bock wait --for 540s 7f3a9c2e
```

A dropped SSH connection doesn't mean the job is lost. `bock` tries to reconnect
to the same job. Without contact, the other computer stops the job after two minutes,
or 15 minutes with `--for`. If the outcome is unclear, check `bock status --on studio`
first, then use `bock wait ID` from the original computer.

## What this computer gives

By default, jobs share three quarters of the computer's processors and memory.
To set your own budget, put `room.toml` in `~/.local/state/bock` (or `$XDG_STATE_HOME/bock`
if set). `BOCK_HOME` overrides that folder and selects a separate queue.

```toml
cpu = 4
mem_gb = 8

[[hours]]
from = "22:00"
to = "07:00"
cpu = 6
mem_gb = 12

[things]
simulator = 1
```

This gives jobs more room overnight, in local time. A job that only fits at night waits until then.
The first matching `[[hours]]` entry wins.

`--use simulator` reserves one numbered slot. The command gets the number in
`BOCK_SIMULATOR`; it's up to your script to select the matching simulator.

```sh
bock run --use simulator -- sh -c 'echo "$BOCK_SIMULATOR"'
```

`bock pause 2h` stops new jobs from starting for two hours. Running jobs continue.
`bock resume` ends the pause early. Use `bock history` to compare requests with
measured use over the last 14 days and adjust your estimates. Processes that leave the job's
group, such as simulators and build daemons, aren't measured.
`bock output ID` shows the last 64 KiB of a job’s output without changing what `bock wait` prints.

For your own scripts, `bock status --json` and `bock history --json` print the same as JSON,
and the history also lists the latest finished jobs. `--label TEXT` or the variable `BOCK_LABEL`
marks a job there, for example with the session that started it.

## Work outside the queue

Share a computer with a self-hosted GitHub Actions runner? Add this to `room.toml`:

```toml
[[outside]]
github_actions = true
cpu = 4
mem_gb = 12
```

Each visible `Runner.Worker` takes four processors and 12 GB until it exits. Idle listeners don't count.
For checks in VMs on Linux, use `systemd = ["checks@one.service", "checks@two.service"]` **instead of** `github_actions = true` to count each running system service. Choose one kind for the whole file, or the same check could count twice. Leave out either number to use half the current room, rounded down but at least one.

`bock status` lists outside work and warns if a source can't be read. An unreadable source counts as nothing.
Detection comes **after** a check starts. Running jobs keep going, so leave spare room if a check must fit at once.
If you control the launcher, it's better to reserve room first: `bock run --cpu 4 --mem 12 -- make check`.
Older versions reject `[[outside]]` as an unknown field. Update the computer that runs the queue before adding it.

## Name a job

Put `.bock.toml` at the root of your Git repository:

```toml
[jobs.tests]
run = ["make", "test"]
cpu = 2
mem_gb = 4
limit = "20m"
```

Now `bock run tests` runs `make test` at the repository root, even from a subfolder.
Use `bock run tests --on studio` to run it there instead.

## For coding agents

Paste this into `AGENTS.md` or `CLAUDE.md`:

```text
Run builds and tests through bock. Prefer named jobs in .bock.toml.
Use --for 9m if your shell times out after 10 minutes.
Read the last bock: line on stderr. If it says command exited, the code
belongs to the command. Otherwise, for bock run:
75: Not finished. Run the printed bock wait command, never the job again.
    Repeat if wait returns 75 with another wait command.
76: Outcome unknown. Check bock status first (add --on NAME if remote).
    Don't assume it's safe to rerun. Use bock wait ID to check.
 2: Nothing ran. Fix the error before trying again.
```

## When not to use it

- Each user account has its own queue. Queues don't share job records.
- Jobs run as the same user, with no protection from each other. Don't run untrusted code.
- Job output has no size limit and can fill the disk. History grows too; `bock` reads only the last 8 MiB.
- The default room doesn't account for container limits. Set `room.toml` to match them.
- By default `bock` sees only jobs started through it in the same queue. CPU and memory requests are promises, not limits. Set your build's worker count accordingly.
- Keep versions in sync on all computers. Their protocol versions must match.
- A secret in an ordinary project file **will travel with the file**. The filename filters don't inspect contents.

Consider Pueue for a local queue that counts tasks, Slurm for a managed cluster,
or sccache to cache individual compiler calls.

## Status

Early, in daily use on macOS and Linux. Formats may still change.
See [DESIGN.md](DESIGN.md) for the details, [CONTRIBUTING.md](CONTRIBUTING.md) to help
and [SECURITY.md](SECURITY.md) to report a security problem privately.

## License

MIT
