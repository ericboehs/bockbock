mod common;
use common::*;
use serde_json::{Value, json};
use std::{fs, io::Write, os::unix::fs::symlink};
const ID: &str = "12345678";
fn folder(h: &Home) -> std::path::PathBuf {
    h.status();
    let dir = h.state.join("jobs").join(ID);
    fs::create_dir(&dir).unwrap();
    private(&dir, 0o700);
    dir
}
#[test]
fn output_boundaries() {
    let h = Home::new();
    let dir = folder(&h);
    let file = dir.join("output");
    let check = |n: usize, state: &str, output: &str, cut: bool| {
        let out = h.call(&["output", "--json", ID, "--tail", &n.to_string()], 0);
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stdout).unwrap(),
            json!({"version":1,"id":ID,"state":state,"output":output,"cut":cut})
        );
    };
    check(10, "waiting", "", false);
    write(&dir.join("result.json"), "{}");
    check(10, "finished", "", false);
    for (data, n, text) in [
        (&b""[..], 0, ""),
        (b"abc", 0, ""),
        (b"abc", 3, "abc"),
        (b"12\nabc\nx", 6, "abc\nx"),
        (b"12\nabc\nx", 5, "abc\nx"),
        (b"12\nabc\nx", 4, "x"),
        (b"abcdef\n", 3, "ef\n"),
        (b"ab\xffc", 3, "b�c"),
        (b"abcd\r", 3, "cd\r"),
        ("é日🦀x".as_bytes(), 8, "日🦀x"),
        ("é日🦀x".as_bytes(), 7, "🦀x"),
        ("é日🦀x".as_bytes(), 3, "x"),
    ] {
        fs::write(&file, data).unwrap();
        check(n, "finished", text, data.len() > n);
    }
    let mut f = fs::File::options().append(true).open(&file).unwrap();
    f.set_len(1 << 33).unwrap();
    f.write_all(&vec![b'a'; 262144]).unwrap();
    assert_eq!(h.call(&["output", ID], 0).stdout, vec![b'a'; 65536]);
    check(262144, "finished", &"a".repeat(262144), true);
    fs::remove_file(&file).unwrap();
    symlink(dir.join("result.json"), file).unwrap();
    h.call(&["output", ID], 2);
    for bad in ["../abcde", "1234567", "123456789", "1234567z"] {
        h.call(&["output", bad], 2);
    }
    h.call(&["output", ID, "--tail", "262145"], 2);
}
#[test]
fn output_growing() {
    let h = Home::new();
    let file = folder(&h).join("output");
    let mut f = fs::File::create(file).unwrap();
    let data = vec![b'x'; 262144];
    f.write_all(&data).unwrap();
    std::thread::scope(|s| {
        let reader = s.spawn(|| h.call(&["output", "--tail", "262144", ID], 0));
        for _ in 0..2000 {
            if reader.is_finished() {
                break;
            }
            f.write_all(&data[..4096]).unwrap();
            std::thread::sleep(std::time::Duration::from_micros(100));
        }
        assert_eq!(reader.join().unwrap().stdout, data);
    });
}
