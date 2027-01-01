# Changelog

## Unreleased

- **Work outside the queue.** Set `[[outside]]` in `room.toml` to count GitHub Actions workers or Linux system services before starting jobs. `bock status` shows what it found and what it couldn't read.

## [0.1.0] - 2026-12-31

First release.

### Added

- **Run jobs.** Share a queue on macOS or Linux. Ask for processors, memory or a numbered resource such as a simulator. Projects take turns.
- **Set the schedule.** Choose how much to share by hour, pause new starts or give a job priority. Set a time limit or cancel a job.
- **Save commands.** Name jobs and their needs in `.bock.toml`.
- **Work over ssh.** Check which files will go, run from a copy of your checkout and bring results back. Reuse the build folder or forget it.
- **Pick up where you left off.** Limit how long you wait, reconnect after a break and read output while a job runs.
- **Watch the queue.** See why a job waits and compare what finished jobs asked for with what they used. Read status, history and output as JSON.

[0.1.0]: https://github.com/ericboehs/bockbock/releases/tag/v0.1.0
