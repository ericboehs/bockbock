use super::*;
use std::os::unix::fs::OpenOptionsExt;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    jobs: BTreeMap<String, toml::Value>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Definition {
    run: Vec<String>,
    what: Option<String>,
    cpu: Option<u64>,
    mem_gb: Option<u64>,
    #[serde(rename = "use")]
    thing: Option<String>,
    on: Option<String>,
    #[serde(default)]
    bring: Vec<String>,
    limit: Option<String>,
    night: Option<bool>,
    alone: Option<bool>,
}
fn load(name: &str) -> Result<Definition> {
    let out = crate::files::git_command()
        .args(["rev-parse", "--show-toplevel"])
        .output()?;
    if !out.status.success() {
        return Err("named jobs require a git repository".into());
    }
    let root = std::str::from_utf8(&out.stdout)?;
    env::set_current_dir(root.strip_suffix('\n').unwrap_or(root))?;
    let f = fs::File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(".bock.toml")?;
    let mut data = String::new();
    if !f.metadata()?.is_file() || f.take(1_000_001).read_to_string(&mut data)? > 1_000_000 {
        return Err("expected a regular file of at most 1 MB".into());
    }
    let File { jobs } = toml::from_str(&data)?;
    let mut selected = None;
    for (key, value) in &jobs {
        let d: Definition = value
            .clone()
            .try_into()
            .map_err(|e| format!("jobs.{key}: {e}"))?;
        if key.is_empty()
            || key.starts_with(['-', '.'])
            || !key
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
        {
            return Err(format!("invalid job name jobs.{key}").into());
        }
        if d.run.first().is_none_or(String::is_empty) || d.run.iter().any(|s| s.contains('\0')) {
            return Err(format!("jobs.{key}.run: expected a program").into());
        }
        if d.cpu == Some(0) || d.mem_gb == Some(0) {
            return Err(format!("jobs.{key}: cpu and mem_gb must be positive").into());
        }
        if d.thing.as_deref().is_some_and(|n| !thing(n)) {
            return Err(format!("jobs.{key}.use: invalid thing name").into());
        }
        if d.what.as_ref().is_some_and(|w| w.chars().count() > 128) {
            return Err(format!("jobs.{key}.what: at most 128 characters").into());
        }
        if let Some(host) = &d.on {
            wire::check_host(host).map_err(|e| format!("jobs.{key}.on: {e}"))?;
        }
        if let Some(limit) = &d.limit {
            duration("limit", limit).map_err(|e| format!("jobs.{key}.limit: {e}"))?;
        }
        if key == name {
            selected = Some(d);
        }
    }
    selected.ok_or_else(|| {
        format!(
            "unknown job {name}; available: {}",
            jobs.into_keys().collect::<Vec<_>>().join(", ")
        )
        .into()
    })
}
pub(super) fn apply(o: &mut Options, name: String, here: bool) -> Result<()> {
    let mut d = load(&name).map_err(|e| format!(".bock.toml jobs.{name}: {e}"))?;
    if !here
        && o.on.is_none()
        && let Some(host) = d.on
    {
        let _ = writeln!(io::stderr(), "bock: sending to {host}, named in .bock.toml");
        o.on = Some(host);
    }
    if o.on.is_some() && !o.no_copy && o.bring.is_empty() {
        o.bring = d.bring;
    }
    o.what = o
        .what
        .take()
        .or(d.what)
        .or_else(|| Some(name.chars().take(128).collect()));
    o.cpu = o.cpu.or(d.cpu);
    o.mem = o.mem.or(d.mem_gb);
    o.thing = o.thing.take().or(d.thing);
    o.alone |= d.alone.unwrap_or(false);
    if o.priority == Priority::Normal && d.night == Some(true) {
        o.priority = Priority::Night;
    }
    if o.limit.is_zero()
        && let Some(limit) = d.limit
    {
        o.limit = duration("limit", &limit)?;
    }
    d.run.append(&mut o.args);
    o.args = d.run;
    Ok(())
}
