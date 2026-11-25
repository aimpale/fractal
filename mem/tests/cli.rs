use serde_json::Value;
use std::process::Command;
use tempfile::TempDir;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_fractal-mem")
}

fn run(args: &[&str]) -> Value {
    let out = Command::new(bin()).args(args).output().unwrap();
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    if !out.status.success() {
        panic!(
            "cli failed: {:?}\nstdout={text}\nstderr={}",
            out.status,
            String::from_utf8_lossy(&out.stderr)
        );
    }
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("bad json: {e}\n{text}"))
}

#[test]
fn cli_roundtrip_is_utf8_and_json_on_windows() {
    let dir = TempDir::new().unwrap();
    let db = dir.path().join("store.db").to_string_lossy().to_string();
    let project = dir.path().join("Проект Ёлка").to_string_lossy().to_string();
    let init = run(&["init", "--db", &db, "--json"]);
    assert_eq!(init["ok"], true);
    let sqlite = init["data"]["engine"]["sqlite_version"].as_str().unwrap();
    let parts: Vec<u32> = sqlite.split('.').map(|x| x.parse().unwrap()).collect();
    assert!(parts.len() == 3 && (parts[0], parts[1], parts[2]) >= (3, 53, 2), "unsupported SQLite {sqlite}");
    assert_eq!(init["data"]["engine"]["fts_secure_delete"], true);

    let r = run(&[
        "remember",
        "--db",
        &db,
        "--project",
        &project,
        "--text",
        "Проект использует SQLite; пароль=SuperSecret123.",
        "--json",
    ]);
    assert_eq!(r["ok"], true);
    let id = r["data"]["id"].as_str().unwrap().to_string();
    assert!(!r["data"]["body"].as_str().unwrap().contains("SuperSecret123"));

    let q = run(&[
        "recall",
        "--db",
        &db,
        "--project",
        &project,
        "--query",
        "какая база используется",
        "--json",
    ]);
    assert!(q["data"]["text"].as_str().unwrap().contains("SQLite"));
    assert_eq!(q["data"]["memory_ids"][0], id);

    let f = run(&["forget", "--db", &db, "--id", &id, "--json"]);
    assert_eq!(f["data"]["db_deleted"], true);
    let q2 = run(&[
        "recall",
        "--db",
        &db,
        "--project",
        &project,
        "--query",
        "какая база используется",
        "--json",
    ]);
    assert!(q2["data"]["text"].as_str().unwrap().is_empty());

    let v = run(&["verify", "--db", &db, "--json"]);
    assert_eq!(v["data"]["ok"], true);
}
