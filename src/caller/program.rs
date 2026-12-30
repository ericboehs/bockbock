pub fn valid_program(s: &str) -> bool {
    s.len() <= 40
        && s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
}

pub(super) fn program(args: &[String]) -> Option<String> {
    let mut words = args.iter().map(String::as_str).collect::<Vec<_>>();
    let mut args = words.as_slice();
    for _ in 0..8 {
        let word = *args.split_off_first()?;
        let cmd = word.rsplit('/').next().filter(|_| !word.starts_with('-'))?;
        match cmd {
            "sh" | "bash" | "dash" | "zsh" => {
                let flags = args.split_off_first()?.strip_prefix('-')?;
                let script = *args.split_off_first()?;
                if !flags.contains('c')
                    || !flags.chars().all(|c| "celux".contains(c))
                    || script.contains(|c: char| c.is_ascii_control() || ";|&<>()`".contains(c))
                {
                    return None;
                }
                let plain = |s: &&str| !s.contains(|c| "\\\"'$*?[#{}".contains(c));
                words = script.split_ascii_whitespace().take_while(plain).collect();
                args = &words;
                while let Some((name, _)) = args.first()?.split_once('=') {
                    if name.is_empty()
                        || name.starts_with(char::is_numeric)
                        || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    {
                        return None;
                    }
                    args = &args[1..];
                }
                args = args.strip_prefix(&["exec"]).unwrap_or(args);
                let builtins = "cd if for while test set export echo true false exit read case until source return printf unset exec eval command builtin alias local declare trap wait shift break continue do then else fi done";
                if builtins.split(' ').any(|s| Some(&s) == args.first()) {
                    return None;
                }
            }
            "bundle" if args.first() == Some(&"exec") => args = &args[1..],
            "mise" if matches!(args.first(), Some(&"exec" | &"x")) => {
                let i = args.iter().position(|s| s.starts_with('-'))?;
                args = args[i..].strip_prefix(&["--"])?;
            }
            "env" | "nice" | "nohup" | "time" | "timeout" | "caffeinate" | "xcrun" | "npx" => {
                while args.first()?.starts_with('-') {
                    let opt = *args.split_off_first()?;
                    let tail = opt.get(1..).filter(|s| !s.is_empty())?;
                    let values = match (cmd, opt) {
                        ("nice", "-n")
                        | ("env", "-u")
                        | ("timeout", "-k" | "-s")
                        | ("caffeinate", "-t")
                        | ("xcrun", "--sdk") => 1,
                        ("nice", _) if tail.bytes().all(|b| b.is_ascii_digit()) => 0,
                        ("caffeinate", _) if tail.chars().all(|c| "dimsu".contains(c)) => 0,
                        ("env", "-i") | ("time", "-p") | ("npx", "--yes") => 0,
                        _ => return None,
                    };
                    args = args.get(values..)?;
                }
                args = args.get(usize::from(cmd == "timeout")..)?;
                while cmd == "env" && args.first()?.contains('=') {
                    args = &args[1..];
                }
            }
            _ => return valid_program(cmd).then(|| cmd.to_owned()),
        }
    }
    None
}

#[test]
fn program_guesses() {
    for (command, expected) in [
        ("tools/c++-1.2_a abc123", Some("c++-1.2_a")),
        ("7", Some("7")),
        (
            "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            Some("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"),
        ),
        ("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa", None),
        ("_cargo", None),
        ("é", None),
        ("bin/", None),
        ("env TOKEN=abc123 cargo test", Some("cargo")),
        (
            "env -i -u NAME TOKEN=abc123 nice -n 10 nohup time -p cargo",
            Some("cargo"),
        ),
        ("nice -19 cargo", Some("cargo")),
        ("timeout -k 5 -s TERM 60 cargo", Some("cargo")),
        (
            "caffeinate -dimsu -t 60 xcrun --sdk shop npx --yes cargo",
            Some("cargo"),
        ),
        ("bundle exec rake", Some("rake")),
        ("mise exec ruby@3 -- bundle exec rake", Some("rake")),
        ("mise x -- cargo", Some("cargo")),
        ("sh -c TOKEN=abc123 cargo test", Some("cargo")),
        (
            "bash -lc exec env X=y nice -19 bin/cargo test",
            Some("cargo"),
        ),
        ("dash -ec cargo", Some("cargo")),
        ("zsh -c cargo", Some("cargo")),
        ("env", None),
        ("env -u abc123", None),
        ("env TOKEN=abc123", None),
        ("nice -n 10", None),
        ("nohup", None),
        ("time -p", None),
        ("timeout 60", None),
        ("timeout -s TERM 60", None),
        ("caffeinate -t 60", None),
        ("xcrun --sdk abc123", None),
        ("npx --yes", None),
        ("bundle exec", None),
        ("mise x ruby", None),
        ("mise exec ruby --", None),
        ("mise x --weird abc123 -- cargo", None),
        ("nice --weird abc123 cargo", None),
        ("env -S abc123 cargo", None),
        ("time -o abc123 cargo", None),
        ("timeout --weird abc123 cargo", None),
        ("caffeinate -w abc123 cargo", None),
        ("xcrun -f abc123", None),
        ("npx -p abc123 cargo", None),
        ("bundle exec --weird abc123 cargo", None),
        ("env env env env env env env env cargo", None),
        ("bash script abc123", None),
        ("sh", None),
        ("sh -c", None),
        ("bash -oc abc123 cargo", None),
        ("sh -c 'cargo'", None),
        ("sh -c $CMD", None),
        ("sh -c cargo \"$ARG\"", Some("cargo")),
        ("sh -c X='a abc123 b' cargo", None),
        ("sh -c bad-name=x abc123", None),
        ("sh -c exec", None),
        ("sh -c cd abc123", None),
        ("sh -c if abc123", None),
        ("sh -c for abc123", None),
        ("sh -c while abc123", None),
        ("sh -c test abc123", None),
        ("sh -c set abc123", None),
        ("sh -c export abc123", None),
        ("sh -c echo abc123", None),
        ("sh -c true abc123", None),
        ("sh -c cargo;abc123", None),
        ("sh -c cargo|abc123", None),
        ("sh -c cargo&abc123", None),
        ("sh -c cargo<abc123", None),
        ("sh -c cargo>abc123", None),
        ("sh -c cargo(abc123", None),
        ("sh -c cargo)abc123", None),
        ("sh -c cargo`abc123", None),
        ("sh -c cargo\nabc123", None),
    ] {
        let shell = matches!(
            command.split(' ').next(),
            Some("sh" | "dash" | "bash" | "zsh")
        );
        let args = command
            .splitn(if shell { 3 } else { usize::MAX }, ' ')
            .map(String::from)
            .collect::<Vec<_>>();
        assert_eq!(program(&args).as_deref(), expected, "{command:?}");
    }
}
