# Design

Bock Bock (`bock`) runs heavy commands, such as builds, tests and simulators, and makes them wait for their turn. People, scripts and coding agents using the same account and state folder on a computer share one queue, kept in files there. A job says what it needs and starts when that much is free. Projects take turns. Over ssh, `bock` can copy your working folder to another computer, run the command there in a warm build folder, and bring back the output, the exit code and the files you named.

It is one program for macOS and Linux. It needs no admin rights, separate account or service of its own. Remote jobs need ssh access.

This file says how it works and why.

## Words

| Word | Meaning |
|---|---|
| job | one command, with what it needs and how important it is |
| caller | the `bock run` or `bock wait` that is waiting for the job |
| keeper | a small `bock` process on the job's computer. It stands in line for the job, starts it and writes down how it ended |
| guard | a second small process, the leader of the command's process group. It stops the command if the keeper dies |
| room | what a computer gives to jobs |
| lease | how long a job may go on without hearing from its caller |
| look | one pass over the queue, done while holding the lock |

## Commands

```
bock run --project shop --what "unit tests" --cpu 6 --mem 10 -- make test
bock run --now | --night | --alone ...
bock run --limit 2h ...
bock status [--json]
bock cancel 7f3a9c2e

bock run --for 9m ...
bock wait --for 9m 7f3a9c2e
bock run --on studio --bring build/report.xml ...
bock add studio
bock computers [--json]
bock remove studio
bock files
bock forget --on studio [PATH]
bock run ios-tests          named jobs in .bock.toml
bock run --use simulator ...
bock pause [--on studio] 2h
bock resume [--on studio]
bock history [--json] [--on studio]
bock output [--json] [--tail BYTES] [--on studio] ID
```

- Without `--on`, a job runs on this computer. `--here` says so explicitly.
- A job that doesn't say what it needs gets half of each resource, rounded down but at least one.
- `--project` defaults to the name of the git repository's main folder, so all worktrees of a repository are one project. `--what` defaults to the name of the program. Each may have at most 128 characters; longer defaults are cut at 128. Text listings escape control characters in names.
- `--label TEXT` puts a mark on a job for programs that look at the queue, such as which session started it; without it, the variable `BOCK_LABEL` of the caller counts. At most 128 characters, no control characters; an empty one is none. `bock` keeps it and shows it in JSON, and never decides anything by it. Don't put secrets in it.
- The job's output goes to stdout, with stdout and stderr of the command in one stream, in the order they were written. What `bock` says about a job, and errors, go to stderr and start with `bock: `. The command's stdin is empty.
- `bock status`, `--help` and `--version` print to stdout.

### Exit codes

| Code | Meaning |
|---|---|
| the command's own | the command ended. A command killed by signal N gives 128+N |
| 2 | nothing ran: `bock` was called wrongly, its files can't be used, or the job asks for more than the computer gives |
| 75 | not finished yet: run the `bock wait` that the last line names |
| 76 | the computer lost the job, or `bock` can't tell what became of it |
| 126, 127 | the program may not be executed, or doesn't exist |
| 143 | `bock` stopped the job: cancelled, over its time limit, or its caller was gone |

A command may use any of these numbers itself. The last line on stderr always says which it was.

When the command starts, the caller prints one line on stderr: `bock: started 7f3a9c2e`. Each `run` or `wait` prints it at most once, before the first output it shows; a `wait` for a job that has already started prints it right away. So a call that ended with 75 without this line has, as a rule, left its job waiting in line. Only the line itself is a proof, not its absence: on a full disk, with a stderr nobody reads or over a connection that just broke, it can be missing. It means that the command may have begun: a program that then can't be executed (126, 127) has it too. If the computer uses `front`, that command is what started. A job inside a job prints nothing.

If a call can be continued, the command for it stands at the very end of that line, ready to copy: `bock: not finished (75); bock wait --for 540s 7f3a9c2e`.

## Files

Everything is in `$BOCK_HOME`, by default `$XDG_STATE_HOME/bock` or `~/.local/state/bock`. The folder must be on a local disk, belong to the user and be closed to everyone else; otherwise `bock` refuses to work. The files `bock` opens in it must belong to the user and not be links.

| File | What |
|---|---|
| `lock` | usually held (`flock`) for a few milliseconds by whoever looks at or changes the queue |
| `queue.json` | the one truth about what waits and runs: jobs with needs, order and state; when each project last had a turn |
| `room.toml` | what this computer gives. Written by a person, only read by `bock` |
| `jobs/ID/request.json` | the command, folder, needs. Never changed |
| `jobs/ID/alive` | locked by keeper and guard as long as one of them lives |
| `jobs/ID/lease` | an empty file. The caller sets its time to say "I'm still here", which works on a full disk too |
| `jobs/ID/cancel` | exists when somebody wants the job stopped |
| `jobs/ID/started` | an empty file, made just before the command is let go. Only for telling the caller; nothing is decided by it |
| `jobs/ID/output` | written directly by the command, with no size limit. One job can fill the disk |
| `jobs/ID/result.json` | exit code or reason. When it exists, the job is over and `output` is complete |
| `history.jsonl` | one line per finished job: project, words, needs, waited, ran, measured use, how it ended. Never the command. The file grows without trimming; only the last 8 MiB are read |
| `pause.json` | until when nothing new starts |
| `computers.json` | other computers, in the order they joined; at most 64 KiB. Writers take `computers.lock` for a moment and replace the whole file |
| `calls/ID.json` | for `wait` and `cancel`: on which computer the job is, how much of its output was shown |
| `folders/` | warm build folders |

`queue.json` and `result.json` are replaced whole (write a new file, sync, rename), so a reader never sees half of one. `queue.json` has a format number, 2 while a job in it uses a named thing and otherwise 1, so an older program can't lose who has which. A program that finds a newer one, or a file that is missing or that it can't read, stops with an error and never starts over with an empty queue.

An error about one job never harms the others: that job keeps its place until the matter is clear, and the look goes on. A mistake in `room.toml` is reported to whoever calls `bock`, and waiting jobs go on with the last room they could read.

When `bock` opens the queue it cleans up finished jobs older than a day and results kept for `--bring` older than two hours. With no further calls, they can stay on disk longer. If `bock` dies between two steps of finishing a job, its line in the history may be missing.

**Job numbers** are 8 random hex digits, made by the caller. Asking twice with the same number and the same request finds the same job. The same number with a different request is refused. `wait` and `cancel` accept the beginning of a number if only one job fits.

## Room

`room.toml`:

```toml
cpu = 12       # processors for jobs
mem_gb = 24    # memory for jobs
```

Without the file, a computer gives three quarters of its processors and memory. This counts the host, not container or CPU set limits. Set smaller numbers in a container.

A job starts when what it asks for fits in the room, minus what running jobs asked for and any configured outside work it can see. These are **declared needs, not measured load**:

- Load is a bad signal at the moment that matters. Builds start quietly, so five waiting jobs would all see an idle computer and start together.
- Declared needs can be explained ("needs 6 processors, 3 are free"), tested and predicted.
- The price: a wrong number hurts, and unconfigured work outside the queue isn't seen. Leave space for that in `room.toml`. The needs aren't enforced either; a job finds its numbers in `BOCK_CPU` and `BOCK_MEM_GB` and should pass them on, for example as `make -j$BOCK_CPU`.

`--alone` waits for running jobs and visible outside work to finish. No queued job starts beside it, but outside work still can.

If `room.toml` becomes smaller while jobs run, they finish. If a waiting job no longer fits at all, it ends with an error instead of blocking the line for ever.

### Work outside the queue

A runner can start quietly and build later. Rather than guessing from load, `[[outside]]` charges a fixed amount per visible `Runner.Worker` outside this queue's process groups or per selected Linux system service, including startup and shutdown. It ignores idle listeners, zombies, exited services and duplicate service aliases. A room uses only one kind of source so a service and its worker can't count twice. Names can collide, and permissions or containers can hide processes.

Only a head that could start looks, outside the lock, then checks the queue, pause and room again. It looks again if the running job numbers changed or the look is at least two seconds old. Arrivals and starts both advance the queue counter. If new arrivals don't explain every tick, even a job that already finished could have started, so it looks again. A keeper gives systemctl 250 ms on a separate thread and skips further probes while that thread finishes. Status takes its own look. A failed source gives a warning, not a hold. Nothing is saved, stopped or reserved in advance: a short job or one starting just after the look can be missed. This changes free space, never the room used for ordering or refusing oversized jobs. Older `room.toml` readers reject `outside` as unknown.

### Hours

A computer can give more at some hours than at others:

```toml
cpu = 12
mem_gb = 24

[[hours]]
from = "22:00"
to = "07:00"
cpu = 16
mem_gb = 40

[[hours]]
days = ["sat", "sun"]
from = "00:00"
to = "24:00"
cpu = 14
```

- The first entry that applies counts; at all other times, and for a number an entry leaves out, the general one does. The times are the computer's local time. An entry that goes past midnight belongs to the day on which it begins.
- When the room becomes smaller, running jobs finish, and nothing new starts until it fits again.
- A job that asks for more than the room gives now, but not more than it gives at some other hour, waits for that hour. Until then it isn't in line, as with a used-up thing, so it doesn't hold up others. A job that fits at no hour is refused.
- A job that doesn't say what it needs gets half of the room of the moment in which it asks.
- `--night` has nothing to do with this: it only means "after everybody else".

### Pause

`bock pause 2h` starts nothing new on this computer for two hours, for a measurement or a call; `bock pause --on studio 2h` does it there. Running jobs finish, and so do jobs inside them; everything else waits, `--now` too. When `pause` returns, no further job starts, and it says how many still run. A pause lasts at most 24 hours and ends by itself, so nobody can forget it. A new one replaces the old one, and `bock resume [--on NAME]` ends it at once. It outlives a restart. If the connection to another computer is lost before the answer came, `pause` and `resume` end with 76, because they may have worked; `bock status --on NAME` tells.

It is kept in `pause.json`, as the time when it ends. If that is more than 24 hours away, because somebody changed the clock, it doesn't count.

### Named things

Some things can't be shared: a simulator, a test phone, a licence. `room.toml` says how many there are:

```toml
[things]
simulator = 3
```

`bock run --use simulator` gets one of them, with a number from 1 to 3 that no other job has at the same time. The job finds it in `BOCK_SIMULATOR` and makes of it what it wants, for example the third of its own simulators. `bock` knows nothing about what the thing is.

- The number is given in the same step that marks the job as running, always the lowest free one, and it is free again only when the job's place is. A job that is held keeps its number.
- If all are in use, the job isn't in line yet, as with a busy warm folder: it doesn't hold up jobs that need no simulator, and it takes its place by its old arrival when one is free.
- A job can use one thing. (With two, a job could wait for ever, because others take now the one, now the other.)
- A computer that has no such thing refuses the job. If `room.toml` takes the thing away while a job waits for it, the job ends with an error. If the count becomes smaller, running jobs keep their numbers.
- What a job leaves behind in the thing, such as a simulator that still runs, is the business of the next job. `bock` stops processes, it doesn't clean up things.
- Names consist of small letters, digits and `_`, begin with a letter, and have at most 30 characters. `job`, `cpu`, `mem_gb`, `home`, `ssh` and names that begin with `test_` are taken.
- Only queued jobs reserve named things. A simulator started around the queue isn't seen.

## Order

**Nobody overtakes the first in line.** First is:

1. `--now` before normal before `--night`;
2. then the project whose last start is longest ago; if it has no recorded turn, the arrival of its first job counts as a start;
3. then who came first.

Only the first job may start. If it doesn't fit, everybody waits. (A job whose warm folder is in use, or whose named thing is, isn't in line until it is free, and one that is too big for the present hour isn't in line until it fits; see [Copying](#copying), [Named things](#named-things) and [Hours](#hours).) At the same priority, newcomers don't pass a big job. A quieter project can pass it once, until the big job's own project starts another job. Higher priorities can still delay it indefinitely. The price is that a small job sometimes waits although it would fit; the history shows how often.

"Last start" and "came first" are counters in `queue.json`, not times, so changing the clock doesn't change the order. After each start, `bock` keeps the turns of all projects in the queue and the 100 most recent other turns.

`--now` is for when a person waits for the result. A steady stream of `--now` jobs holds up everything else, and `--night` may wait for ever on a busy computer. Running jobs are never paused or stopped for more important ones.

## Life of a job

1. The caller makes the folder `jobs/ID` with the request, and starts the keeper in a session of its own, so that closing a terminal doesn't end it.
2. The keeper locks `alive`, then puts the job in `queue.json`. From here on the job exists.
3. About once a second the keeper looks: take `lock`, clear out dead jobs, work out the order. If its own job is first and fits, it marks it as running, syncs that to disk, and releases `lock`.
4. Only after that it starts the guard, and the guard starts the command in the guard's process group.
5. When the command ends, whatever is left of its process group is stopped. Then the keeper takes `lock`, writes `result.json`, takes the job out of `queue.json` and adds a line to the history.
6. The caller has been printing `output` as it grows. It sees `result.json`, prints the rest and leaves with the exit code.

`bock` drops `lock` before waiting for a process or the network. Cleaning up after a copied job can hold it longer: `bock` reads file lists and removes unused copies under the lock.

**Marking before starting** is what keeps a job from running twice. After a crash the queue may say "running" for a command that never began, never the other way round.

### Keeper and guard

Kernel locks answer the question "is this job still alive?", not process numbers. `alive` is one lock shared by keeper and guard, and the kernel drops it when both are gone, however they died. The command itself doesn't get it.

The guard holds the reading end of a pipe from the keeper. If the keeper dies, the pipe closes, and the guard stops the whole group, itself last. Only then is `alive` free, so **a place is never given away while the command still runs in it.**

Normally the group gets SIGTERM, then SIGKILL after up to 10 seconds. If the guard dies, the keeper sends SIGKILL at once. Recovery also uses SIGKILL without waiting.

If somebody kills keeper *and* guard, the next look finds `alive` free while the command may still run. It compares the process number **and start time** of guard and command with those in `queue.json`. If one of them matches and is in the recorded group, the group gets SIGKILL, and the place is freed by a later look, once the kernel says that the group no longer exists. If neither matches, nothing is killed: `bock` never sends a signal to a process it can't identify. If a live process has the guard's number but a different start time, the old group is gone: the job ends with 76 and nothing is signalled. Otherwise, if the group still exists, the job keeps its place, and `bock status` shows it as held, with the group's number, for a person to look at.

Between this check and the signal lie two system calls. For the signal to reach a stranger, the group would have to end and its number be used again in that moment.

The queue also notes for which start of the computer a job was put in line. After a restart nothing of the job can be left, so its place is freed without any check or signal.

A process that leaves the group on purpose, such as a build daemon, is not stopped and not counted.

### Lease

Every job has a lease of 2 minutes (15 if it was called with `--for`), and the caller renews it every 15 seconds by setting the time of `jobs/ID/lease`. The keeper notes when it last saw that time change, on a clock that stands still while the computer sleeps. When the lease has run out, the keeper stops the job and frees its place.

Ctrl-C, SIGTERM or SIGHUP to the caller cancels the job at once. The lease is for callers that can't say goodbye.

If nobody can read the caller's stdout any more, because the program or the connection behind it is gone, the caller cancels the job too, within a second and not only when there is more output to print. This needs a stdout that can tell: a pipe, a socket or a terminal. A file or `/dev/null` never counts as gone. So `bock run ... | head -1` ends the job after its first line.

### What happens when

| Event | Job waits | Job runs | Job is over |
|---|---|---|---|
| `cancel`, or the caller gets a signal | leaves the line, 143 | stopped, 143 | nothing |
| nobody reads the caller's stdout any more | cancelled at once | cancelled at once | nothing |
| caller dies (without `--for`) | after 2 minutes: leaves the line | after 2 minutes: stopped | nothing |
| time limit (`--limit`, default 1 hour of running) | doesn't count yet | stopped, 143 | nothing |
| keeper dies | the next look takes it out; 76, "never started" | the guard stops the command; 76 | nothing |
| guard dies | – | the keeper stops the group; 76 | nothing |
| keeper and guard die | – | the next look stops the group if it can identify it; 76 | nothing |
| the computer sleeps | everything stands still, the lease too | the same | nothing |
| the computer restarts | 76, "never started, safe to run again" | lost, 76; **never started again by itself**, because nobody knows what it had already done | the result stays |
| disk full | can't start; the caller gets an error | if the result can't be written: 76 | – |
| same request sent again | finds the job | finds the job | gets the result |
| `--for` runs out | 75, the job stays in line | 75, the job goes on | the result |

### A job inside a job

A job finds its own number in `BOCK_JOB`, and everything it starts inherits it. `bock run` inside a running job of the same computer runs its command directly, in that job's place, so nothing waits for itself. With `--use` it gets the number its outer job has; if that one doesn't use the thing, it is refused, because nobody gave it one.

## Named jobs

A file `.bock.toml` at the top of the repository names jobs, so that nobody has to guess numbers or copy long commands:

```toml
[jobs.unit-tests]
run = ["make", "test"]
cpu = 6
mem_gb = 8

[jobs.ios-tests]
run = ["make", "ios-test"]
what = "iPhone tests"
cpu = 6
mem_gb = 10
use = "simulator"
bring = ["build/report.xml"]
limit = "30m"
```

`bock run ios-tests` runs it. `bock run ios-tests --on studio --for 9m -- --only Login` says where, for how long to wait, and adds words to the end of the command.

- **Keys:** `run` (needed: program and arguments, no shell), `what` (default: the job's name), `cpu`, `mem_gb`, `use`, `on`, `bring`, `limit`, `night`, `alone`. Anything else is an error that names it, so a typing mistake doesn't go unseen. `--now`, `--for` and `--env` are for the command line only: they depend on who asks, or could send away a secret without anybody typing its name.
- The command line wins over the file: `--on` and `--here` over `on`, `--now` and `--night` over `night`, one or more `--bring` over the whole list.
- A named job always runs at the top of the repository, wherever it was called, and `--bring` counts from there too.
- The file's `bring` is for copies. When the job runs here, or with `--no-copy`, its results are already where they belong, or can't be fetched, and the list is ignored.
- `bock` reads the file that is on disk now, not the committed one, and only when a job is called by name. A call without a name (`bock run ... -- make test`) works as if the file weren't there.
- An unknown name ends with 2 and lists the names there are.
- Names consist of letters, digits, `_`, `-` and `.`, and don't begin with `-` or `.`.
- A computer's name in `on` is as public as the repository. Leave it out there and say `--on`.

## Over ssh

`NAME` may contain only ASCII letters, digits and `._-@:[]%`, and cannot start with `-`. When `.bock.toml` chooses the computer, `bock` names it on stderr before sending anything.

`--on NAME` uses `ssh NAME`, with whatever your ssh settings say about that name. On the other side it starts `~/.local/bin/bock` and talks to it through that one connection. It opens no port, makes no keys, asks no questions (`BatchMode`), and asks ssh not to forward the agent. `bock` itself sends only the variables named with `--env`; ssh may also send variables according to its settings.

The queue, the keeper and the guard are on the other computer. What runs here is only a caller: it passes on output, says "I'm still here", and waits.

**Talking.** The far end first says which version it speaks. Only then does the caller send its request, so before that nothing can have been started. After that:

- The caller sends a heartbeat every 15 seconds, and only a heartbeat makes the far end renew the lease. The far end sends one too. If the caller hears nothing for 45 seconds, it takes the connection for dead, even if nothing has reported that.
- When a connection ends, the far end does nothing about the job. The caller connects again, asks for the same job number, and says how much output it already has.
- If it hears nothing from the computer for 2 minutes in which it was awake itself, it ends with 76 and says so. The job may have finished; `bock wait ID` tells, once the computer can be reached again. The caller never tries another computer for a job that may exist, and once it has heard that the job exists, it only asks for that job and never sends the request again. Before that, it sends the same request again for at most 12 hours, because the far computer forgets a job a day after its end.
- Ctrl-C is passed on as a cancel, and the caller waits until the far end confirms the end of the job. Without a connection it says that the job will be stopped when its lease runs out.

**One job number, one job.** The caller makes the number. If the same request arrives twice, the second finds the first one's job, whether it waits, runs or is over. A request for a number that exists with different contents is refused.

**`--for 9m`** ends the call after that time with 75, for agents whose tools have a time limit. `bock wait --for 9m ID` goes on, as often as needed, with the output that hasn't been shown yet. A job that was once called with `--for` keeps a lease of 15 minutes, which leaves time between the calls. All this works for jobs on this computer too. If in doubt, output is shown twice rather than left out. `bock` notes in `calls/ID.json` on which computer a job is and how much of its output was shown, so `wait` and `cancel` need only the number.

**After a restart** of the far computer, a job that ran is lost, and one that waited never started. Both give 76, and the last line says which it was: "never started, safe to run again" or "lost, it may have done part of its work". `bock` never starts a job again by itself.

**Environment.** `--env NAME` sends one variable of the caller to the job, but none that starts with `BOCK_`. The names are kept with the request, the values are not written to disk.

On a Linux system set to end all of a user's processes at logout (`KillUserProcesses=yes`), keepers die with the connection, and jobs are lost with 76. `bock add` checks for this.

## Copying

With `--on`, `bock` copies the project before the job stands in line: the files git tracks plus new files git doesn't ignore, from the top of the repository, as they are on disk, committed or not. The command runs in the same subfolder the caller is in. Outside a git repository, `--on` needs `--no-copy`; the command then runs in the far home folder.

Checked-out submodules are copied. Untracked nested repositories are left out with a note. A non-UTF-8 name or a `.git` part in any letter case in the list stops the copy.

First `bock` sends a list: path, size, checksum, whether it may be executed, or where a link points. The far end asks only for contents missing or of the wrong size. It checks the hash as the bytes arrive and again when copying them into `work/`. If the stored copy fails that check, `bock` removes it and stops before running the command. Run again to send a fresh copy. The copy is one state of the folder, from the moment you asked, whatever you change while the job waits. If files change while `bock` reads them, it starts over, at most three times; after that it takes what it has and says so.

**Warm folders.** Every working folder of every caller has its own warm folder on the target:

| In `folders/NAME/` | What |
|---|---|
| `work/` | where commands run. Files the build made stay from job to job |
| `blobs/` | contents that were sent, named by checksum |
| `files.json` | which files in `work/` came from the caller |

- `work/` changes only when a job starts, never while it waits. Every file is compared by content, so a file that didn't change keeps its time, and build tools see it as unchanged. A file that is no longer in the list is deleted if it had come from the caller, and so are folders that become empty by that. Files the build made are left alone.
- One job at a time per warm folder. A job whose folder is in use isn't in line yet: it doesn't hold up jobs of others, and it takes its place by its old arrival when the folder is free. `bock status` shows it with that reason.
- `.git` isn't copied. A command that asks git questions gets no answer there.
- Contents no job needs any more are deleted when a job ends. Warm folders unused for a week are deleted, and when the disk has less than 20 GB free, the ones unused longest. Never one that a job uses or waits for. `room.toml` can change both numbers (`keep_days`, `keep_free_gb`).

**Forgetting.** `bock forget --on studio` deletes the warm folder of the working folder you are in, at once instead of after a week. `bock forget --on studio PATH` does it for the working folder at PATH, also when that no longer exists: say so after you removed a worktree. PATH is the top of the working folder, taken as it is, never a folder above it.

- The folder is found by the part of its name that comes from this caller and that path, so it doesn't matter which `--project` the jobs named.
- While a job uses it, waits for it or is still copying into it, nothing is deleted; the call ends with 2 and names the job. A copy that broke off no longer counts after 15 minutes.
- If there is none, that's fine: it says so and ends with 0.
- The folder is out of the way when the call returns; its space comes back shortly after. The next job from that path starts with a new folder.
- Output and results of finished jobs aren't touched, so `bock wait` still brings them.
- If the connection is lost before the answer came, it ends with 76. Asking again does no harm.

**What is never sent:** `.env*`, `*.pem`, `*.key`, `*.p8`, `*.p12`, `*.jks`, `*.keystore`, names made of `.bock-` and 32 hex digits, in any folder, in upper or lower case. `bock` names what it left out on stderr. Untracked files that git ignores aren't sent either. A secret in an ordinary file **would** be sent. `bock files` prints one path per line and sends nothing. It escapes names with control characters or marks that change the direction of text, and says how many on stderr.

**Coming back.** `--bring PATH`, as often as needed, names files or folders the job makes. When the command has ended, however it ended, they are set aside before the warm folder is free for the next job, and then sent. They replace what is at that path in the caller's folder as a whole. Before the job starts, these paths are removed from the warm folder, so an old result can't come back as a new one.

- Only paths inside the project, never through any link, in both directions.
- Never a path that is, or contains, a file that was sent. Results belong into `.gitignore`.
- Something that exists at such a path is replaced only if `bock` itself brought it. Otherwise nothing is sent and nothing runs. Results of an older call never replace those of a newer one.
- If results can't be collected or put in place, `bock` ends with 76 and names the job's own exit code.
- A path that doesn't exist after the job is reported and changes nothing, not even the exit code.
- `bock wait` brings them too, up to two hours after the job ended.

**The far environment.** `ssh` starts `bock` through your login shell there, so commands find the same programs as when you log in. The login shell on the other computer must accept `-lc` (bash, zsh and fish do; csh and tcsh don't).

**`front`** in `room.toml` is a command put in front of every job: `front = ["nice", "-n", "10"]` runs jobs at low priority. It is also how a computer can keep honouring an older lock or queue while moving to this one.

**`bock add NAME`** puts the program into `~/.local/bin` there, writes a first `room.toml` if there is none, and runs a small job: wait for the start notice, cut the connection, come back, see that it went on. If the other computer has another system or processor, `--binary FILE` names the right program.

**`bock computers`** lists one name per line, oldest first, without connecting. A successful `bock add` or the first confirmation that a computer accepted a `run` adds its name, exactly as given, once. An `on` in `.bock.toml` counts just like `--on`; `--here`, refused jobs, queries, `wait` and `cancel` never add names. `bock remove NAME` only takes that name off the local list (2 if unknown). Jobs keep running. The next accepted job there adds it at the end.

`bock computers --json` prints one line, for example `{"version":1,"computers":[{"name":"studio"},{"name":"lab-2"}]}`. Within version 1 keys are only added. An empty list is `[]` under `computers` and succeeds. A broken list is an error for `computers`, not for a job. The name is saved once, when the computer accepts the job. If that fails, `bock` says so once and the next job tries again.

**Updating.** Two computers must have versions of `bock` that speak the same protocol; otherwise a call ends before anything is sent, and says so. Replace the program while the queue of that computer is empty and nobody is sending it a job (a call that is still copying isn't in the queue yet): a job that was started or waits with the old version may be reported as lost (76) once the new one writes something the old one can't read.

No rsync: macOS ships its own, which lacks options this needs, and comparing by content instead of time avoids stale builds.

## Status for programs

`bock status --json` prints one line of JSON. Within `"version": 1` keys are only added, never renamed, removed or given another meaning. Programs should ignore keys they don't know.

| Key | What |
|---|---|
| `version` | 1 |
| `has`, `gives`, `used` | `cpu` and `mem_gb` of the computer, of its room at this hour, and what the running jobs together asked for |
| `outside` | only with `[[outside]]`: visible outside work, each with `name`, `cpu`, `mem_gb`, never a job number |
| `available` | only with `[[outside]]`: `gives` minus `used` and outside work, at least zero for each resource |
| `outside_warnings` | only with `[[outside]]`: short messages about incomplete or unavailable sources |
| `things` | for each named thing: `gives` and `used` |
| `paused_until` | only during a pause: when it ends, in seconds since 1970. `null` if `pause.json` can't be read, which counts as a pause until `bock resume`; `pause_error` then says why |
| `running`, `waiting` | lists of jobs, the waiting ones in the order of the line |

Every job has `id`, `project`, `what`, `cpu`, `mem_gb`, `alone`, `priority` (`now`, `normal`, `night`) and `since`: when it started or, if it waits, when it was put in line, in seconds since 1970. Only if they apply:

| Key | What |
|---|---|
| `uses` | the named thing and its number, as in `{"simulator": 2}`; `null` instead of the number while it waits |
| `warm` | the name of its warm folder |
| `label` | its label |
| `program` | the name of the program it runs, as in `cargo`, if known |
| `place`, `why` | waiting: place in the line, from 1, and what it waits for, in words for people |
| `starts_in_s` | waiting: about how many seconds until it starts, as far as that can be guessed |
| `held`, `group` | running: the job is over, but its process group still exists |

**`program`** is only a name, 1 to 40 characters of `A-Z a-z 0-9 . _ + -`, starting with a letter or digit; never an argument, a path or the command line. `--program NAME` says it; a NAME that breaks this rule ends the call with 2, an empty one means none. Without the option `bock` takes the last path part of the command. For a wrapper it takes the program behind it: `env`, `nice`, `nohup`, `time`, `timeout`, `caffeinate`, `xcrun`, `npx`, `bundle exec`, `mise exec ... --`, and a shell with `-c` and a single simple command. When that isn't plain to see, for instance because of an option `bock` doesn't know, there is no `program`: better none than a wrong one, or part of an argument. A guess contains a letter, and a word with `=`, `:` or `@` in it is never one. It changes nothing about the job and isn't shown to people in `bock status`.

**`starts_in_s`** is a guess. `bock` plays the queue forward by its own rule and lets every job take the median time of its kind (the same project and `what`) from the history, if at least three of that kind ended by themselves in the last 14 days. A job without such a median, one that already runs longer than it, or one that is held is taken as never ending. What can't start under these assumptions gets no guess; nor does anything during a pause, with visible outside work or a probe warning, or after the next change of the room by the hour. New jobs, `--now` and whatever else delays a job aren't foreseen.

**`bock output [--json] [--tail BYTES] [--on NAME] ID`** gives the last bytes of what a job printed, 65536 if nothing else is said and at most 262144, also while it runs. ID is the whole number. It doesn't change what `bock wait` shows. Like `status`, it looks at the queue and can recover dead jobs, including killing a group it can identify. `--json` prints one line:

| Key | What |
|---|---|
| `version`, `id` | 1, the job's number |
| `state` | `waiting` (also while it is copied), `running`, `finished`, or `gone`: this computer doesn't know the number, or no longer has the output |
| `output` | the text, from the start of a line, unless a single line is longer than what was asked for. Bytes that aren't UTF-8 are replaced |
| `cut` | whether something before it was left out |

All four end with 0. Without `--json` it prints the text alone.

## Measured use

What jobs ask for is a guess. So `bock` measures what they used and shows both. It never changes a number by itself, and the order and the room never depend on a measurement.

- **Processors:** the processor time of the command and of everything it waited for, divided by the time it ran.
- **Memory:** every two seconds the memory of all processes in the job's group is added up; the highest sum counts. Shorter peaks go unseen.
- **Not seen:** whatever leaves the group, such as a build daemon or a simulator that the system starts. For such jobs the numbers are too low.

`bock history [--json] [--on NAME]` sums up the jobs that ended on a computer in the last 14 days, one line for each project and `what`:

```
shop    unit tests    41 runs, 2 failed   waits 3s, at most 2m 10s   runs 1m 30s   asked 6 cpu 10 GB   used 3.4 cpu 4.1 GB
```

Waiting and running times are medians. "Used" is the highest of all runs, "asked" that of the last one. With `--json` it prints one line with `version` 1 and `jobs`, a list with these keys, under the same promise as in [Status for programs](#status-for-programs):

| Key | What |
|---|---|
| `project`, `what` | as given by the callers |
| `runs`, `failed`, `stopped` | all jobs; those whose command failed or couldn't start (126 or 127); the rest that didn't finish by themselves (cancelled, over the limit, lost, never released) |
| `waited_s`, `waited_max_s` | time in line: median and longest |
| `ran_s` | median time of the commands that ended by themselves |
| `cpu`, `mem_gb` | what the last job asked for |
| `used_cpu`, `used_mem_gb` | the highest measured, with one decimal; missing if nothing was measured |

Beside `jobs` stands `recent`: the finished jobs themselves, newest first, at most 50, from the same 14 days. Never a command, output or folder.

| Key | What |
|---|---|
| `id`, `project`, `what` | as in `bock status --json` |
| `end` | when it ended, in seconds since 1970. Jobs from before `bock` noted this are left out |
| `ran_s` | how long it ran; 0 if it never started |
| `cpu`, `mem_gb` | what it asked for |
| `outcome` | `passed`: the command ended with 0. `failed`: it ended with another code, or couldn't be started. `stopped`: cancelled, over its time limit, or its caller was gone. `lost`: the computer lost it |
| `label` | only if it had one |
| `program` | the name of the program, if known |

## Later

- In `.bock.toml`: ignored files to send, and files never to send.
- `--on any`: ask all candidates, drop those that are away or can't do the job, take one that can start now, best of all one with a warm folder, else the one with the least work ahead. The job then stays there. It never stands in two lines.

## Safety

- **Who may run what:** ssh and the user account decide, nothing else. Whoever can log in as you can already run anything.
- **Jobs aren't protected from each other.** They run as the same user. Code from strangers belongs in a virtual machine.
- **Private:** the state folder keeps commands and output private to the user. They are due for cleanup after a day. Status and history show project and words, never the command. `bock output` shows what a job printed to whoever can log in as that user, so a job shouldn't print secrets.
- **What `bock` deletes:** only folders it made itself, inside its own state folder, with a name it could have made, never through a link. Outside it, `--bring` replaces only a result it brought back before; keep those paths for results alone.

## What it doesn't do

No containers, pipelines, timers or "run B after A". No splitting of one build over several computers, no compiler cache, no users or permissions, no web page, no Windows. It doesn't pause or move running jobs or control work started around it.

| Instead of | because |
|---|---|
| [Nomad](https://developer.hashicorp.com/nomad), [Slurm](https://slurm.schedmd.com) | they need servers and a client on every computer |
| [Pueue](https://github.com/Nukesor/pueue) | needs a background program, counts tasks instead of needs, copies nothing |
| [Buildkite](https://buildkite.com/docs/agent), [GitHub runners](https://docs.github.com/en/actions) | need a central service; made for pushed commits, not for a half-finished folder |
| [sccache](https://github.com/mozilla/sccache) | spreads single compiler calls, knows no tests or simulators; works well inside a job |
| [xq](https://github.com/freddi-kit/xq), [agentlanes](https://github.com/stazlabs/agentlanes) | the closest in spirit; one computer only, no copying |

## Tests

- Start 50 jobs together. Check that they fit the room, that projects take turns and that no two jobs hold the same simulator.
- Kill callers, keepers and guards. Check that the place comes free and nothing stays running.
- Cut the connection and imitate a restart. Check that a job never runs twice and a lost job is reported.
- Change, add, delete and rename files. Check that names such as `.env` and `*.pem` stay behind and that Cargo rebuilds nothing on an unchanged copy.
- Set the clock to day and night and check which jobs can start.

Tests use a temporary `$BOCK_HOME` and never touch a real queue.
