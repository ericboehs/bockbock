pub fn valid_program(s: &str) -> bool {
    s.len() <= 40
        && s.as_bytes().first().is_some_and(u8::is_ascii_alphanumeric)
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._+-".contains(&b))
}

fn duration(word: &str) -> bool {
    let n = word.strip_suffix(['s', 'm', 'h', 'd']).unwrap_or(word);
    n.bytes().any(|b| b.is_ascii_digit())
        && n.matches('.').count() <= 1
        && n.bytes().all(|b| b.is_ascii_digit() || b == b'.')
}

pub(super) fn program(args: &[String]) -> Option<String> {
    let mut shell = false;
    let builtins = "time cd if for while set export exit read case until source return unset exec eval command builtin alias local declare trap wait shift break continue do then else fi done \
                    umask ulimit readonly getopts type jobs bg fg hash times let pushd popd dirs shopt setopt : . [";
    let mut words = args.iter().map(String::as_str).collect::<Vec<_>>();
    let mut args = words.as_slice();
    for _ in 0..8 {
        let word = *args.split_off_first()?;
        if word.starts_with('-')
            || word.contains(['=', ':', '@'])
            || shell && builtins.split(' ').any(|s| s == word)
        {
            return None;
        }
        let cmd = word.rsplit('/').next()?;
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
                shell = true;
                let external = ["echo", "printf", "test", "true", "false", "pwd"];
                if external.contains(args.first()?) {
                    return None;
                }
            }
            "bundle" | "mise" if args.first().is_some_and(|s| s.starts_with('-')) => return None,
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
                        | ("timeout", "-s")
                        | ("caffeinate", "-t")
                        | ("xcrun", "--sdk") => 1,
                        ("timeout", "-k") if duration(args.first()?) => 1,
                        ("nice", _) if tail.bytes().all(|b| b.is_ascii_digit()) => 0,
                        ("caffeinate", _) if tail.chars().all(|c| "dimsu".contains(c)) => 0,
                        ("env", "-i") | ("time", "-p") | ("npx", "--yes") => 0,
                        _ => return None,
                    };
                    args = args.get(values..)?;
                }
                if cmd == "timeout" && !duration(args.split_off_first()?) {
                    return None;
                }
                if cmd == "npx" && !valid_program(args.first()?) {
                    return None;
                }
                while cmd == "env" && args.first()?.contains('=') {
                    args = &args[1..];
                }
            }
            _ if valid_program(cmd) && cmd.contains(|c: char| c.is_ascii_alphabetic()) => {
                return Some(cmd.to_owned());
            }
            _ => return None,
        }
    }
    None
}

#[test]
fn program_shell_words() {
    check([
        ("bash -c time TOKEN=/studio/abc123 /usr/bin/true", None),
        (
            "bash -c time FILE=/studio/timeout /usr/bin/true abc123",
            None,
        ),
        ("bash -c time echo abc123", None),
        ("bash -c time exec cargo", None),
        ("bash -c time -p cd shop", None),
        ("bash -c time true", None),
        ("bash -c exec time cargo", None),
        ("bash -c env time cargo", None),
        ("bash -c /usr/bin/time -p cargo", Some("cargo")),
        ("time -p cargo", Some("cargo")),
        ("zsh -c exec VAR=/studio/abc123 /usr/bin/true", None),
        ("TOKEN=/studio/abc123 true", None),
        ("FILE=/studio/timeout 1 abc123", None),
        ("nice shop:/studio/abc123", None),
        ("@studio/timeout 1 abc123", None),
        ("bash -c exec env FOO=x cargo", Some("cargo")),
        ("bash -c env true", Some("true")),
        ("bash -c /bin/echo", Some("echo")),
        ("bash -c pwd", None),
        ("bash -c umask 022", None),
        ("bash -c ulimit -n", None),
        ("bash -c readonly TOKEN=abc123", None),
        ("bash -c getopts abc123 opt", None),
        ("bash -c type cargo", None),
        ("bash -c jobs", None),
        ("bash -c exec env nice -19 jobs", None),
    ]);
    for word in "bg fg hash times let pushd popd dirs shopt setopt : . [".split(' ') {
        check([(&format!("bash -c exec {word} shop"), None)]);
    }
}

#[test]
fn program_packages() {
    check([
        ("npx --yes cargo", Some("cargo")),
        ("npx --yes https://shop.invalid/build/abc123", None),
        ("npx --yes @studio/timeout cmd abc123", None),
        ("npx ./studio/timeout 1 abc123", None),
        ("npx --yes ./studio/abc123", None),
        ("npx @shop/tool", None),
        ("npx shop/tool", None),
        ("npx cargo@1", None),
    ]);
}

#[test]
fn program_wrapper_syntax() {
    check([
        ("timeout bad abc123", None),
        ("timeout -k bad 1 abc123", None),
        ("timeout .s abc123", None),
        ("timeout 1.2.3 abc123", None),
        ("timeout 2ms abc123", None),
        ("timeout 1.5s cargo", Some("cargo")),
        ("timeout 2m cargo", Some("cargo")),
        ("timeout 3h cargo", Some("cargo")),
        ("timeout 4d cargo", Some("cargo")),
        ("timeout --signal=KILL 10 cargo", None),
        ("bundle --weird abc123 exec cargo", None),
        ("mise --weird abc123 exec -- cargo", None),
        ("bundle install", Some("bundle")),
        ("mise install", Some("mise")),
    ]);
}

#[test]
fn program_needs_letter() {
    check([("7", None), ("nice 10 cargo", None), ("bin/1.2", None)]);
}

#[test]
fn program_guesses() {
    check([
        ("tools/c++-1.2_a abc123", Some("c++-1.2_a")),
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
    ]);
}

#[cfg(test)]
fn check<const N: usize>(rows: [(&str, Option<&str>); N]) {
    for (command, expected) in rows {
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
