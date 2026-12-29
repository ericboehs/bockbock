mod common;
use common::*;
use serde_json::{Value, json};
use std::fs;

fn result(h: &Home) -> Value {
    let history = fs::read_to_string(h.state.join("history.jsonl")).unwrap();
    let row: Value = serde_json::from_str(history.lines().last().unwrap()).unwrap();
    let dir = h
        .state
        .join("jobs")
        .join(row["job"]["id"].as_str().unwrap());
    let end: Value = serde_json::from_slice(&fs::read(dir.join("result.json")).unwrap()).unwrap();
    assert_eq!(row["result"], end);
    end
}
#[test]
fn history_summary() {
    let h = Home::new();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let old = json!({"job":{"project":"shop\n","what":"unit\u{1b}tests","cpu":1,"mem_gb":2,"since":now-300},"waited":130,"ran":60,"result":{"code":0,"reason":"command exited"}});
    let mut failed = old.clone();
    failed["job"]["project"] = json!("shop ");
    failed["job"]["what"] = json!("unit tests");
    failed["waited"] = json!(3);
    failed["ran"] = json!(120);
    failed["result"] =
        json!({"code":143,"reason":"command exited","used_cpu":3.42,"used_mem_gb":1.0});
    let mut stop = old.clone();
    stop["waited"] = json!(1);
    stop["ran"] = json!(4);
    stop["job"]["cpu"] = json!(6);
    stop["job"]["mem_gb"] = json!(10);
    stop["result"] = json!({"code":143,"reason":"cancelled","used_mem_gb":4.09});
    let mut expired = old.clone();
    expired["job"]["since"] = json!(now - 15 * 86400);
    let mut other = old.clone();
    other["job"]["project"] = json!("tools");
    other["waited"] = json!(7800);
    let path = h.state.join("history.jsonl");
    let mut data = format!("{old}\n").into_bytes();
    data.resize(8 * 1024 * 1024 + 1024, b'x');
    data.extend(b"\n\xff\n");
    data.extend(format!("{expired}\n{old}\n{{}}\n{failed}\n{stop}\n{other}\n{{").as_bytes());
    fs::write(path, data).unwrap();
    let out = h.call(&["history"], 0);
    assert_eq!(
        String::from_utf8(out.stdout).unwrap(),
        "shop     unit tests    3 runs, 1 failed, 1 stopped   waits 3s, at most 2m 10s       runs 1m 30s   asked 6 cpu 10 GB   used 3.4 cpu 4.1 GB\ntools    unit tests    1 runs, 0 failed              waits 2h 10m, at most 2h 10m   runs 1m 0s    asked 1 cpu 2 GB    used - cpu - GB\n"
    );
    let expected = json!({"version":1,"recent":[],"jobs":[{"project":"shop ","what":"unit tests","runs":3,"failed":1,"stopped":1,"waited_s":3,"waited_max_s":130,"ran_s":90,"cpu":6,"mem_gb":10,"used_cpu":3.4,"used_mem_gb":4.1},{"project":"tools","what":"unit tests","runs":1,"failed":0,"stopped":0,"waited_s":7800,"waited_max_s":7800,"ran_s":60,"cpu":1,"mem_gb":2}]});
    assert_eq!(
        h.call(&["history", "--json"], 0).stdout,
        format!("{expected}\n").as_bytes()
    );
}
#[test]
fn recent_outcomes() {
    let h = Home::new();
    assert_eq!(history(&h), json!({"version":1,"jobs":[],"recent":[]}));
    let now = now();
    let mut data = String::new();
    let mut expected = vec![];
    for (i, (code, reason, outcome, ago)) in [
        (0, "command exited", "passed", 2),
        (76, "command exited", "failed", 1),
        (143, "command exited", "failed", 1),
        (143, "cancelled", "stopped", 4),
        (76, "never started", "lost", 5),
        (127, "can't start program", "failed", 6),
    ]
    .into_iter()
    .enumerate()
    {
        let id = format!("{i:08x}");
        let ran = if i >= 4 { 0 } else { i + 1 };
        let mut line = json!({"job":{"project":"shop\t","what":"unit\ntests","since":now-20,"id":id,"cpu":2,"mem_gb":3,"warm":"hidden"},"result":{"code":code,"reason":reason},"waited":2,"ran":ran,"end":now-ago,"other":42});
        let mut row = json!({"id":id,"project":"shop ","what":"unit tests","end":now-ago,"ran_s":ran,"outcome":outcome,"cpu":2,"mem_gb":3});
        if i == 0 {
            line["job"]["label"] = json!("a\u{7f}b");
            row["label"] = json!("a b");
        } else if i == 1 {
            line["job"]["label"] = json!({"bad":true});
        }
        data.push_str(&format!("{line}\n"));
        expected.push(row);
        if i == 0 {
            for end in [now + 86400, now - 15 * 86400] {
                line["end"] = json!(end);
                data.push_str(&format!("{line}\n"));
            }
            line.as_object_mut().unwrap().remove("end");
            data.push_str(&format!("{line}\n"));
            line["end"] = json!(now);
            for bad in [json!(123), json!("zzzzzzzz")] {
                line["job"]["id"] = bad;
                data.push_str(&format!("{line}\n"));
            }
            line["job"].as_object_mut().unwrap().remove("id");
            data.push_str(&format!("{line}\n"));
        }
    }
    write(&h.state.join("history.jsonl"), &data);
    expected[..3].reverse();
    assert_eq!(
        history(&h),
        json!({"version":1,"recent":expected,"jobs":[{"project":"shop ","what":"unit tests","runs":10,"failed":2,"stopped":3,"cpu":2,"mem_gb":3,"waited_s":2,"waited_max_s":2,"ran_s":1}]})
    );
}
fn history(h: &Home) -> Value {
    serde_json::from_slice(&h.call(&["history", "--json"], 0).stdout).unwrap()
}
fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
}
#[test]
fn recent_limit() {
    let h = Home::new();
    let now = now();
    let mut data = String::new();
    let mut expected = vec![];
    for i in 0..60 {
        let id = format!("{i:08x}");
        let end = now - i;
        let job = json!({"id":id,"project":"shop","what":"build","since":end,"cpu":1,"mem_gb":2});
        let line = json!({"job":job,"result":{"code":0,"reason":"command exited"},"end":end,"waited":0,"ran":0});
        data.push_str(&format!("{line}\n"));
        expected.push(
            json!({"id":id,"project":"shop","what":"build","end":end,"ran_s":0,"outcome":"passed","cpu":1,"mem_gb":2}),
        );
    }
    write(&h.state.join("history.jsonl"), &data);
    let out = history(&h);
    assert_eq!(out["recent"], json!(expected[..50]));
    assert_eq!(out["jobs"][0]["runs"], 60);
}
#[test]
fn recent_real() {
    let h = Home::new();
    h.call(&["run", "--label", "run-mark", "--", "true"], 0);
    h.call(&["run", "--", "false"], 1);
    let mut a = h.spawn("cancelled", &[], "exec sleep 60");
    let job = h.find("cancelled");
    h.call(&["cancel", job["id"].as_str().unwrap()], 0);
    a.end(143);
    h.call(&["run", "--limit", "1s", "--", "sleep", "60"], 143);
    let out = history(&h);
    let rows = out["recent"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[3]["label"], "run-mark");
    for (row, want) in rows.iter().zip(["stopped", "stopped", "failed", "passed"]) {
        assert_eq!(row["outcome"], want);
    }
}
#[test]
fn history_long_names() {
    let h = Home::new();
    let long = "é".repeat(41);
    for name in ["a", &long] {
        h.call(&["run", "--project", name, "--what", name, "--", "true"], 0);
    }
    let out = String::from_utf8(h.call(&["history"], 0).stdout).unwrap();
    for name in ["a", &long] {
        assert!(
            out.contains(&format!("{name}    {name}    1 runs,")),
            "{out}"
        );
    }
}
#[test]
fn processor_time() {
    let h = Home::new();
    let out = h.call(
        &[
            "run",
            "--",
            "sh",
            "-c",
            r#"perl -MTime::HiRes=time -e '$t=time; while ((times)[0] < 0.8) { $a++ for 1..10000 } print time()-$t'; exit 0"#,
        ],
        0,
    );
    let end = result(&h);
    let elapsed: f64 = String::from_utf8(out.stdout).unwrap().parse().unwrap();
    assert!(
        (0.3..=1.5).contains(&(elapsed * end["used_cpu"].as_f64().unwrap())),
        "{end}"
    );
}
#[test]
fn group_memory() {
    let h = Home::new();
    h.call(
        &[
            "run",
            "--",
            "sh",
            "-c",
            r#"perl -e 'if(fork){wait;exit} $a="x" x (200*1024*1024);sleep 7' & wait"#,
        ],
        0,
    );
    let end = result(&h);
    assert!(
        (0.14..0.7).contains(&end["used_mem_gb"].as_f64().unwrap()),
        "{end}"
    );
}
#[test]
fn missing_samples() {
    let h = Home::new();
    h.call(&["run", "--", "true"], 0);
    let end = result(&h);
    assert!(end.get("used_mem_gb").is_none());
    h.call(&["pause", "1h"], 0);
    let mut a = h.spawn("waiting", &[], "true");
    let job = h.find("waiting");
    h.call(&["cancel", job["id"].as_str().unwrap()], 0);
    a.end(143);
    assert_eq!(result(&h), json!({"code":143,"reason":"cancelled"}));
    h.call(&["resume"], 0);
    let mut b = h.spawn("running", &[], "echo $$ > ready; exec sleep 60");
    h.pid("ready");
    signal(
        h.find("running")["guard"]["pid"].as_i64().unwrap() as i32,
        libc::SIGKILL,
    );
    b.end(76);
    assert!(result(&h).get("used_cpu").is_none());
}
