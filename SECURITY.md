# Security

Report a security problem privately with [Report a vulnerability](https://github.com/ericboehs/bockbock/security/advisories/new). Don't open a public issue. Include the version, operating system and steps to reproduce it. Leave out secrets.

Only the latest version gets security fixes.

Please report problems such as a copy writing outside the project, a blocked file name getting through, or another account being able to read private job files because of a bug in `bock`.

By design:

- Jobs run as you. They aren't protected from each other. Whoever can log in as you can run anything you can.
- `bock` filters file names, not contents. A secret in an ordinary file goes with it. Check `bock files` before sending a project.
