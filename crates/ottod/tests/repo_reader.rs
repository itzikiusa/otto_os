//! `ottod repo-reader`, the real binary: one task on stdin, JSON lines on
//! stdout. It never boots the daemon.
use std::io::{Read, Write};
use std::process::{Command, Stdio};

use serde_json::{json, Value};

/// What the reader says to `task`, and whether it ended well. Its stdin stays
/// open until it has answered: closing it means the daemon is gone.
fn ask(task: &Value) -> (Vec<Value>, bool) {
    let mut child = Command::new(env!("CARGO_BIN_EXE_ottod"))
        .arg(otto_apirepo::reader::CHILD_ARG)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    writeln!(stdin, "{task}").unwrap();
    let mut said = String::new();
    let mut stdout = child.stdout.take().unwrap();
    stdout.read_to_string(&mut said).unwrap();
    let ended_well = child.wait().unwrap().success();
    drop(stdin);
    let said = said.lines().map(|l| serde_json::from_str(l).unwrap());
    (said.collect(), ended_well)
}

// Synchronous subprocess integration test; no Tokio worker is blocked.
#[allow(clippy::disallowed_methods)]
#[test]
fn the_reader_answers_with_its_progress_and_the_document() {
    let root = std::env::temp_dir().join(format!("otto-repo-reader-test-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _cleanup = Cleanup(root.clone());
    let spec = "openapi: 3.0.3
info: {title: Shop, version: '1'}
paths:
  /items:
    get:
      responses: {'200': {description: ok}}
";
    std::fs::write(root.join("openapi.yaml"), spec).unwrap();

    let (said, ended_well) = ask(&json!({"repo": {"root": root, "docs": null}}));
    assert!(ended_well);
    let (result, progress) = said.split_last().unwrap();
    assert!(!progress.is_empty());
    assert!(progress.iter().all(|m| m["progress"]["step"].is_string()));
    let result = &result["repo"];
    assert!(result["spec"]["paths"]["/items"]["get"].is_object());
    assert_eq!(result["report"]["spec_file"], "openapi.yaml");

    let (said, _) = ask(&json!({"repo": {"root": root.join("gone"), "docs": null}}));
    let why = said[0]["failed"].as_str().unwrap();
    assert!(why.contains("is not a folder that can be read"), "{why}");

    let (said, _) = ask(&json!({"spec": spec}));
    assert_eq!(said[0]["spec"]["info"]["title"], "Shop");

    let main = r#"package main

import "net/http"

func main() {
	http.HandleFunc("/items", items)
}

func items(w http.ResponseWriter, r *http.Request) {}
"#;
    std::fs::write(root.join("main.go"), main).unwrap();
    let (said, ended_well) = ask(&json!({"go_routes": {"root": root, "files": ["main.go"]}}));
    assert!(ended_well);
    assert_eq!(said[0]["go_routes"]["routes"][0]["path"], "/items");

    let (said, ended_well) = ask(&json!("nonsense"));
    assert!(said.is_empty() && !ended_well);
}

/// The daemon holds the reader's stdin. When it is gone, however it ended, the
/// reader ends too, also in the middle of a file that never comes.
#[cfg(unix)]
#[allow(clippy::disallowed_methods)]
#[test]
fn the_reader_ends_with_the_daemon() {
    use std::time::{Duration, Instant};

    let root = std::env::temp_dir().join(format!("otto-repo-reader-gone-{}", std::process::id()));
    std::fs::create_dir(&root).unwrap();
    // Opening a pipe that nobody writes to waits for ever.
    let made = Command::new("mkfifo").arg(root.join("main.go")).status();
    assert!(made.unwrap().success());
    let mut child = Command::new(env!("CARGO_BIN_EXE_ottod"))
        .arg(otto_apirepo::reader::CHILD_ARG)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    let task = json!({"go_routes": {"root": root, "files": ["main.go"]}});
    writeln!(stdin, "{task}").unwrap();
    std::thread::sleep(Duration::from_millis(700));
    let before = child.try_wait().unwrap();
    drop(stdin);
    let asked = Instant::now();
    let mut after = None;
    while after.is_none() && asked.elapsed() < Duration::from_secs(20) {
        std::thread::sleep(Duration::from_millis(20));
        after = child.try_wait().unwrap();
    }
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(&root);
    assert!(before.is_none(), "it did not wait for the file: {before:?}");
    assert_eq!(after.and_then(|status| status.code()), Some(1));
}
