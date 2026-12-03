//! Fast Python, Shell (`bash`/`zsh`), JS/TS, and Rust syntax & import diagnostics.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;

use regex::Regex;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

use crate::target::ssh_exec::{read_pipe_capped, ProcessGroupKillGuard};
use crate::types::{IdeDiagnostic, IdeQuickFix};

use super::java_diag::make_delete_line_edit;
use super::navigation_ext::resolve_js_ts_module_files;

const MAX_DIAG_OUTPUT_BYTES: usize = 256 * 1024;
const DIAG_CMD_TIMEOUT: Duration = Duration::from_secs(2);

/// Spawn a syntax-check command, feed `input` to its stdin CONCURRENTLY with
/// draining stdout/stderr (avoiding >64 KiB pipe deadlocks), cap output bytes,
/// and reap the entire process group if the 2s budget expires.
async fn run_stdin_diag_cmd(
    mut cmd: Command,
    input: &[u8],
    read_stderr: bool,
    timeout: Duration,
) -> Option<(bool, String)> {
    cmd.kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);

    let mut child = cmd.spawn().ok()?;
    let mut guard = ProcessGroupKillGuard::new(child.id());
    let stdin = child.stdin.take();
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    let res = tokio::time::timeout(timeout, async {
        let feed = async move {
            if let Some(mut si) = stdin {
                let _ = si.write_all(input).await;
                let _ = si.shutdown().await;
            }
        };
        let read_out = async move {
            match stdout {
                Some(r) => read_pipe_capped(r, MAX_DIAG_OUTPUT_BYTES).await.ok(),
                None => Some(Vec::new()),
            }
        };
        let read_err = async move {
            match stderr {
                Some(r) => read_pipe_capped(r, MAX_DIAG_OUTPUT_BYTES).await.ok(),
                None => Some(Vec::new()),
            }
        };
        let (_, out_bytes, err_bytes) = tokio::join!(feed, read_out, read_err);
        let status = child.wait().await.ok()?;
        let bytes = if read_stderr { err_bytes? } else { out_bytes? };
        Some((
            status.success(),
            String::from_utf8_lossy(&bytes).into_owned(),
        ))
    })
    .await
    .ok()
    .flatten();

    if res.is_some() {
        guard.disarm();
    }
    res
}

pub(super) async fn analyze_python_diagnostics(
    path: &str,
    content: &str,
    env_map: &BTreeMap<String, String>,
) -> Vec<IdeDiagnostic> {
    let py_bin = env_map
        .get("VIRTUAL_ENV")
        .map(|v| PathBuf::from(v).join("bin/python3"))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("python3"));
    let script = "import ast,json,sys\nsrc=sys.stdin.read()\ntry:\n ast.parse(src)\nexcept SyntaxError as e:\n print(json.dumps({'line':e.lineno or 1,'col':e.offset or 1,'msg':e.msg}))\n";
    let mut cmd = Command::new(py_bin);
    // `-I` runs Python in isolated mode: ignores `PYTHONPATH` / `PYTHON*` env vars
    // and omits CWD / user site-packages from `sys.path` so workspace `sitecustomize.py`
    // or shadowed stdlib modules can never execute during passive syntax checks.
    cmd.args(["-I", "-c", script])
        .env_clear()
        .envs(crate::environments::shell_env::collect_safe_non_root_base_env());
    for (k, v) in env_map {
        if !crate::environments::is_dangerous_loader_env_key(k) {
            cmd.env(k, v);
        }
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    if let Some((_, stdout)) =
        run_stdin_diag_cmd(cmd, content.as_bytes(), false, DIAG_CMD_TIMEOUT).await
    {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(stdout.trim()) {
            let ln = val.get("line").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
            let col = val.get("col").and_then(|v| v.as_u64()).unwrap_or(1) as u32;
            let msg = val
                .get("msg")
                .and_then(|v| v.as_str())
                .unwrap_or("SyntaxError")
                .to_string();
            return vec![IdeDiagnostic {
                line: ln,
                col,
                end_line: ln,
                end_col: col + 1,
                severity: "error".into(),
                code: "syntax_error".into(),
                source: "python".into(),
                message: msg,
                quick_fixes: Vec::new(),
            }];
        }
    }
    find_simple_unused_imports(path, "python", content)
}

pub(super) async fn analyze_shell_diagnostics(
    path: &str,
    lang: &str,
    content: &str,
) -> Vec<IdeDiagnostic> {
    let is_zsh = lang == "zsh"
        || path.ends_with(".zsh")
        || content
            .lines()
            .next()
            .is_some_and(|l| l.starts_with("#!") && l.contains("zsh"));
    // The bash the runner and debugger prefer (Homebrew 5), so bash-4+
    // syntax (`|&`, `;;&`) is not a false error under macOS's 3.2.
    let bin = if is_zsh {
        "/bin/zsh"
    } else {
        ["/opt/homebrew/bin/bash", "/usr/local/bin/bash"]
            .into_iter()
            .find(|b| Path::new(b).is_file())
            .unwrap_or("/bin/bash")
    };
    let mut cmd = Command::new(bin);
    cmd.arg("-n")
        .env_clear()
        .envs(crate::environments::shell_env::collect_safe_non_root_base_env())
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let Some((ok, stderr)) =
        run_stdin_diag_cmd(cmd, content.as_bytes(), true, DIAG_CMD_TIMEOUT).await
    else {
        return Vec::new();
    };
    if ok {
        return Vec::new();
    }
    static RE_SH: OnceLock<Regex> = OnceLock::new();
    let re = RE_SH.get_or_init(|| Regex::new(r"(?:line |:)(\d+):\s*(.+)$").unwrap());
    let mut diags = Vec::new();
    for line in stderr.lines() {
        if let Some(cap) = re.captures(line) {
            let ln: u32 = cap[1].parse().unwrap_or(1);
            diags.push(IdeDiagnostic {
                line: ln,
                col: 1,
                end_line: ln,
                end_col: 2,
                severity: "error".into(),
                code: "syntax_error".into(),
                source: if is_zsh { "zsh" } else { "bash" }.into(),
                message: cap[2].trim().to_string(),
                quick_fixes: Vec::new(),
            });
        }
    }
    diags
}

pub(super) fn analyze_js_ts_diagnostics(
    path: &str,
    content: &str,
    project_roots: &[PathBuf],
) -> Vec<IdeDiagnostic> {
    let lines: Vec<&str> = content.lines().collect();
    let mut out = Vec::new();
    let origin = Path::new(path);
    if origin.is_absolute() && origin.parent().is_some_and(|p| p.is_dir()) {
        for (idx, &raw) in lines.iter().enumerate() {
            let t = raw.trim();
            if (t.starts_with("import ") || t.starts_with("export ")) && t.contains("from ") {
                if let Some(spec) = super::navigation_imports::extract_last_quoted(t) {
                    if spec.starts_with('.')
                        && resolve_js_ts_module_files(&spec, origin, project_roots).is_empty()
                    {
                        let ln = (idx + 1) as u32;
                        let del_edit = make_delete_line_edit(path, &lines, ln);
                        out.push(IdeDiagnostic {
                            line: ln,
                            col: 1,
                            end_line: ln,
                            end_col: (raw.encode_utf16().count() as u32).max(1),
                            severity: "error".into(),
                            code: "unresolved_import".into(),
                            source: "otto-ts".into(),
                            message: format!("Cannot find module '{spec}'"),
                            quick_fixes: vec![IdeQuickFix {
                                title: format!("Remove unresolved import '{spec}'"),
                                line: ln,
                                end_line: ln,
                                replacement: String::new(),
                                delete_line: true,
                                is_preferred: true,
                                edits: vec![del_edit],
                            }],
                        });
                    }
                }
            }
        }
    }
    out.extend(find_simple_unused_imports(path, "typescript", content));
    out
}

pub(super) fn analyze_rust_diagnostics(path: &str, content: &str) -> Vec<IdeDiagnostic> {
    find_simple_unused_imports(path, "rust", content)
}

pub(super) async fn analyze_zig_diagnostics(
    path: &str,
    content: &str,
    env_map: &BTreeMap<String, String>,
) -> Vec<IdeDiagnostic> {
    if !path.ends_with(".zon") {
        let mut cmd = Command::new("zig");
        cmd.arg("ast-check")
            .env_clear()
            .envs(crate::environments::shell_env::collect_safe_non_root_base_env());
        for (k, v) in env_map {
            if !crate::environments::is_dangerous_loader_env_key(k) {
                cmd.env(k, v);
            }
        }
        cmd.stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        if let Some((ok, stderr)) =
            run_stdin_diag_cmd(cmd, content.as_bytes(), true, DIAG_CMD_TIMEOUT).await
        {
            if !ok {
                let parsed = parse_zig_ast_check_stderr(&stderr);
                if !parsed.is_empty() {
                    return parsed;
                }
            }
        }
    }
    find_simple_unused_imports(path, "zig", content)
}

pub(crate) fn parse_zig_ast_check_stderr(stderr: &str) -> Vec<IdeDiagnostic> {
    static RE_ZIG: OnceLock<Regex> = OnceLock::new();
    let re = RE_ZIG
        .get_or_init(|| Regex::new(r"^.+?:(\d+):(\d+):\s*(error|warning|note):\s*(.+)$").unwrap());
    let mut diags = Vec::new();
    for line in stderr.lines() {
        let trimmed = line.trim_end_matches('\r');
        if let Some(cap) = re.captures(trimmed) {
            let ln: u32 = cap[1].parse().unwrap_or(1);
            let col: u32 = cap[2].parse().unwrap_or(1);
            let sev = match &cap[3] {
                "warning" => "warning",
                "note" => "info",
                _ => "error",
            };
            diags.push(IdeDiagnostic {
                line: ln,
                col,
                end_line: ln,
                end_col: col + 1,
                severity: sev.into(),
                code: "zig_ast_check".into(),
                source: "zig".into(),
                message: cap[4].trim().to_string(),
                quick_fixes: Vec::new(),
            });
        }
    }
    diags
}

pub(super) async fn analyze_cpp_diagnostics(
    path: &str,
    lang: &str,
    content: &str,
    env_map: &BTreeMap<String, String>,
) -> Vec<IdeDiagnostic> {
    let lower = path.to_ascii_lowercase();
    let is_c = lang == "c" && !lower.ends_with(".hpp") && !lower.ends_with(".hxx");
    let compiler = if is_c { "clang" } else { "clang++" };
    let mut cmd = Command::new(compiler);
    cmd.args([
        "-fsyntax-only",
        "-fno-color-diagnostics",
        "-x",
        if is_c { "c" } else { "c++" },
    ]);
    if !is_c {
        cmd.arg("-std=c++20");
    }
    if let Some(parent) = Path::new(path)
        .parent()
        .and_then(|p| std::fs::canonicalize(p).ok())
        .filter(|p| p.is_dir() && !p.to_string_lossy().starts_with('-'))
    {
        cmd.arg("-I").arg(&parent);
        if let Some(grand) = parent.parent().filter(|p| p.is_dir()) {
            if let Ok(inc) = std::fs::canonicalize(grand.join("include")) {
                if inc.is_dir() && !inc.to_string_lossy().starts_with('-') {
                    cmd.arg("-I").arg(inc);
                }
            }
        }
    }
    cmd.arg("-")
        .env_clear()
        .envs(crate::environments::shell_env::collect_safe_non_root_base_env());
    for (k, v) in env_map {
        if !crate::environments::is_dangerous_loader_env_key(k) {
            cmd.env(k, v);
        }
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    let Some((ok, stderr)) =
        run_stdin_diag_cmd(cmd, content.as_bytes(), true, DIAG_CMD_TIMEOUT).await
    else {
        return Vec::new();
    };
    if ok {
        return Vec::new();
    }
    parse_clang_stderr(&stderr)
}

pub(crate) fn parse_clang_stderr(stderr: &str) -> Vec<IdeDiagnostic> {
    static RE_CLANG: OnceLock<Regex> = OnceLock::new();
    let re = RE_CLANG.get_or_init(|| {
        Regex::new(r"^.+?:(\d+):(\d+):\s*(fatal error|error|warning|note):\s*(.+)$").unwrap()
    });
    let mut diags = Vec::new();
    let has_stdin = stderr.lines().any(|l| l.starts_with("<stdin>:"));
    for line in stderr.lines() {
        let trimmed = line.trim_end_matches('\r');
        // Ignore diagnostics from included system headers when stdin (`<stdin>`) fails.
        if has_stdin && !trimmed.starts_with("<stdin>:") {
            continue;
        }
        if let Some(cap) = re.captures(trimmed) {
            let ln: u32 = cap[1].parse().unwrap_or(1);
            let col: u32 = cap[2].parse().unwrap_or(1);
            let sev = match &cap[3] {
                "warning" => "warning",
                "note" => "info",
                _ => "error",
            };
            diags.push(IdeDiagnostic {
                line: ln,
                col,
                end_line: ln,
                end_col: col + 1,
                severity: sev.into(),
                code: "clang_syntax".into(),
                source: "clang".into(),
                message: cap[4].trim().to_string(),
                quick_fixes: Vec::new(),
            });
        }
    }
    diags
}

pub(super) async fn analyze_kotlin_diagnostics(
    path: &str,
    content: &str,
    _env_map: &BTreeMap<String, String>,
) -> Vec<IdeDiagnostic> {
    // Fast stateless fallback when kotlin-language-server is unavailable:
    // flag unused imports (non-wildcard, non-operator/extension-like).
    find_simple_unused_imports(path, "kotlin", content)
}

pub fn parse_kotlinc_stderr(stderr: &str) -> Vec<IdeDiagnostic> {
    static RE_KT: OnceLock<Regex> = OnceLock::new();
    let re = RE_KT
        .get_or_init(|| Regex::new(r"^.+?:(\d+):(\d+):\s*(error|warning|info):\s*(.+)$").unwrap());
    let mut diags = Vec::new();
    for line in stderr.lines() {
        let trimmed = line.trim_end_matches('\r');
        if let Some(cap) = re.captures(trimmed) {
            let ln: u32 = cap[1].parse().unwrap_or(1);
            let col: u32 = cap[2].parse().unwrap_or(1);
            let sev = match &cap[3] {
                "warning" => "warning",
                "info" => "info",
                _ => "error",
            };
            diags.push(IdeDiagnostic {
                line: ln,
                col,
                end_line: ln,
                end_col: col + 1,
                severity: sev.into(),
                code: "kotlinc".into(),
                source: "kotlinc".into(),
                message: cap[4].trim().to_string(),
                quick_fixes: Vec::new(),
            });
        }
    }
    diags
}

fn find_simple_unused_imports(path: &str, lang: &str, content: &str) -> Vec<IdeDiagnostic> {
    let lines: Vec<&str> = content.lines().collect();
    let mut imports: Vec<(u32, String)> = Vec::new();
    let mut in_triple = false;
    for (idx, &raw) in lines.iter().enumerate() {
        let ln = (idx + 1) as u32;
        let t = raw.trim();
        if lang == "python" {
            // `import x` text inside a docstring or a triple-quoted template is not an import.
            let quotes = t.matches("\"\"\"").count() + t.matches("'''").count();
            let was_in = in_triple;
            in_triple ^= quotes % 2 == 1;
            if was_in || quotes > 0 {
                continue;
            }
        }
        match lang {
            "rust" => {
                if let Some(rest) = t.strip_prefix("use ").and_then(|s| s.strip_suffix(';')) {
                    if !rest.contains('{') && !rest.contains('*') {
                        let sym = rest
                            .split(" as ")
                            .last()
                            .and_then(|s| s.rsplit("::").next())
                            .unwrap_or("")
                            .trim();
                        if !sym.is_empty() && sym != "self" {
                            imports.push((ln, sym.to_string()));
                        }
                    }
                }
            }
            "python" => {
                // `import yaml  # type: ignore`: the comment is not part of the name.
                let code = t.split('#').next().unwrap_or("").trim();
                if let Some(rest) = code.strip_prefix("import ") {
                    if !rest.contains(',') {
                        let sym = rest
                            .split(" as ")
                            .last()
                            .and_then(|s| s.rsplit('.').next())
                            .unwrap_or("")
                            .trim();
                        if !sym.is_empty() {
                            imports.push((ln, sym.to_string()));
                        }
                    }
                }
            }
            "typescript" | "javascript"
                if t.starts_with("import ")
                    && t.contains(" from ")
                    && !t.contains(',')
                    && !t.contains('*') =>
            {
                let head = t.split(" from ").next().unwrap_or("");
                let head = head.trim_start_matches("import").trim_start();
                // `import type { X }`, not `import typeorm`.
                let head = head.strip_prefix("type ").unwrap_or(head);
                let sym = head
                    .trim_matches(|c: char| matches!(c, '{' | '}' | ' '))
                    .split(" as ")
                    .last()
                    .unwrap_or("")
                    .trim();
                if !sym.is_empty() {
                    imports.push((ln, sym.to_string()));
                }
            }
            "zig" => {
                if let Some(rest) = t.strip_prefix("const ") {
                    if let Some((lhs, rhs)) = rest.split_once('=') {
                        let rhs_t = rhs.trim();
                        if rhs_t.starts_with("@import(") && rhs_t.ends_with(';') {
                            let sym = lhs.trim();
                            if !sym.is_empty()
                                && sym != "_"
                                && sym.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
                            {
                                imports.push((ln, sym.to_string()));
                            }
                        }
                    }
                }
            }
            "kotlin" => {
                let code = t
                    .split("//")
                    .next()
                    .unwrap_or("")
                    .trim()
                    .trim_end_matches(';');
                if let Some(rest) = code.strip_prefix("import ") {
                    if !rest.contains('*') {
                        let sym = rest
                            .split(" as ")
                            .last()
                            .and_then(|s| s.rsplit('.').next())
                            .unwrap_or("")
                            .trim();
                        if !sym.is_empty()
                            && sym.chars().next().is_some_and(|c| c.is_ascii_uppercase())
                        {
                            imports.push((ln, sym.to_string()));
                        }
                    }
                }
            }
            _ => {}
        }
    }

    if imports.is_empty() {
        return Vec::new();
    }

    let import_lns: HashSet<u32> = imports.iter().map(|(l, _)| *l).collect();
    let mut unused_syms: HashSet<&str> = imports.iter().map(|(_, s)| s.as_str()).collect();
    for (idx, &raw) in lines.iter().enumerate() {
        if import_lns.contains(&((idx + 1) as u32)) {
            continue;
        }
        let bytes = raw.as_bytes();
        let mut i = 0;
        while i < bytes.len() {
            let b = bytes[i];
            if b.is_ascii_alphanumeric() || b == b'_' {
                let start = i;
                i += 1;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                if b.is_ascii_alphabetic() || b == b'_' {
                    unused_syms.remove(&raw[start..i]);
                    if unused_syms.is_empty() {
                        return Vec::new();
                    }
                }
            } else {
                i += 1;
            }
        }
    }

    let mut out = Vec::with_capacity(unused_syms.len());
    for &(ln, ref sym) in &imports {
        if unused_syms.contains(sym.as_str()) {
            let del_edit = make_delete_line_edit(path, &lines, ln);
            out.push(IdeDiagnostic {
                line: ln,
                col: 1,
                end_line: ln,
                end_col: (lines[(ln - 1) as usize].encode_utf16().count() as u32).max(1),
                severity: "warning".into(),
                code: "unused_import".into(),
                source: format!("otto-{lang}"),
                message: format!("Unused import '{sym}'"),
                quick_fixes: vec![IdeQuickFix {
                    title: format!("Remove unused import '{sym}'"),
                    line: ln,
                    end_line: ln,
                    replacement: String::new(),
                    delete_line: true,
                    // A text heuristic: never the one-key default fix.
                    is_preferred: false,
                    edits: vec![del_edit],
                }],
            });
        }
    }
    out
}

#[cfg(test)]
mod python_unused_import_tests {
    use super::find_simple_unused_imports;

    #[test]
    fn noqa_comments_and_imports_inside_triple_quoted_text_are_not_flagged() {
        let src = "import validate_skill  # noqa: E402\nimport yaml  # type: ignore\nimport os\nTPL = f\"\"\"\nimport {{ RouterOutlet }} from '@angular/router';\n\"\"\"\nvalidate_skill.run(yaml.safe_load(TPL))\n";
        let diags = find_simple_unused_imports("x.py", "python", src);
        let lines: Vec<u32> = diags.iter().map(|d| d.line).collect();
        assert_eq!(lines, vec![3], "only `os` is unused: {diags:?}");
    }

    #[tokio::test]
    async fn large_inputs_over_pipe_buffer_do_not_deadlock_polyglot_diagnostics() {
        use super::{analyze_python_diagnostics, analyze_shell_diagnostics};
        use std::collections::BTreeMap;

        // >128 KiB (> 64 KiB OS pipe buffer) with a syntax error at the very end.
        let mut big_py = String::with_capacity(160_000);
        for i in 0..4000 {
            big_py.push_str(&format!("x_{i} = {i} + 12345678901234567890\n"));
        }
        big_py.push_str("def broken(:\n");
        let py_diags = analyze_python_diagnostics("big.py", &big_py, &BTreeMap::new()).await;
        assert!(
            py_diags
                .iter()
                .any(|d| d.code == "syntax_error" && d.line >= 4000),
            "expected syntax error at tail of >128 KiB python file: {py_diags:?}"
        );

        let mut big_sh = String::with_capacity(160_000);
        for i in 0..4000 {
            big_sh.push_str(&format!("var_{i}='0123456789abcdef0123456789'\n"));
        }
        big_sh.push_str("if [ 1 -eq 1 ]; then\n");
        let sh_diags = analyze_shell_diagnostics("big.sh", "bash", &big_sh).await;
        assert!(
            sh_diags.iter().any(|d| d.code == "syntax_error"),
            "expected syntax error at tail of >128 KiB shell file: {sh_diags:?}"
        );
    }
}
