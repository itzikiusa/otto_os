//! Python (`debugpy.adapter` + zero-install stdlib `bdb` bridge) DAP adapter resolver.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::OnceLock;
use std::time::{Duration, UNIX_EPOCH};

use dashmap::DashMap;
use otto_core::{Error, Result};
use serde_json::json;

use super::adapters::{
    locate_binary, normalize_target_path, resolve_debug_sdk_override, DapAdapterTransport,
    ResolvedDapAdapter,
};
use super::py_bridge::PY_STDLIB_DAP_BRIDGE;
use super::{run_target_command, DapStartContext};
use crate::types::{IdeStartDebugReq, IdeTargetKind, IdeTargetSpec};

fn debugpy_probe_cache() -> &'static DashMap<(String, u128), bool> {
    static CACHE: OnceLock<DashMap<(String, u128), bool>> = OnceLock::new();
    CACHE.get_or_init(DashMap::new)
}

pub(super) async fn resolve_python_adapter(
    data_dir: &Path,
    req: &IdeStartDebugReq,
    ctx: &DapStartContext,
    cwd: &str,
    env: BTreeMap<String, String>,
) -> Result<ResolvedDapAdapter> {
    // `python -m debugpy --listen <port>` runs debugpy's own adapter on that
    // port: the session talks DAP to it directly.
    if let Some(port) = req.launch.attach_port {
        return Ok(ResolvedDapAdapter {
            adapter_name: "debugpy".into(),
            language: "python".into(),
            transport: DapAdapterTransport::DirectTcpAttach {
                host: "127.0.0.1".into(),
                port,
            },
            initialize_args: json!({
                "adapterID": "python", "linesStartAt1": true, "columnsStartAt1": true, "pathFormat": "path"
            }),
            launch_command: "attach".into(),
            launch_args: json!({ "justMyCode": false }),
            normalized_cwd: cwd.to_string(),
            initial_output: Vec::new(),
        });
    }
    let raw_program = normalize_target_path(&req.target, &req.launch.program);
    let (program, launch_user_args) = if req.target.kind == IdeTargetKind::Local
        && crate::scratches::ends_with_ascii_ci(&raw_program, ".ipynb")
    {
        let mut cell_idx: Option<usize> = None;
        let mut rest_args: Vec<String> = Vec::with_capacity(req.launch.args.len());
        let mut i = 0;
        while i < req.launch.args.len() {
            if req.launch.args[i] == "--cell" {
                if let Some(next) = req.launch.args.get(i + 1) {
                    cell_idx = next.parse::<usize>().ok();
                    i += 2;
                    continue;
                }
            }
            rest_args.push(req.launch.args[i].clone());
            i += 1;
        }
        let raw_nb = tokio::fs::read_to_string(&raw_program)
            .await
            .map_err(|e| Error::Invalid(format!("could not read notebook {raw_program}: {e}")))?;
        let extracted = crate::notebooks::extract_ipynb_cell_python(&raw_nb, cell_idx)?;
        let nb_dir = crate::go_build_cache::ide_build_cache_root().join("notebooks");
        tokio::fs::create_dir_all(&nb_dir)
            .await
            .map_err(|e| Error::Internal(format!("could not create notebook debug dir: {e}")))?;
        let mut h: u64 = 0xcbf29ce484222325;
        for b in raw_program
            .as_bytes()
            .iter()
            .chain(b":")
            .chain(extracted.as_bytes())
        {
            h ^= u64::from(*b);
            h = h.wrapping_mul(0x100000001b3);
        }
        let cell_suffix = cell_idx
            .map(|c| format!("cell{c}"))
            .unwrap_or_else(|| "all".into());
        let py_path = nb_dir.join(format!("nb_{cell_suffix}_{h:016x}.py"));
        crate::atomic_fs::atomic_write_bytes_async(py_path.clone(), extracted.into_bytes())
            .await
            .map_err(|e| {
                Error::Internal(format!("could not write extracted notebook script: {e}"))
            })?;
        (py_path.to_string_lossy().into_owned(), rest_args)
    } else {
        (raw_program, req.launch.args.clone())
    };
    // A test debugs from pytest's rootdir, like its Run: the project imports and the root
    // `conftest.py` resolve the same way.
    let test_cwd;
    let cwd = if req
        .launch
        .test_name
        .as_deref()
        .is_some_and(|t| !t.is_empty())
    {
        test_cwd = crate::environments::pytest_rootdir(&req.target, cwd);
        test_cwd.as_str()
    } else {
        cwd
    };
    let mut candidates = Vec::new();
    let allow_workspace_venv = ctx.caller_is_root || req.target.kind == IdeTargetKind::Ssh;
    if allow_workspace_venv {
        if let Some(sdk) = resolve_debug_sdk_override(req, ctx, cwd) {
            let trimmed = sdk.trim_end_matches('/');
            if trimmed.ends_with("/python")
                || trimmed.ends_with("/python3")
                || trimmed.contains("/python3.")
                || Path::new(trimmed).is_file()
            {
                candidates.push(trimmed.to_string());
            } else {
                candidates.push(format!("{trimmed}/bin/python"));
                candidates.push(format!("{trimmed}/bin/python3"));
            }
        }
        if let Some(py) = ctx
            .project_env
            .as_ref()
            .and_then(|p| p.python_interpreter.as_deref())
            .filter(|s| !s.is_empty())
        {
            candidates.push(py.to_string());
        }
    }
    if req.target.kind == IdeTargetKind::Local && ctx.caller_is_root && !program.is_empty() {
        let mut cur = Path::new(&program);
        if cur.is_file() {
            cur = cur.parent().unwrap_or(cur);
        }
        for _ in 0..8 {
            for rel in [".venv/bin/python", "venv/bin/python"] {
                let p = cur.join(rel);
                if p.is_file() {
                    candidates.push(p.to_string_lossy().into_owned());
                }
            }
            let Some(parent) = cur.parent() else { break };
            cur = parent;
        }
    }
    if allow_workspace_venv {
        let root_path = Path::new(&req.target.root);
        for rel in [".venv/bin/python", "venv/bin/python"] {
            candidates.push(root_path.join(rel).to_string_lossy().into_owned());
        }
    }
    if req.target.kind == IdeTargetKind::Local {
        candidates.push(
            data_dir
                .join("toolchains/python/current/bin/python3")
                .to_string_lossy()
                .into_owned(),
        );
    }
    candidates.push("python3".into());
    candidates.push("python".into());

    let py_bin = locate_binary(&req.target, ctx, &env, &candidates)
        .await
        .ok_or_else(|| {
            Error::NotFound(
                "Python 3 interpreter not found; install Python via IDE → Toolchains".into(),
            )
        })?;

    let mut adapter_py_candidates = vec![py_bin.clone()];
    if req.target.kind == IdeTargetKind::Local {
        let managed_dap_py = data_dir.join("toolchains/python/dap/bin/python");
        if managed_dap_py.is_file() {
            adapter_py_candidates.push(managed_dap_py.to_string_lossy().into_owned());
        }
    } else if let Some(found) = locate_binary(
        &req.target,
        ctx,
        &env,
        &["$HOME/.otto/toolchains/python/dap/bin/python".into()],
    )
    .await
    {
        adapter_py_candidates.push(found);
    }

    let mut debugpy_host_py: Option<String> = None;
    for cand_py in &adapter_py_candidates {
        if probe_debugpy_cached(&req.target, ctx, cand_py, cwd, &env).await {
            debugpy_host_py = Some(cand_py.clone());
            break;
        }
    }

    let (launch_command, launch_args) =
        if let Some(test_name) = req.launch.test_name.as_deref().filter(|s| !s.is_empty()) {
            let mut args = if test_name.contains("::") {
                vec![test_name.to_string(), "-v".to_string()]
            } else {
                vec![
                    program.clone(),
                    "-k".to_string(),
                    test_name.to_string(),
                    "-v".to_string(),
                ]
            };
            args.extend(req.launch.args.clone());
            let mut launch = json!({
                "module": "pytest", "program": program, "testName": test_name, "args": args,
                "cwd": cwd, "console": "internalConsole", "justMyCode": false, "python": [py_bin],
            });
            // debugpy rejects `module` with `program`; only the bdb bridge needs the file.
            if let Some(o) = launch.as_object_mut().filter(|_| debugpy_host_py.is_some()) {
                o.remove("program");
            }
            ("launch".to_string(), launch)
        } else {
            (
                "launch".to_string(),
                json!({
                    "program": program, "args": launch_user_args, "cwd": cwd,
                    "console": "internalConsole", "justMyCode": false, "python": [py_bin],
                }),
            )
        };

    let (adapter_name, command, args) = if let Some(host_py) = debugpy_host_py {
        (
            "debugpy".to_string(),
            host_py,
            vec!["-m".into(), "debugpy.adapter".into()],
        )
    } else {
        (
            "python-bdb-dap".to_string(),
            py_bin,
            vec!["-u".into(), "-c".into(), PY_STDLIB_DAP_BRIDGE.into()],
        )
    };

    Ok(ResolvedDapAdapter {
        adapter_name,
        language: "python".into(),
        transport: DapAdapterTransport::Stdio {
            command,
            args,
            cwd: cwd.to_string(),
            env,
        },
        initialize_args: json!({
            "adapterID": "python", "linesStartAt1": true, "columnsStartAt1": true, "pathFormat": "path"
        }),
        launch_command,
        launch_args,
        normalized_cwd: cwd.to_string(),
        initial_output: Vec::new(),
    })
}

async fn probe_debugpy_cached(
    target: &IdeTargetSpec,
    ctx: &DapStartContext,
    cand_py: &str,
    cwd: &str,
    env: &BTreeMap<String, String>,
) -> bool {
    let cache_key = if target.kind == IdeTargetKind::Local {
        tokio::fs::metadata(cand_py)
            .await
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| (cand_py.to_string(), d.as_nanos()))
    } else {
        None
    };
    if let Some(ref key) = cache_key {
        if let Some(hit) = debugpy_probe_cache().get(key) {
            return *hit;
        }
    }
    let ok = run_target_command(
        target,
        ctx.ssh.as_ref(),
        cand_py,
        &["-c".into(), "import debugpy.adapter".into()],
        cwd,
        env,
        Duration::from_secs(4),
    )
    .await
    .map(|o| o.status.success())
    .unwrap_or(false);
    // Only a hit is cached: installing debugpy later changes nothing the key sees (the
    // interpreter itself), so a cached miss would hide it until the daemon restarts.
    if let Some(key) = cache_key.filter(|_| ok) {
        debugpy_probe_cache().insert(key, true);
    }
    ok
}

#[cfg(test)]
mod attach_tests {
    use super::*;
    use crate::types::IdeDebugLaunchSpec;

    /// `python -m debugpy --listen 5678` is an adapter: no local one in between.
    #[tokio::test]
    async fn a_debugpy_port_is_attached_to_directly() {
        let ws = tempfile::tempdir().unwrap();
        let cwd = ws.path().to_string_lossy().into_owned();
        let req = IdeStartDebugReq {
            target: IdeTargetSpec::local(cwd.clone()),
            language: "python".into(),
            launch: IdeDebugLaunchSpec {
                attach_port: Some(5678),
                ..Default::default()
            },
            ..Default::default()
        };
        let r = resolve_python_adapter(
            ws.path(),
            &req,
            &DapStartContext::new(),
            &cwd,
            BTreeMap::new(),
        )
        .await
        .unwrap();
        assert!(matches!(
            r.transport,
            DapAdapterTransport::DirectTcpAttach { ref host, port: 5678 } if host == "127.0.0.1"
        ));
        assert_eq!(
            (r.launch_command.as_str(), r.launch_args),
            ("attach", json!({ "justMyCode": false }))
        );
    }
}
