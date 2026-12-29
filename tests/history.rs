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
fn processor_time() {
    let h = Home::new();
    h.call(
        &[
            "run",
            "--",
            "sh",
            "-c",
            r#"perl -e 'while ((times)[0] < 0.8) { $a++ for 1..10000 }'; exit 0"#,
        ],
        0,
    );
    let end = result(&h);
    assert!(
        (0.1..=1.5).contains(&end["used_cpu"].as_f64().unwrap()),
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
            r#"perl -e 'if(fork){wait;exit} $a="x" x (200*1024*1024);sleep 3' & wait"#,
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
