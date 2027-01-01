# Changelog

## [0.3.0] - 2027-01-01

### Added

- **List computers.** `bock computers` shows the computers you've added or sent jobs to. Use `--json` for scripts. `bock remove NAME` takes a name off the list without stopping jobs.

0.2.0 and 0.3.0 work together, so you can update your computers one at a time.

## [0.2.0] - 2026-12-31

### Added

- **Work outside the queue.** Does a self-hosted GitHub runner share your build computer? Add `[[outside]]` with `github_actions = true` to `room.toml`, and Bock Bock counts the room its jobs take before it starts anything else. For checks in VMs on Linux, name their system services instead. `bock status` lists what it found and says when it couldn't look. It's off until you add it.

Update the computer that runs the queue before you add `[[outside]]`: 0.1.0 refuses a `room.toml` that has it. Otherwise 0.1.0 and 0.2.0 work together.

## [0.1.0] - 2026-12-31

First release.

### Added

- **Run jobs.** Share a queue on macOS or Linux. Ask for processors, memory or a numbered resource such as a simulator. Projects take turns.
- **Set the schedule.** Choose how much to share by hour, pause new starts or give a job priority. Set a time limit or cancel a job.
- **Save commands.** Name jobs and their needs in `.bock.toml`.
- **Work over ssh.** Check which files will go, run from a copy of your checkout and bring results back. Reuse the build folder or forget it.
- **Pick up where you left off.** Limit how long you wait, reconnect after a break and read output while a job runs.
- **Watch the queue.** See why a job waits and compare what finished jobs asked for with what they used. Read status, history and output as JSON.

[0.3.0]: https://github.com/ericboehs/bockbock/releases/tag/v0.3.0
[0.2.0]: https://github.com/ericboehs/bockbock/releases/tag/v0.2.0
[0.1.0]: https://github.com/ericboehs/bockbock/releases/tag/v0.1.0
