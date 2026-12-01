//! Live checks for "Attach to process…" and the Memory / Disassembly views,
//! against the real debuggers (all #[ignore]d: they need the tools on PATH).
//!
//! OTTO_LIVE_DATA=<throwaway data dir> (CodeLLDB under toolchains/cpp/dap is
//! used when present, else lldb-dap; a venv with debugpy at
//! toolchains/python/dap):
//! cargo test -p otto-ide --test attach_memory_live -- --ignored --nocapture --test-threads=1

#![allow(clippy::disallowed_methods)] // fixture builds and process checks in a live test

use crate::common;

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use crate::common::{
    build_test_app, build_test_app_as, ensure_bins_or_skip, non_root_user, send_json,
};
use axum::http::{Method, StatusCode};
use axum::Router;
use serde_json::{json, Value};

const PAUSE: Duration = Duration::from_secs(90);

fn data_dir(tmp: &Path) -> PathBuf {
    std::env::var("OTTO_LIVE_DATA")
        .map(PathBuf::from)
        .unwrap_or_else(|_| tmp.join("data"))
}

async fn app_in(tmp: &Path) -> Router {
    build_test_app(data_dir(tmp), &tmp.join("state.db")).await.1
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port()
}

/// Never connects: debugpy's adapter takes the first client that does as its one client.
async fn wait_port(port: u16) {
    let end = Instant::now() + Duration::from_secs(30);
    let listening = || {
        Command::new("/usr/sbin/lsof")
            .args(["-nP", &format!("-iTCP:{port}"), "-sTCP:LISTEN"])
            .output()
            .is_ok_and(|o| o.status.success())
    };
    while !listening() {
        assert!(Instant::now() < end, "nothing listens on {port}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

/// A debuggee that is killed when the test ends, also when it fails.
struct Debuggee(Child);

impl std::ops::Deref for Debuggee {
    type Target = Child;
    fn deref(&self) -> &Child {
        &self.0
    }
}

impl std::ops::DerefMut for Debuggee {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.0
    }
}

impl Drop for Debuggee {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn(cmd: &mut Command) -> Debuggee {
    Debuggee(
        cmd.stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn debuggee"),
    )
}

fn alive(pid: u32) -> bool {
    Command::new("kill")
        .args(["-0", &pid.to_string()])
        .status()
        .unwrap()
        .success()
}

async fn start(
    app: &Router,
    root: &Path,
    language: &str,
    launch: Value,
    bp: (&Path, u32),
) -> String {
    let (st, body) = send_json(
        app,
        Method::POST,
        "/ide/debug/sessions",
        Some(json!({
            "target": { "kind": "local", "root": root },
            "language": language,
            "launch": launch,
            "breakpoints": [{ "path": bp.0, "line": bp.1 }],
        })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "start {language}: {body}");
    body["session"]["id"].as_str().unwrap().to_string()
}

async fn snapshot(app: &Router, sid: &str) -> Value {
    let (st, body) = send_json(
        app,
        Method::GET,
        &format!("/ide/debug/sessions/{sid}"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    body["session"].clone()
}

async fn wait_state(app: &Router, sid: &str, want: &[&str]) -> Value {
    let end = Instant::now() + PAUSE;
    loop {
        let s = snapshot(app, sid).await;
        let state = s["state"].as_str().unwrap_or("");
        if want.contains(&state) {
            return s;
        }
        if matches!(state, "terminated" | "error") {
            panic!(
                "session ended: state={state} error={} output={}",
                s["error"],
                output(&s)
            );
        }
        assert!(
            Instant::now() < end,
            "timed out waiting for {want:?}: state={state}"
        );
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
}

fn output(s: &Value) -> String {
    s["output"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|e| e["text"].as_str())
                .collect::<String>()
        })
        .unwrap_or_default()
}

/// The first scope's variable names and values.
async fn locals(app: &Router, sid: &str, s: &Value) -> Vec<(String, String, Value)> {
    let r = s["scopes"][0]["variables_reference"].as_i64().unwrap_or(0);
    let (st, body) = send_json(
        app,
        Method::POST,
        &format!("/ide/debug/sessions/{sid}/variables"),
        Some(json!({ "variables_reference": r })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "variables: {body}");
    body["variables"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| {
            (
                v["name"].as_str().unwrap_or("").to_string(),
                v["value"].as_str().unwrap_or("").to_string(),
                v["memory_reference"].clone(),
            )
        })
        .collect()
}

/// Paused at the breakpoint with `doubled` in scope; Stop detaches and the
/// program keeps running.
async fn check_attach(app: &Router, sid: &str, line: u32, pid: u32, label: &str) {
    let s = wait_state(app, sid, &["paused"]).await;
    assert_eq!(s["paused_line"], line, "{label}: {}", s["paused_file"]);
    let vars = locals(app, sid, &s).await;
    let doubled = vars.iter().find(|v| v.0 == "doubled").map(|v| v.1.clone());
    println!(
        "{label}: adapter={} paused {}:{} doubled={doubled:?}",
        s["adapter"], s["paused_file"], s["paused_line"]
    );
    assert!(
        doubled.is_some(),
        "{label}: locals {:?}",
        vars.iter().map(|v| &v.0).collect::<Vec<_>>()
    );
    let (st, body) = send_json(
        app,
        Method::POST,
        &format!("/ide/debug/sessions/{sid}/command"),
        Some(json!({ "action": "stop" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{label} stop: {body}");
    wait_state(app, sid, &["terminated"]).await;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(alive(pid), "{label}: Stop must detach, not end pid {pid}");
    println!("{label}: stopped (detached); pid {pid} still running");
}

fn write(dir: &Path, name: &str, text: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, text).unwrap();
    p.canonicalize().unwrap()
}

fn run(cmd: &mut Command) {
    let out = cmd.output().expect("run");
    assert!(
        out.status.success(),
        "{:?}: {}",
        cmd,
        String::from_utf8_lossy(&out.stderr)
    );
}

#[tokio::test]
#[ignore]
async fn live_process_list_is_the_root_users_own() {
    let tmp = tempfile::tempdir().unwrap();
    let app = app_in(tmp.path()).await;
    let mut child = spawn(Command::new("sleep").arg("60"));
    let (st, body) = send_json(&app, Method::GET, "/ide/debug/processes", None).await;
    assert_eq!(st, StatusCode::OK);
    let me = body["processes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["pid"] == child.id())
        .cloned();
    println!(
        "process list: {} entries; child = {me:?}",
        body["processes"].as_array().unwrap().len()
    );
    assert_eq!(me.unwrap()["command"], "sleep 60");
    let (_, other) = build_test_app_as(
        tmp.path().join("d2"),
        &tmp.path().join("s2.db"),
        non_root_user("u_member"),
        vec![tmp.path().to_path_buf()],
    )
    .await;
    let (st2, _) = send_json(&other, Method::GET, "/ide/debug/processes", None).await;
    assert_eq!(st2, StatusCode::FORBIDDEN);
    let _ = child.kill();
    let _ = child.wait();
}

const GO_SPIN: &str = "package main\n\nimport (\n\t\"fmt\"\n\t\"time\"\n)\n\nfunc tick(i int) int {\n\tdoubled := i * 2\n\treturn doubled\n}\n\nfunc main() {\n\tfor i := 0; ; i++ {\n\t\tfmt.Println(\"tick\", tick(i))\n\t\ttime.Sleep(200 * time.Millisecond)\n\t}\n}\n";

#[tokio::test]
#[ignore]
async fn live_attach_go_by_pid_and_by_port() {
    if !ensure_bins_or_skip(&["go", "dlv"]) {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("go");
    std::fs::create_dir_all(&ws).unwrap();
    write(&ws, "go.mod", "module example.com/spin\n\ngo 1.21\n");
    let src = write(&ws, "main.go", GO_SPIN);
    let ws = ws.canonicalize().unwrap();
    run(Command::new("go")
        .args(["build", "-gcflags=all=-N -l", "-o", "spin", "."])
        .current_dir(&ws));
    let app = app_in(tmp.path()).await;

    let mut child = spawn(Command::new(ws.join("spin")).current_dir(&ws));
    tokio::time::sleep(Duration::from_millis(300)).await;
    let sid = start(
        &app,
        &ws,
        "go",
        json!({ "program": "", "cwd": ws, "attach_pid": child.id() }),
        (&src, 10),
    )
    .await;
    check_attach(&app, &sid, 10, child.id(), "go pid").await;
    let _ = child.kill();
    let _ = child.wait();

    let port = free_port();
    let mut dlv = spawn(
        Command::new(common::find_bin("dlv").unwrap())
            .args([
                "exec",
                "--headless",
                "--accept-multiclient",
                "--continue",
                &format!("--listen=127.0.0.1:{port}"),
                "./spin",
            ])
            .current_dir(&ws),
    );
    wait_port(port).await;
    // dlv --continue resumes the program a moment after it listens; attaching inside that
    // moment races its own continue (configurationDone: "Unable to process").
    tokio::time::sleep(Duration::from_secs(1)).await;
    let sid = start(
        &app,
        &ws,
        "go",
        json!({ "program": "", "cwd": ws, "attach_port": port }),
        (&src, 10),
    )
    .await;
    check_attach(&app, &sid, 10, dlv.id(), "go port").await;
    let _ = dlv.kill();
    let _ = dlv.wait();
    // dlv exec's own debuggee outlives a killed dlv.
    let _ = Command::new("pkill")
        .arg("-f")
        .arg(ws.join("spin"))
        .status();
}

const PY_SPIN: &str = "import time\ndef tick(i):\n    doubled = i * 2\n    return doubled\ni = 0\nwhile True:\n    tick(i)\n    i += 1\n    time.sleep(0.2)\n";

/// Otto's managed debugpy venv (`<data>/toolchains/python/dap`, a real venv).
fn managed_debugpy(tmp: &Path) -> Option<PathBuf> {
    Some(data_dir(tmp).join("toolchains/python/dap/bin/python")).filter(|p| p.is_file())
}

#[tokio::test]
#[ignore]
async fn live_attach_python_by_port() {
    let tmp = tempfile::tempdir().unwrap();
    let Some(py) = managed_debugpy(tmp.path()) else {
        eprintln!("skip: no <data>/toolchains/python/dap venv with debugpy");
        return;
    };
    let ws = tmp.path().join("py");
    std::fs::create_dir_all(&ws).unwrap();
    let src = write(&ws, "spin.py", PY_SPIN);
    let ws = ws.canonicalize().unwrap();
    let app = app_in(tmp.path()).await;

    let port = free_port();
    let child = spawn(
        Command::new(&py)
            .args(["-m", "debugpy", "--listen", &format!("127.0.0.1:{port}")])
            .arg(&src)
            .current_dir(&ws),
    );
    wait_port(port).await;
    let sid = start(
        &app,
        &ws,
        "python",
        json!({ "program": "", "cwd": ws, "attach_port": port }),
        (&src, 4),
    )
    .await;
    check_attach(&app, &sid, 4, child.id(), "python port").await;
}

const JAVA_SPIN: &str = "public class Spin {\n  static int tick(int i) {\n    int doubled = i * 2;\n    return doubled;\n  }\n  public static void main(String[] a) throws Exception {\n    for (int i = 0; ; i++) { tick(i); Thread.sleep(200); }\n  }\n}\n";

#[tokio::test]
#[ignore]
async fn live_attach_jvm_by_port() {
    if !ensure_bins_or_skip(&["java", "javac"]) {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("jvm");
    std::fs::create_dir_all(&ws).unwrap();
    let src = write(&ws, "Spin.java", JAVA_SPIN);
    let ws = ws.canonicalize().unwrap();
    run(Command::new("javac")
        .args(["-g", "Spin.java"])
        .current_dir(&ws));
    let app = app_in(tmp.path()).await;
    let port = free_port();
    let mut child = spawn(
        Command::new("java")
            .arg(format!(
                "-agentlib:jdwp=transport=dt_socket,server=y,suspend=n,address=127.0.0.1:{port}"
            ))
            .args(["-cp", ".", "Spin"])
            .current_dir(&ws),
    );
    wait_port(port).await;
    let sid = start(
        &app,
        &ws,
        "java",
        json!({ "program": "", "cwd": ws, "attach_port": port }),
        (&src, 4),
    )
    .await;
    check_attach(&app, &sid, 4, child.id(), "jvm port").await;
    let _ = child.kill();
    let _ = child.wait();
}

const NODE_SPIN: &str = "function tick(i) {\n  const doubled = i * 2;\n  return doubled;\n}\nlet i = 0;\nsetInterval(() => tick(i++), 200);\n";

#[tokio::test]
#[ignore]
async fn live_attach_node_by_port() {
    if !ensure_bins_or_skip(&["node"]) {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("node");
    std::fs::create_dir_all(&ws).unwrap();
    let src = write(&ws, "spin.js", NODE_SPIN);
    let ws = ws.canonicalize().unwrap();
    let app = app_in(tmp.path()).await;
    let port = free_port();
    let mut child = spawn(
        Command::new("node")
            .arg(format!("--inspect=127.0.0.1:{port}"))
            .arg(&src)
            .current_dir(&ws),
    );
    wait_port(port).await;
    let sid = start(
        &app,
        &ws,
        "javascript",
        json!({ "program": "", "cwd": ws, "attach_port": port }),
        (&src, 3),
    )
    .await;
    check_attach(&app, &sid, 3, child.id(), "node port").await;
    let _ = child.kill();
    let _ = child.wait();
}

const CPP_SPIN: &str = "#include <chrono>\n#include <thread>\nint tick(int i) {\n  int buf[4] = {0x11223344, 0x55667788, i, i * 2};\n  int doubled = buf[3];\n  return doubled;\n}\nint main() {\n  for (int i = 0;; i++) {\n    tick(i);\n    std::this_thread::sleep_for(std::chrono::milliseconds(200));\n  }\n}\n";

#[tokio::test]
#[ignore]
async fn live_attach_native_by_pid_and_core_file() {
    if !ensure_bins_or_skip(&["clang++", "lldb"]) {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let ws = tmp.path().join("cpp");
    std::fs::create_dir_all(&ws).unwrap();
    let src = write(&ws, "spin.cpp", CPP_SPIN);
    let ws = ws.canonicalize().unwrap();
    run(Command::new("clang++")
        .args(["-g", "-O0", "-std=c++17", "spin.cpp", "-o", "spin"])
        .current_dir(&ws));
    let app = app_in(tmp.path()).await;
    let mut child = spawn(&mut Command::new(ws.join("spin")));
    tokio::time::sleep(Duration::from_millis(300)).await;
    let sid = start(
        &app,
        &ws,
        "cpp",
        json!({ "program": "", "cwd": ws, "attach_pid": child.id() }),
        (&src, 6),
    )
    .await;
    check_attach(&app, &sid, 6, child.id(), "native pid").await;
    let _ = child.kill();
    let _ = child.wait();

    // A small core file (stack memory only) written by lldb at the breakpoint.
    let core = ws.join("spin.core");
    run(Command::new("lldb")
        .args(["-b", "-o", "b spin.cpp:6", "-o", "run", "-o"])
        .arg(format!("process save-core -s stack {}", core.display()))
        .args(["-o", "kill", "./spin"])
        .current_dir(&ws));
    let sid = start(
        &app,
        &ws,
        "cpp",
        json!({ "program": ws.join("spin"), "cwd": ws, "core_file": core }),
        (&src, 6),
    )
    .await;
    let s = wait_state(&app, &sid, &["paused"]).await;
    let frames: Vec<String> = s["stack_frames"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| format!("{}@{}", f["name"].as_str().unwrap_or(""), f["line"]))
        .collect();
    println!(
        "native core: adapter={} state={} frames={frames:?}",
        s["adapter"], s["state"]
    );
    assert!(
        frames.iter().any(|f| f.starts_with("tick")),
        "core frames {frames:?}"
    );
    let vars = locals(&app, &sid, &s).await;
    println!(
        "native core: locals {:?}",
        vars.iter()
            .map(|v| format!("{}={}", v.0, v.1))
            .collect::<Vec<_>>()
    );
    let _ = send_json(
        &app,
        Method::POST,
        &format!("/ide/debug/sessions/{sid}/command"),
        Some(json!({ "action": "stop" })),
    )
    .await;

    // Without the executable: the debugger finds it where the core says it ran.
    let sid = start(
        &app,
        &ws,
        "cpp",
        json!({ "program": "", "cwd": ws, "core_file": core }),
        (&src, 6),
    )
    .await;
    let s = wait_state(&app, &sid, &["paused"]).await;
    let frames: Vec<String> = s["stack_frames"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| format!("{}@{}", f["name"].as_str().unwrap_or(""), f["line"]))
        .collect();
    println!(
        "native core, no executable: adapter={} frames={frames:?}",
        s["adapter"]
    );
    assert!(
        frames.iter().any(|f| f.starts_with("tick")),
        "core frames without the executable {frames:?}"
    );
    let _ = send_json(
        &app,
        Method::POST,
        &format!("/ide/debug/sessions/{sid}/command"),
        Some(json!({ "action": "stop" })),
    )
    .await;
}

async fn read_hex(app: &Router, sid: &str, mref: &str, count: u32, label: &str) -> String {
    let (st, mem) = send_json(
        app,
        Method::POST,
        &format!("/ide/debug/sessions/{sid}/memory"),
        Some(json!({ "memory_reference": mref, "count": count })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{label} memory: {mem}");
    let hex: String = base64_decode(mem["data"].as_str().unwrap())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    println!(
        "{label}: memory @ {} = {hex} (unreadable {})",
        mem["address"], mem["unreadable_bytes"]
    );
    hex
}

/// The Memory view at a local's address (`var`: its first bytes must be
/// `want_prefix`) and the Disassembly view at the stop. Without `var` the
/// memory read is at the instruction pointer.
async fn check_memory_and_disassembly(
    app: &Router,
    sid: &str,
    var: Option<&str>,
    want_prefix: &str,
    label: &str,
) {
    let s = wait_state(app, sid, &["paused"]).await;
    println!(
        "{label}: adapter={} read_memory={} disassemble={}",
        s["adapter"], s["supports_read_memory"], s["supports_disassemble"]
    );
    assert_eq!(
        (
            s["supports_read_memory"].as_bool(),
            s["supports_disassemble"].as_bool()
        ),
        (Some(true), Some(true)),
        "{label}"
    );
    let vars = locals(app, sid, &s).await;
    println!(
        "{label}: locals {:?}",
        vars.iter()
            .map(|v| format!("{}={} @{}", v.0, v.1, v.2))
            .collect::<Vec<_>>()
    );
    if let Some(var) = var {
        let mref = vars
            .iter()
            .find(|v| v.0 == var)
            .and_then(|v| v.2.as_str().map(str::to_string))
            .unwrap_or_else(|| panic!("{label}: {var} has no memory_reference: {vars:?}"));
        let hex = read_hex(app, sid, &mref, 16, label).await;
        assert!(hex.starts_with(want_prefix), "{label}: {hex}");
        // An expression's address (the Memory view's input) reads the same bytes.
        let (st, ev) = send_json(
            app,
            Method::POST,
            &format!("/ide/debug/sessions/{sid}/evaluate"),
            Some(json!({ "expression": format!("&{var}"), "context": "watch" })),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{label} evaluate: {ev}");
        println!(
            "{label}: evaluate &{var} = {} memory_reference={}",
            ev["result"], ev["memory_reference"]
        );
    }
    let ip = s["stack_frames"][0]["instruction_pointer_reference"]
        .as_str()
        .unwrap_or_else(|| panic!("{label}: no instruction_pointer_reference"))
        .to_string();
    let (st, dis) = send_json(
        app,
        Method::POST,
        &format!("/ide/debug/sessions/{sid}/disassemble"),
        Some(json!({ "memory_reference": ip, "instruction_offset": -4, "instruction_count": 10 })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{label} disassemble: {dis}");
    let ins = dis["instructions"].as_array().unwrap();
    for i in ins {
        println!(
            "{label}:   {} {:<12} {} {}",
            i["address"].as_str().unwrap_or(""),
            i["instruction_bytes"].as_str().unwrap_or(""),
            i["instruction"].as_str().unwrap_or(""),
            i["line"]
        );
    }
    let parse = |a: &str| {
        u64::from_str_radix(a.trim_start_matches("0x").trim_start_matches("0X"), 16).unwrap()
    };
    let at_ip = ins
        .iter()
        .find(|i| parse(i["address"].as_str().unwrap()) == parse(&ip))
        .unwrap_or_else(|| panic!("{label}: the stop's instruction {ip} is listed"));
    if var.is_none() {
        let hex = read_hex(app, sid, &ip, 4, label).await;
        let bytes = at_ip["instruction_bytes"]
            .as_str()
            .unwrap_or("")
            .replace(' ', "")
            .to_lowercase();
        assert_eq!(
            hex, bytes,
            "{label}: memory at the instruction pointer = its instruction bytes"
        );
    }
    let _ = send_json(
        app,
        Method::POST,
        &format!("/ide/debug/sessions/{sid}/command"),
        Some(json!({ "action": "stop" })),
    )
    .await;
}

fn base64_decode(s: &str) -> Vec<u8> {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let (mut out, mut acc, mut bits) = (Vec::new(), 0u32, 0);
    for c in s.bytes().filter(|&c| c != b'=') {
        acc = (acc << 6) | A.iter().position(|&a| a == c).unwrap() as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out
}

#[tokio::test]
#[ignore]
async fn live_memory_and_disassembly_in_cpp_and_rust() {
    if !ensure_bins_or_skip(&["clang++", "cargo"]) {
        return;
    }
    // The debuggee needs full debug info even when this test's own build trims it.
    std::env::set_var("CARGO_PROFILE_DEV_DEBUG", "full");
    let tmp = tempfile::tempdir().unwrap();
    let app = app_in(tmp.path()).await;

    let ws = tmp.path().join("cpp");
    std::fs::create_dir_all(&ws).unwrap();
    let src = write(&ws, "main.cpp", "#include <cstdio>\nint compute(int n) {\n  int buf[4] = {0x11223344, 0x55667788, n, n * 2};\n  int doubled = buf[3];\n  std::printf(\"%d\\n\", doubled);\n  return doubled;\n}\nint main() { return compute(3) == 6 ? 0 : 1; }\n");
    let ws = ws.canonicalize().unwrap();
    run(Command::new("clang++")
        .args(["-g", "-O0", "main.cpp", "-o", "app"])
        .current_dir(&ws));
    let sid = start(
        &app,
        &ws,
        "cpp",
        json!({ "program": ws.join("app"), "cwd": ws }),
        (&src, 5),
    )
    .await;
    check_memory_and_disassembly(&app, &sid, Some("buf"), "4433221188776655", "cpp").await;

    let rs = tmp.path().join("rs");
    std::fs::create_dir_all(rs.join("src")).unwrap();
    write(
        &rs,
        "Cargo.toml",
        "[package]\nname = \"memdemo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
    );
    let main_rs = write(&rs.join("src"), "main.rs", "fn compute(n: u32) -> u32 {\n    let buf: [u32; 4] = [0x11223344, 0x55667788, n, n * 2];\n    let doubled = buf[3];\n    println!(\"{doubled}\");\n    doubled\n}\n\nfn main() {\n    std::process::exit(if compute(3) == 6 { 0 } else { 1 });\n}\n");
    let rs = rs.canonicalize().unwrap();
    let sid = start(
        &app,
        &rs,
        "rust",
        json!({ "program": rs.join("src/main.rs"), "cwd": rs }),
        (&main_rs, 4),
    )
    .await;
    // Apple's lldb-dap has no Rust type system: no variables, so no address from one.
    let var = (std::env::var("OTTO_LIVE_RUST_VARS").as_deref() == Ok("1")).then_some("buf");
    check_memory_and_disassembly(&app, &sid, var, "4433221188776655", "rust").await;
}
