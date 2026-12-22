//! Rust (`codelldb`, `lldb-dap`, and built-in `lldb -P` `SBDebugger` Python DAP bridge)
//! and Shell (`bash` + `zsh`) DAP adapter resolvers.

use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;

use otto_core::{Error, Result};
use serde_json::{json, Value};

use super::adapters::{
    locate_binary, normalize_target_path, DapAdapterTransport, ResolvedDapAdapter,
};
use super::adapters_cpp::{codelldb_args, codelldb_usable};
use super::adapters_env::canonical_target_roots;
pub(super) use super::adapters_shell::resolve_shell_adapter;
use super::lldb_bridge::LLDB_PYTHON_DAP_BRIDGE;
use super::{run_target_command, DapStartContext};
use crate::types::{IdeDebugOutputEntry, IdeStartDebugReq, IdeTargetKind, IdeTargetSpec};

/// Parse `cargo {build,test} --message-format=json` stdout to extract the compiled
/// debug executable path.
pub fn parse_cargo_artifact_executable(
    stdout_jsonl: &str,
    want_test: bool,
    target_hint: Option<&str>,
) -> Option<String> {
    let mut candidates: Vec<(bool, String, String)> = Vec::new();
    for line in stdout_jsonl.lines() {
        let Ok(val) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        if val.get("reason").and_then(Value::as_str) != Some("compiler-artifact") {
            continue;
        }
        let Some(exe) = val
            .get("executable")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let is_test = val
            .get("profile")
            .and_then(|p| p.get("test"))
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let name = val
            .get("target")
            .and_then(|t| t.get("name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        candidates.push((is_test, name, exe.to_string()));
    }
    if let Some(hint) = target_hint.filter(|h| !h.is_empty()) {
        if let Some((_, _, exe)) = candidates
            .iter()
            .rev()
            .find(|(t, n, _)| *t == want_test && n == hint)
        {
            return Some(exe.clone());
        }
        if let Some((_, _, exe)) = candidates.iter().rev().find(|(_, n, _)| n == hint) {
            return Some(exe.clone());
        }
    }
    if let Some((_, _, exe)) = candidates.iter().rev().find(|(t, _, _)| *t == want_test) {
        return Some(exe.clone());
    }
    candidates.pop().map(|(_, _, exe)| exe)
}

pub(super) async fn resolve_rust_adapter(
    data_dir: &Path,
    req: &IdeStartDebugReq,
    ctx: &DapStartContext,
    cwd: &str,
    env: BTreeMap<String, String>,
) -> Result<ResolvedDapAdapter> {
    let mut initial_output = Vec::new();
    let raw_prog = normalize_target_path(&req.target, &req.launch.program);
    let want_test = req.launch.test_name.is_some()
        || ctx
            .run_config
            .as_ref()
            .is_some_and(|rc| rc.runner == crate::types::IdeRunnerKind::CargoTest);

    let executable = if req.launch.attach_port.is_some()
        || (!raw_prog.is_empty()
            && !raw_prog.ends_with(".rs")
            && !raw_prog.ends_with("Cargo.toml")
            && (req.target.kind == IdeTargetKind::Ssh || Path::new(&raw_prog).is_file()))
    {
        raw_prog
    } else {
        compile_rust_debug_artifact(
            req,
            ctx,
            cwd,
            &raw_prog,
            want_test,
            &env,
            &mut initial_output,
        )
        .await?
    };

    let mut prog_args = Vec::new();
    if let Some(tname) = req.launch.test_name.as_deref().filter(|s| !s.is_empty()) {
        prog_args.push(tname.to_string());
        prog_args.push("--exact".into());
        prog_args.push("--nocapture".into());
    }
    prog_args.extend(req.launch.args.clone());

    let mut codelldb_candidates = Vec::new();
    if req.target.kind == IdeTargetKind::Local {
        for rel in [
            "toolchains/rust/dap/extension/adapter/codelldb",
            "toolchains/rust/codelldb/adapter/codelldb",
            "toolchains/codelldb/adapter/codelldb",
        ] {
            codelldb_candidates.push(data_dir.join(rel).to_string_lossy().into_owned());
        }
    } else {
        codelldb_candidates
            .push("$HOME/.otto/toolchains/rust/dap/extension/adapter/codelldb".into());
        codelldb_candidates.push("$HOME/.otto/toolchains/rust/codelldb/adapter/codelldb".into());
    }
    codelldb_candidates.push("codelldb".into());

    if let Some(codelldb_bin) = locate_binary(&req.target, ctx, &env, &codelldb_candidates)
        .await
        .filter(|bin| codelldb_usable(&req.target, bin, &mut initial_output))
    {
        let (launch_command, launch_args) = if let Some(port) = req.launch.attach_port {
            (
                "attach".to_string(),
                json!({ "gdbRemotePort": port, "cwd": cwd }),
            )
        } else {
            (
                "launch".to_string(),
                json!({
                    "program": executable,
                    "args": prog_args,
                    "cwd": cwd,
                    "env": env,
                    "stopOnEntry": false
                }),
            )
        };
        return Ok(ResolvedDapAdapter {
            adapter_name: "codelldb".into(),
            language: "rust".into(),
            transport: DapAdapterTransport::TcpListen {
                command: codelldb_bin,
                args: codelldb_args(),
                cwd: cwd.to_string(),
                env,
            },
            initialize_args: json!({
                "adapterID": "lldb",
                "linesStartAt1": true,
                "columnsStartAt1": true,
                "pathFormat": "path"
            }),
            launch_command,
            launch_args,
            normalized_cwd: cwd.to_string(),
            initial_output,
        });
    }

    let lldb_dap_candidates = vec![
        "lldb-dap".to_string(),
        "lldb-vscode".to_string(),
        "/Library/Developer/CommandLineTools/usr/bin/lldb-dap".to_string(),
        "/Applications/Xcode.app/Contents/Developer/usr/bin/lldb-dap".to_string(),
        "/opt/homebrew/opt/llvm/bin/lldb-dap".to_string(),
        "/usr/bin/lldb-dap".to_string(),
    ];
    if let Some(lldb_bin) = locate_binary(&req.target, ctx, &env, &lldb_dap_candidates).await {
        let (launch_command, launch_args) = if let Some(port) = req.launch.attach_port {
            (
                "attach".to_string(),
                json!({ "gdb-remote-port": port, "cwd": cwd }),
            )
        } else {
            let lldb_env: Vec<String> = env.iter().map(|(k, v)| format!("{k}={v}")).collect();
            (
                "launch".to_string(),
                json!({
                    "program": executable,
                    "args": prog_args,
                    "cwd": cwd,
                    "env": lldb_env,
                    "stopOnEntry": false
                }),
            )
        };
        return Ok(ResolvedDapAdapter {
            adapter_name: "lldb-dap".into(),
            language: "rust".into(),
            transport: DapAdapterTransport::Stdio {
                command: lldb_bin,
                args: Vec::new(),
                cwd: cwd.to_string(),
                env,
            },
            initialize_args: json!({
                "adapterID": "lldb-dap",
                "linesStartAt1": true,
                "columnsStartAt1": true,
                "pathFormat": "path"
            }),
            launch_command,
            launch_args,
            normalized_cwd: cwd.to_string(),
            initial_output,
        });
    }

    // Fallback: Built-in `lldb -P` (`SBDebugger` Python API) stdio DAP bridge — works out
    // of the box on macOS with Xcode Command Line Tools (`/usr/bin/lldb` + `/usr/bin/python3`)!
    if let Some((py_bin, lldb_py_dir)) = locate_lldb_python_bridge(&req.target, ctx, &env).await {
        let mut bridge_env = env;
        let merged_pypath = match bridge_env.get("PYTHONPATH") {
            Some(prev) if !prev.is_empty() => format!("{lldb_py_dir}:{prev}"),
            _ => lldb_py_dir,
        };
        bridge_env.insert("PYTHONPATH".into(), merged_pypath);
        return Ok(ResolvedDapAdapter {
            adapter_name: "lldb-python-dap".into(),
            language: "rust".into(),
            transport: DapAdapterTransport::Stdio {
                command: py_bin,
                args: vec!["-u".into(), "-c".into(), LLDB_PYTHON_DAP_BRIDGE.into()],
                cwd: cwd.to_string(),
                env: bridge_env,
            },
            initialize_args: json!({
                "adapterID": "lldb",
                "linesStartAt1": true,
                "columnsStartAt1": true,
                "pathFormat": "path"
            }),
            launch_command: "launch".into(),
            launch_args: json!({
                "program": executable,
                "args": prog_args,
                "cwd": cwd,
                "stopOnEntry": false
            }),
            normalized_cwd: cwd.to_string(),
            initial_output,
        });
    }

    Err(Error::NotFound(
        "Rust debugger ('codelldb', 'lldb-dap', or Xcode 'lldb') not found; install Xcode Command Line Tools or CodeLLDB via IDE → Toolchains".into(),
    ))
}

pub(super) async fn locate_lldb_python_bridge(
    target: &IdeTargetSpec,
    ctx: &DapStartContext,
    env: &BTreeMap<String, String>,
) -> Option<(String, String)> {
    let lldb_candidates = vec![
        "/usr/bin/lldb".to_string(),
        "/Library/Developer/CommandLineTools/usr/bin/lldb".to_string(),
        "/Applications/Xcode.app/Contents/Developer/usr/bin/lldb".to_string(),
        "lldb".to_string(),
    ];
    let lldb_bin = locate_binary(target, ctx, env, &lldb_candidates).await?;
    let p_out = run_target_command(
        target,
        ctx.ssh.as_ref(),
        &lldb_bin,
        &["-P".into()],
        &target.root,
        env,
        Duration::from_secs(5),
    )
    .await
    .ok()?;
    let lldb_py_dir = String::from_utf8_lossy(&p_out.stdout).trim().to_string();
    if !p_out.status.success() || lldb_py_dir.is_empty() {
        return None;
    }

    let py_candidates = [
        "/usr/bin/python3".to_string(),
        "/Library/Developer/CommandLineTools/usr/bin/python3".to_string(),
        "/Applications/Xcode.app/Contents/Developer/usr/bin/python3".to_string(),
        "python3".to_string(),
    ];
    let mut probe_env = env.clone();
    probe_env.insert("PYTHONPATH".into(), lldb_py_dir.clone());
    for py in &py_candidates {
        if target.kind == IdeTargetKind::Local && py.contains('/') && !Path::new(py).is_file() {
            continue;
        }
        let ok = run_target_command(
            target,
            ctx.ssh.as_ref(),
            py,
            &["-c".into(), "import lldb".into()],
            &target.root,
            &probe_env,
            Duration::from_secs(5),
        )
        .await
        .map(|o| o.status.success())
        .unwrap_or(false);
        if ok {
            return Some((py.clone(), lldb_py_dir));
        }
    }
    None
}

async fn compile_rust_debug_artifact(
    req: &IdeStartDebugReq,
    ctx: &DapStartContext,
    cwd: &str,
    raw_prog: &str,
    want_test: bool,
    env: &BTreeMap<String, String>,
    initial_output: &mut Vec<IdeDebugOutputEntry>,
) -> Result<String> {
    let allowed_roots = if ctx.caller_is_root {
        Vec::new()
    } else {
        canonical_target_roots(&req.target)
    };
    let cargo_cwd = find_cargo_dir(&req.target, raw_prog, cwd, &allowed_roots);
    let mut cargo_args = if want_test {
        vec![
            "test".into(),
            "--no-run".into(),
            "--message-format=json".into(),
        ]
    } else {
        vec!["build".into(), "--message-format=json".into()]
    };
    let selector = (req.target.kind == IdeTargetKind::Local)
        .then(|| debug_target_selector(raw_prog, want_test))
        .flatten();
    cargo_args.extend(selector.iter().flatten().cloned());
    for extra_flag in ctx
        .run_config
        .iter()
        .flat_map(|rc| rc.build_flags.iter())
        .chain(req.launch.build_flags.iter())
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
    {
        cargo_args.push(extra_flag.to_string());
    }
    let sdk_override = super::adapters::resolve_debug_sdk_override(req, ctx, cwd);
    let toolchain_opt = sdk_override
        .as_deref()
        .or_else(|| env.get("RUSTUP_TOOLCHAIN").map(String::as_str))
        .or_else(|| {
            ctx.project_env
                .as_ref()
                .and_then(|p| p.rust_toolchain.as_deref())
        })
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut cargo_bin = "cargo".to_string();
    if let Some(tc) = toolchain_opt {
        if let Some(root) = tc
            .strip_suffix("/bin/cargo")
            .or_else(|| tc.strip_suffix("/bin"))
            .or_else(|| tc.starts_with('/').then_some(tc))
        {
            let cand = format!("{}/bin/cargo", root.trim_end_matches('/'));
            if req.target.kind != IdeTargetKind::Local || Path::new(&cand).is_file() {
                cargo_bin = cand;
            }
        } else {
            cargo_args.insert(0, format!("+{tc}"));
        }
    }
    let cargo_env = debug_build_env(env, req.target.kind == IdeTargetKind::Local);
    let bp_target_hint = if want_test && req.launch.test_name.is_none() {
        derive_breakpoint_integration_test_hint(&cargo_cwd, &req.breakpoints)
    } else {
        None
    };
    let cache_prog_key = bp_target_hint.as_deref().unwrap_or(raw_prog);
    let local_stamp = if req.target.kind == IdeTargetKind::Local {
        match super::rust_build_cache::lookup_cached_rust_artifact(
            &cargo_bin,
            &cargo_args,
            &cargo_cwd,
            &req.target.root,
            cache_prog_key,
            want_test,
            &cargo_env,
            &allowed_roots,
        )
        .await
        {
            Some((_, Some(cached_exe))) => return Ok(cached_exe),
            Some((stamp, None)) => Some(stamp),
            None => None,
        }
    } else {
        None
    };

    let out = run_target_command(
        &req.target,
        ctx.ssh.as_ref(),
        &cargo_bin,
        &cargo_args,
        &cargo_cwd,
        &cargo_env,
        crate::proc_group::BUILD_STEP_TIMEOUT,
    )
    .await?;
    let stderr_txt = String::from_utf8_lossy(&out.stderr).to_string();
    if !stderr_txt.trim().is_empty() {
        initial_output.push(IdeDebugOutputEntry {
            category: "console".into(),
            text: stderr_txt.clone(),
            seq: 0,
        });
    }
    if !out.status.success() {
        return Err(Error::Upstream(format!(
            "cargo debug build failed: {}",
            stderr_txt.trim()
        )));
    }
    let stdout_txt = String::from_utf8_lossy(&out.stdout);
    let hint = match &selector {
        Some(sel) => sel.get(1).map(String::as_str),
        None => Path::new(raw_prog)
            .file_stem()
            .and_then(|s| s.to_str())
            .filter(|s| *s != "lib" && *s != "main" && *s != "Cargo")
            .or(bp_target_hint.as_deref()),
    };
    let exe = parse_cargo_artifact_executable(&stdout_txt, want_test, hint).ok_or_else(|| {
        Error::Upstream("cargo succeeded but produced no debuggable binary artifact".into())
    })?;
    if let Some(stamp) = local_stamp {
        super::rust_build_cache::store_cached_rust_artifact(stamp, exe.clone());
    }
    Ok(exe)
}

/// The environment of the build a Debug start makes. A `debug = "line-tables-only"`
/// (or `0`) in a cargo config or manifest leaves lldb without a single local
/// variable, so this build asks for full debug info; the person's own builds and
/// files stay as they are. A value set in the environment on purpose wins.
fn debug_build_env(env: &BTreeMap<String, String>, local: bool) -> BTreeMap<String, String> {
    let mut out = env.clone();
    let mut default = |key: &str, value: &str| {
        out.entry(key.into()).or_insert_with(|| value.into());
    };
    default("CARGO_PROFILE_DEV_DEBUG", "2");
    default("CARGO_PROFILE_TEST_DEBUG", "2");
    if local {
        default("CARGO_INCREMENTAL", "1");
    }
    out
}

/// The cargo selector that builds exactly `program`'s target (`cargo build` only takes a
/// binary or an example), so the artifact match is exact.
fn debug_target_selector(program: &str, want_test: bool) -> Option<Vec<String>> {
    let target = crate::gutter::cargo_target::cargo_target_for(program)?;
    if want_test {
        return Some(target.selector);
    }
    target.run_selector().map(<[String]>::to_vec)
}

fn derive_breakpoint_integration_test_hint(
    cargo_cwd: &str,
    breakpoints: &[crate::types::IdeBreakpoint],
) -> Option<String> {
    let cwd_norm = cargo_cwd.replace('\\', "/");
    let tests_prefix = format!("{}/tests/", cwd_norm.trim_end_matches('/'));
    for bp in breakpoints
        .iter()
        .filter(|b| b.enabled && b.path.ends_with(".rs"))
    {
        let p = bp.path.replace('\\', "/");
        let rel = p
            .strip_prefix(&tests_prefix)
            .or_else(|| p.strip_prefix("tests/"))
            .or_else(|| p.rsplit_once("/tests/").map(|(_, r)| r));
        if let Some(rest) = rel {
            let first_seg = rest.split('/').next().unwrap_or("");
            let stem = first_seg.strip_suffix(".rs").unwrap_or(first_seg).trim();
            if !stem.is_empty() && stem != "common" {
                return Some(stem.to_string());
            }
        }
    }
    None
}

fn find_cargo_dir(
    target: &IdeTargetSpec,
    program: &str,
    fallback_cwd: &str,
    allowed_roots: &[std::path::PathBuf],
) -> String {
    if target.kind == IdeTargetKind::Local && !program.is_empty() {
        let mut cur = Path::new(program);
        if cur.is_file() {
            cur = cur.parent().unwrap_or(cur);
        }
        loop {
            let check_cur = std::fs::canonicalize(cur).unwrap_or_else(|_| cur.to_path_buf());
            if !allowed_roots.is_empty()
                && !allowed_roots
                    .iter()
                    .any(|r| cur.starts_with(r) || check_cur.starts_with(r))
            {
                break;
            }
            if cur.join("Cargo.toml").is_file() {
                return cur.to_string_lossy().into_owned();
            }
            let Some(parent) = cur.parent() else { break };
            cur = parent;
        }
    }
    fallback_cwd.to_string()
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::{debug_build_env, debug_target_selector};

    #[test]
    fn debug_builds_ask_for_full_debug_info() {
        let shell = BTreeMap::from([("PATH".to_string(), "/usr/bin".to_string())]);
        let env = debug_build_env(&shell, true);
        assert_eq!(env["CARGO_PROFILE_DEV_DEBUG"], "2");
        assert_eq!(env["CARGO_PROFILE_TEST_DEBUG"], "2");
        assert_eq!(env["CARGO_INCREMENTAL"], "1");
        assert_eq!(env["PATH"], "/usr/bin");
        // Over SSH too, but the incremental default is for this computer only.
        let remote = debug_build_env(&shell, false);
        assert_eq!(remote["CARGO_PROFILE_DEV_DEBUG"], "2");
        assert!(!remote.contains_key("CARGO_INCREMENTAL"));
        // A value the person set in the environment is kept.
        let own = BTreeMap::from([("CARGO_PROFILE_DEV_DEBUG".to_string(), "1".to_string())]);
        assert_eq!(debug_build_env(&own, true)["CARGO_PROFILE_DEV_DEBUG"], "1");
    }

    /// The build itself, under a config (in a CARGO_HOME of its own) that keeps
    /// line tables only: a Debug start gets full debug info, a plain build does not.
    #[test]
    #[allow(clippy::disallowed_methods)] // a test thread, not a tokio worker
    fn full_debug_info_wins_over_a_line_tables_only_config() {
        let tmp = tempfile::tempdir().unwrap();
        let (app, home) = (tmp.path().join("app"), tmp.path().join("home"));
        std::fs::create_dir_all(app.join("src")).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join("config.toml"),
            "[profile.dev]\ndebug = \"line-tables-only\"\n",
        )
        .unwrap();
        std::fs::write(
            app.join("Cargo.toml"),
            "[package]\nname = \"probe\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n",
        )
        .unwrap();
        std::fs::write(app.join("src/main.rs"), "fn main() {}\n").unwrap();
        let debuginfo = |env: &BTreeMap<String, String>| {
            let out = std::process::Command::new(env!("CARGO"))
                .args(["build", "--offline", "-v"])
                .current_dir(&app)
                .env_remove("CARGO_PROFILE_DEV_DEBUG")
                .env_remove("CARGO_PROFILE_TEST_DEBUG")
                .env("CARGO_HOME", &home)
                .env("CARGO_TARGET_DIR", tmp.path().join("target"))
                .envs(env)
                .output()
                .unwrap();
            let log = String::from_utf8_lossy(&out.stderr).into_owned();
            assert!(out.status.success(), "{log}");
            log.split_whitespace()
                .find_map(|w| w.strip_prefix("debuginfo="))
                .map(str::to_string)
        };
        assert_eq!(
            debuginfo(&BTreeMap::new()).as_deref(),
            Some("line-tables-only")
        );
        assert_eq!(
            debuginfo(&debug_build_env(&BTreeMap::new(), true)).as_deref(),
            Some("2")
        );
    }

    #[test]
    fn debug_build_selects_the_files_own_cargo_target() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("src/bin")).unwrap();
        std::fs::create_dir_all(root.join("examples")).unwrap();
        std::fs::write(root.join("Cargo.toml"), "[package]\nname = \"app\"\n").unwrap();
        let path = |rel: &str| root.join(rel).to_string_lossy().into_owned();
        let sel = |rel: &str, test: bool| debug_target_selector(&path(rel), test);

        assert_eq!(
            sel("src/main.rs", false),
            Some(vec!["--bin".into(), "app".into()])
        );
        assert_eq!(
            sel("examples/demo.rs", false),
            Some(vec!["--example".into(), "demo".into()])
        );
        assert_eq!(
            sel("src/bin/tool.rs", true),
            Some(vec!["--bin".into(), "tool".into()])
        );
        // A unit test in a module of the binary-only crate builds the binary's test harness.
        assert_eq!(
            sel("src/parser.rs", true),
            Some(vec!["--bin".into(), "app".into()])
        );
        std::fs::write(root.join("src/lib.rs"), "").unwrap();
        assert_eq!(sel("src/parser.rs", true), Some(vec!["--lib".into()]));
        // `cargo build --lib` has no executable: keep the plain build.
        assert_eq!(sel("src/parser.rs", false), None);
    }
}
