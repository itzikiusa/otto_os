//! Document formatting helpers (`goimports`/`gofmt`, `rustfmt`, `prettier`,
//! `ruff`/`black`, `google-java-format`, `shfmt`, `buf`) and deterministic
//! fallback formatters (including RFC 4180 multiline CSV/TSV formatting).

use std::collections::BTreeMap;
use std::time::Duration;

use tokio::io::AsyncWriteExt;

#[path = "prettier_config.rs"]
mod prettier_config;

use self::prettier_config::{
    plan_prettier_args, prettier_was_refused, PrettierPlan, PRETTIER_PLAN_ROOT, PRETTIER_PLAN_USER,
    PRETTIER_SKIPPED, PRETTIER_SKIP_CMD,
};
use super::{code_mask_for_line, symbols_data};
use crate::target::ResolvedTarget;
use crate::IdeCtx;

/// Project environment variable through which root opts a project in to
/// prettier loading a config that runs code (see `prettier_config.rs`).
pub(super) const TRUST_FORMATTER_CONFIG_ENV: &str = "OTTO_IDE_TRUST_FORMATTER_CONFIG";

pub(super) fn formatter_candidates(
    lang: &str,
    path: &str,
    organize_imports: bool,
    caller_is_root: bool,
) -> Vec<(&'static str, String, Vec<String>)> {
    let _ = organize_imports;
    match lang {
        "go" => vec![
            ("goimports", "goimports".into(), vec![]),
            ("gofmt", "gofmt".into(), vec![]),
        ],
        "rust" => vec![(
            "rustfmt",
            "rustfmt".into(),
            vec!["--edition".into(), "2021".into()],
        )],
        "zig" => vec![(
            "zig fmt",
            "zig".into(),
            vec!["fmt".into(), "--stdin".into()],
        )],
        "c" | "cpp" => vec![(
            "clang-format",
            "clang-format".into(),
            vec![format!("--assume-filename={path}")],
        )],
        "csharp" => vec![(
            "csharpier",
            "csharpier".into(),
            vec!["format".into(), "--write-stdout".into()],
        )],
        "fsharp" => vec![(
            "fantomas",
            "fantomas".into(),
            vec!["--stdin".into(), "--stdout".into()],
        )],
        "python" => vec![
            (
                "ruff",
                "ruff".into(),
                vec![
                    "format".into(),
                    "--stdin-filename".into(),
                    path.to_string(),
                    "-".into(),
                ],
            ),
            ("black", "black".into(), vec!["-q".into(), "-".into()]),
        ],
        "java" => vec![(
            "google-java-format",
            "google-java-format".into(),
            vec!["-".into()],
        )],
        "kotlin" => vec![
            (
                "ktfmt",
                "ktfmt".into(),
                vec![format!("--stdin-name={path}"), "-".into()],
            ),
            (
                "ktlint",
                "ktlint".into(),
                vec!["--format".into(), "--stdin".into()],
            ),
        ],
        "shell" | "bash" | "sh" | "zsh" => vec![(
            "shfmt",
            "shfmt".into(),
            vec!["-i".into(), "2".into(), "-ci".into(), "-".into()],
        )],
        "javascript" | "typescript" | "json" | "jsonc" | "css" | "scss" | "html" | "markdown"
        | "yaml" | "graphql" | "svelte" => {
            // Prettier's argv is planned per request from the project's config
            // (`prettier_config.rs`): data configs are honoured, a config that
            // runs code is refused and the second candidate answers "skipped"
            // instead of falling through to another formatter.
            let plan = if caller_is_root {
                PRETTIER_PLAN_ROOT
            } else {
                PRETTIER_PLAN_USER
            };
            let prettier_args = vec![plan.into(), "--stdin-filepath".into(), path.to_string()];
            vec![
                ("prettier", "prettier".into(), prettier_args),
                (
                    PRETTIER_SKIPPED,
                    PRETTIER_SKIP_CMD.into(),
                    vec![path.to_string()],
                ),
                (
                    "biome",
                    "biome".into(),
                    vec![
                        "format".into(),
                        "--stdin-file-path".into(),
                        path.to_string(),
                    ],
                ),
            ]
        }
        "protobuf" => vec![("buf", "buf".into(), vec!["format".into(), "-".into()])],
        _ => Vec::new(),
    }
}

pub(super) fn try_native_data_format(lang: &str, path: &str, content: &str) -> Option<String> {
    let lower = path.to_ascii_lowercase();
    if lang == "jsonl" || lower.ends_with(".jsonl") || lower.ends_with(".ndjson") {
        let mut out = Vec::new();
        for raw in content.lines() {
            let t = raw.trim();
            if t.is_empty() {
                continue;
            }
            let val: serde_json::Value = serde_json::from_str(t).ok()?;
            out.push(serde_json::to_string(&val).ok()?);
        }
        return Some(if out.is_empty() {
            String::new()
        } else {
            format!("{}\n", out.join("\n"))
        });
    }
    if lang == "json" && !lower.ends_with(".jsonc") {
        let val: serde_json::Value = serde_json::from_str(content).ok()?;
        let pretty = serde_json::to_string_pretty(&val).ok()?;
        return Some(format!("{pretty}\n"));
    }
    if matches!(lang, "csv" | "tsv") {
        let first = content.lines().find(|l| !l.trim().is_empty())?;
        let delim = symbols_data::detect_csv_delimiter(path, lang, first);
        let parsed_rows = parse_rfc4180_records(content, delim);
        let mut rows = Vec::with_capacity(parsed_rows.len());
        let delim_str = delim.to_string();
        for raw_cells in parsed_rows {
            let cells: Vec<String> = raw_cells
                .into_iter()
                .map(|(raw_cell, was_quoted)| {
                    let cell = if was_quoted {
                        raw_cell
                    } else {
                        raw_cell.trim().to_string()
                    };
                    let needs_quotes = cell.contains(delim)
                        || cell.contains('"')
                        || cell.contains('\n')
                        || cell.contains('\r')
                        || (was_quoted && cell.trim() != cell);
                    if needs_quotes {
                        format!("\"{}\"", cell.replace('"', "\"\""))
                    } else {
                        cell
                    }
                })
                .collect();
            rows.push(cells.join(&delim_str));
        }
        return Some(if rows.is_empty() {
            String::new()
        } else {
            format!("{}\n", rows.join("\n"))
        });
    }
    None
}

/// Quote-aware RFC 4180 record scanner that preserves `\r` and `\n` inside quoted
/// fields within a single record and distinguishes quoted vs unquoted cells.
fn parse_rfc4180_records(content: &str, delim: char) -> Vec<Vec<(String, bool)>> {
    let mut rows: Vec<Vec<(String, bool)>> = Vec::new();
    let mut cur_row: Vec<(String, bool)> = Vec::new();
    let mut cur_cell = String::new();
    let mut cell_was_quoted = false;
    let mut in_quotes = false;
    let mut chars = content.chars().peekable();

    let push_row_if_non_blank = |rows: &mut Vec<Vec<(String, bool)>>, row: Vec<(String, bool)>| {
        if row.len() == 1 && !row[0].1 && row[0].0.trim().is_empty() {
            return;
        }
        if !row.is_empty() {
            rows.push(row);
        }
    };

    while let Some(ch) = chars.next() {
        if in_quotes {
            if ch == '"' {
                if chars.peek() == Some(&'"') {
                    let _ = chars.next();
                    cur_cell.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                cur_cell.push(ch);
            }
            continue;
        }

        if ch == '"' && cur_cell.trim().is_empty() && !cell_was_quoted {
            cur_cell.clear();
            in_quotes = true;
            cell_was_quoted = true;
        } else if ch == delim {
            cur_row.push((std::mem::take(&mut cur_cell), cell_was_quoted));
            cell_was_quoted = false;
        } else if ch == '\r' {
            if chars.peek() == Some(&'\n') {
                let _ = chars.next();
            }
            cur_row.push((std::mem::take(&mut cur_cell), cell_was_quoted));
            cell_was_quoted = false;
            push_row_if_non_blank(&mut rows, std::mem::take(&mut cur_row));
        } else if ch == '\n' {
            cur_row.push((std::mem::take(&mut cur_cell), cell_was_quoted));
            cell_was_quoted = false;
            push_row_if_non_blank(&mut rows, std::mem::take(&mut cur_row));
        } else {
            cur_cell.push(ch);
        }
    }

    if !cur_row.is_empty() || cell_was_quoted || !cur_cell.trim().is_empty() {
        cur_row.push((cur_cell, cell_was_quoted));
        push_row_if_non_blank(&mut rows, cur_row);
    }

    rows
}

pub(super) async fn run_stdin_formatter(
    ctx: &dyn IdeCtx,
    resolved: &ResolvedTarget,
    cmd: &str,
    args: &[String],
    env_map: &BTreeMap<String, String>,
    input: &str,
) -> Option<String> {
    let cwd = match resolved {
        ResolvedTarget::Local { root, .. } => Some(root.to_string_lossy().into_owned()),
        ResolvedTarget::Ssh { root, .. } => Some(root.clone()),
    };
    let planned = cmd == "prettier"
        && args
            .first()
            .is_some_and(|a| a == PRETTIER_PLAN_ROOT || a == PRETTIER_PLAN_USER);
    if cmd == PRETTIER_SKIP_CMD {
        let file = args.first().map(String::as_str).unwrap_or("");
        let trusted = formatter_config_trusted(ctx, resolved, env_map);
        // Unchanged buffer, labelled with the reason; otherwise not ours.
        return prettier_was_refused(resolved, file, trusted).then(|| input.to_string());
    }
    let args = if planned {
        match plan_prettier_args(
            resolved,
            args,
            formatter_config_trusted(ctx, resolved, env_map),
        ) {
            PrettierPlan::Run(argv) => argv,
            PrettierPlan::Refuse => return None,
        }
    } else {
        args.to_vec()
    };
    let mut child = ctx
        .ide()
        .targets
        .spawn_piped(resolved, cmd, &args, cwd.as_deref(), env_map)
        .await
        .ok()?;
    if let Some(mut stdin) = child.stdin.take() {
        if stdin.write_all(input.as_bytes()).await.is_err() {
            let _ = child.kill().await;
            return None;
        }
        drop(stdin);
    }
    let out = tokio::time::timeout(Duration::from_secs(10), child.wait_with_output())
        .await
        .ok()?
        .ok()?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let snippet: String = stderr.trim().chars().take(240).collect();
        tracing::warn!(
            formatter = cmd,
            exit_code = ?out.status.code(),
            stderr = %snippet,
            "IDE stdin formatter exited non-zero"
        );
        return None;
    }
    String::from_utf8(out.stdout).ok()
}

/// The project opted in to formatter configs that run code: its stored
/// project environment (`IdeProjectEnvironment::env_vars` — the probe env the
/// formatter runs with does NOT carry project vars) or the run env sets
/// [`TRUST_FORMATTER_CONFIG_ENV`]`=1`. Only root may change those vars, and
/// the plan honours it for a root caller only.
fn formatter_config_trusted(
    ctx: &dyn IdeCtx,
    resolved: &ResolvedTarget,
    env_map: &BTreeMap<String, String>,
) -> bool {
    let is_one = |v: &str| v.trim() == "1";
    if env_map
        .get(TRUST_FORMATTER_CONFIG_ENV)
        .is_some_and(|v| is_one(v))
    {
        return true;
    }
    let ResolvedTarget::Local { root, .. } = resolved else {
        return false;
    };
    ctx.ide()
        .environments
        .cached_project_env(&root.to_string_lossy())
        .is_some_and(|env| {
            env.env_vars.iter().any(|v| {
                v.key == TRUST_FORMATTER_CONFIG_ENV
                    && !v.secret
                    && v.value.as_deref().is_some_and(is_one)
            })
        })
}

pub(super) fn organize_imports_if_requested(lang: &str, content: &str) -> String {
    let lines: Vec<&str> = content.lines().collect();
    if let Some((_, organized)) =
        super::code_actions::build_organize_imports_action(lang, &lines, content)
    {
        organized
    } else {
        content.to_string()
    }
}

pub fn format_builtin_fallback(lang: &str, content: &str) -> String {
    format_builtin_fallback_opts(lang, content, false)
}

pub fn format_builtin_fallback_opts(lang: &str, content: &str, organize_imports: bool) -> String {
    let formatted = format_builtin_fallback_inner(lang, content);
    if organize_imports {
        organize_imports_if_requested(lang, &formatted)
    } else {
        formatted
    }
}

fn format_builtin_fallback_inner(lang: &str, content: &str) -> String {
    if matches!(lang, "json" | "jsonl" | "csv" | "tsv") {
        let fake_path = format!("doc.{lang}");
        if let Some(formatted) = try_native_data_format(lang, &fake_path, content) {
            return formatted;
        }
    }
    if matches!(lang, "shell" | "bash" | "sh" | "zsh") {
        return format_shell_fallback(content);
    }
    // Code is left alone: brace counting can't see multi-line strings (template literals, raw
    // strings, text blocks) and every project has its own indent, so re-indenting it here broke
    // more than it fixed. A real formatter (prettier, gofmt, rustfmt, …) runs before this.
    if matches!(
        lang,
        "java"
            | "kotlin"
            | "javascript"
            | "typescript"
            | "rust"
            | "go"
            | "zig"
            | "c"
            | "cpp"
            | "protobuf"
    ) {
        return content.to_string();
    }
    // JSON strings never span lines, so its brace depth is exact.
    let brace_indent = matches!(lang, "json" | "jsonc");
    let mut depth = 0usize;
    let mut out = String::with_capacity(content.len().saturating_add(64));
    let mut blanks = 0usize;
    let mut pending_blanks = 0usize;
    let mut has_non_empty = false;
    let mut in_block = false;

    for raw in content.lines() {
        // Two trailing spaces are a Markdown hard line break.
        let trimmed_end = if lang == "markdown" {
            raw
        } else {
            raw.trim_end()
        };
        if trimmed_end.trim().is_empty() {
            blanks += 1;
            if blanks <= 2 {
                pending_blanks += 1;
            }
            continue;
        }
        blanks = 0;
        if has_non_empty {
            out.push('\n');
        }
        for _ in 0..pending_blanks {
            out.push('\n');
        }
        pending_blanks = 0;
        has_non_empty = true;
        if !brace_indent {
            out.push_str(trimmed_end);
            continue;
        }
        let trimmed = trimmed_end.trim_start();
        let mask = code_mask_for_line(lang, trimmed, &mut in_block);
        let mut leading = 0usize;
        let mut in_leading = true;
        let mut opens = 0usize;
        let mut closes = 0usize;
        let bytes = trimmed.as_bytes();
        let mut i = 0usize;
        while i < bytes.len() {
            let b = bytes[i];
            if b < 0x80 {
                if mask.get(i).copied().unwrap_or(false) {
                    if in_leading {
                        if matches!(b, b'}' | b')' | b']') {
                            leading += 1;
                        } else {
                            in_leading = false;
                        }
                    }
                    if b == b'{' {
                        opens += 1;
                    } else if b == b'}' {
                        closes += 1;
                    }
                }
                i += 1;
            } else {
                if in_leading && mask.get(i).copied().unwrap_or(false) {
                    in_leading = false;
                }
                i += trimmed[i..].chars().next().map_or(1, char::len_utf8);
            }
        }
        for _ in 0..depth.saturating_sub(leading) {
            out.push_str("  ");
        }
        out.push_str(trimmed);
        depth = if opens >= closes {
            depth + (opens - closes)
        } else {
            depth.saturating_sub(closes - opens)
        };
    }

    if has_non_empty {
        out.push('\n');
    }
    out
}

fn format_shell_fallback(content: &str) -> String {
    let mut depth = 0usize;
    let mut out = String::with_capacity(content.len().saturating_add(64));
    let mut blanks = 0usize;
    let mut pending_blanks = 0usize;
    let mut has_non_empty = false;
    for raw in content.lines() {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            blanks += 1;
            if blanks <= 2 {
                pending_blanks += 1;
            }
            continue;
        }
        blanks = 0;
        if has_non_empty {
            out.push('\n');
        }
        for _ in 0..pending_blanks {
            out.push('\n');
        }
        pending_blanks = 0;
        has_non_empty = true;
        let deindent_before = matches!(trimmed, "fi" | "done" | "esac" | "}")
            || trimmed.starts_with("elif ")
            || trimmed == "else"
            || trimmed.starts_with(";;");
        let line_depth = if deindent_before {
            depth.saturating_sub(1)
        } else {
            depth
        };
        for _ in 0..line_depth {
            out.push_str("  ");
        }
        out.push_str(trimmed);

        if matches!(trimmed, "fi" | "done" | "esac" | "}") {
            depth = depth.saturating_sub(1);
        }
        let code_part = trimmed.split('#').next().unwrap_or("").trim();
        if code_part.ends_with("; then")
            || code_part == "then"
            || code_part.ends_with("; do")
            || code_part == "do"
            || code_part.ends_with('{')
            || (code_part.starts_with("case ") && code_part.ends_with(" in"))
        {
            depth += 1;
        }
    }
    if has_non_empty {
        out.push('\n');
    }
    out
}

/// One formatter configuration layer ordered from highest to lowest precedence (OT-16.14).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FormatterScopeLayer {
    pub scope: String,
    pub source_label: String,
    pub settings: BTreeMap<String, String>,
}

/// Reported setting key where two or more formatter scopes disagree.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FormatterScopeConflict {
    pub key: String,
    pub effective_value: String,
    pub winning_scope: String,
    pub overridden_values: Vec<(String, String)>,
}

/// Compare formatter settings across precedence-ordered scopes and return every
/// key whose effective value overrides a conflicting lower-precedence setting (OT-16.14).
pub fn inspect_formatter_scope_conflicts(
    ordered_layers: &[FormatterScopeLayer],
) -> Vec<FormatterScopeConflict> {
    let mut keys: Vec<String> = Vec::new();
    for layer in ordered_layers {
        for k in layer.settings.keys() {
            if !keys.contains(k) {
                keys.push(k.clone());
            }
        }
    }
    keys.sort();

    let mut conflicts = Vec::new();
    for key in keys {
        let mut winner: Option<(&str, &str)> = None;
        let mut overridden: Vec<(String, String)> = Vec::new();
        for layer in ordered_layers {
            let Some(val) = layer.settings.get(&key) else {
                continue;
            };
            match winner {
                None => winner = Some((layer.scope.as_str(), val.as_str())),
                Some((_, win_val)) if win_val != val.as_str() => {
                    overridden.push((layer.scope.clone(), val.clone()));
                }
                Some(_) => {}
            }
        }
        if let Some((win_scope, win_val)) = winner.filter(|_| !overridden.is_empty()) {
            conflicts.push(FormatterScopeConflict {
                key,
                effective_value: win_val.to_string(),
                winning_scope: win_scope.to_string(),
                overridden_values: overridden,
            });
        }
    }
    conflicts
}

fn editorconfig_section_matches(section: &str, file_name: &str, rel_path: &str) -> bool {
    let trimmed = section.trim();
    if trimmed.is_empty() {
        return false;
    }
    if trimmed == "*" {
        return true;
    }
    // Expand simple `{a,b,c}` brace groups
    let patterns: Vec<String> =
        if let (Some(open), Some(close)) = (trimmed.find('{'), trimmed.find('}')) {
            if open < close {
                let prefix = &trimmed[..open];
                let suffix = &trimmed[close + 1..];
                trimmed[open + 1..close]
                    .split(',')
                    .map(|part| format!("{prefix}{}{suffix}", part.trim()))
                    .collect()
            } else {
                vec![trimmed.to_string()]
            }
        } else {
            vec![trimmed.to_string()]
        };
    let target = if trimmed.contains('/') {
        rel_path
    } else {
        file_name
    };
    patterns.iter().any(|pat| {
        if let Some(ext) = pat.strip_prefix("*.") {
            target
                .rsplit_once('.')
                .is_some_and(|(_, e)| e.eq_ignore_ascii_case(ext))
        } else if pat.contains('*') {
            let parts: Vec<&str> = pat.split('*').collect();
            let mut rest = target;
            for (idx, part) in parts.iter().enumerate() {
                if part.is_empty() {
                    continue;
                }
                if idx == 0 {
                    let Some(next) = rest.strip_prefix(part) else {
                        return false;
                    };
                    rest = next;
                } else if idx == parts.len() - 1 {
                    if !rest.ends_with(part) {
                        return false;
                    }
                    rest = "";
                } else if let Some(pos) = rest.find(part) {
                    rest = &rest[pos + part.len()..];
                } else {
                    return false;
                }
            }
            true
        } else {
            target.eq_ignore_ascii_case(pat)
        }
    })
}

fn parse_editorconfig_settings(
    text: &str,
    file_name: &str,
    rel_path: &str,
) -> (bool, BTreeMap<String, String>) {
    let mut is_root = false;
    let mut active_section: Option<String> = None;
    let mut matched = false;
    let mut settings = BTreeMap::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let sec = line[1..line.len() - 1].trim().to_string();
            matched = editorconfig_section_matches(&sec, file_name, rel_path);
            active_section = Some(sec);
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim().to_ascii_lowercase();
        if active_section.is_none() {
            if key == "root" && val == "true" {
                is_root = true;
            }
            continue;
        }
        if !matched {
            continue;
        }
        match key.as_str() {
            "indent_style"
            | "indent_size"
            | "tab_width"
            | "end_of_line"
            | "insert_final_newline"
            | "trim_trailing_whitespace"
            | "max_line_length" => {
                settings.insert(key, val);
            }
            _ => {}
        }
    }
    (is_root, settings)
}

/// Inspect real on-disk formatter configuration layers for `file_path` under `project_root`
/// (`.editorconfig` nearest-first up to `project_root`, `.prettierrc*`, `biome.json`,
/// `rustfmt.toml`, plus user IDE preferences) and return both the resolved layers and
/// every detected conflict via [`inspect_formatter_scope_conflicts`] (OT-16.14).
#[allow(clippy::disallowed_methods)]
pub fn inspect_file_formatter_layers(
    project_root: &std::path::Path,
    file_path: &std::path::Path,
    user_tab_size: Option<u32>,
    user_indent_style: Option<&str>,
    user_eol: Option<&str>,
) -> (Vec<FormatterScopeLayer>, Vec<FormatterScopeConflict>) {
    let Ok(canon_root) = project_root.canonicalize() else {
        return (Vec::new(), Vec::new());
    };
    let Some(canon_file) = otto_core::secret_paths::canonicalize_prospective(file_path) else {
        return (Vec::new(), Vec::new());
    };
    let Ok(relative) = canon_file.strip_prefix(&canon_root) else {
        return (Vec::new(), Vec::new());
    };
    // Never start the ancestor walk at the parent of the project itself.
    let Some(file_name) = relative.file_name().and_then(|n| n.to_str()) else {
        return (Vec::new(), Vec::new());
    };
    let rel_path = relative.to_string_lossy().replace('\\', "/");

    // Each config can itself be a symlink. Apply the same project and
    // protected-file checks as navigation, without any SDK search roots.
    let read_config = |path: &std::path::Path| {
        super::navigation::read_confined_nav_file(
            path,
            std::slice::from_ref(&canon_root),
            &[],
            false,
        )
        .map(|(_, text)| text)
    };

    let mut layers: Vec<FormatterScopeLayer> = Vec::new();

    // 1. Walk `.editorconfig` files from the file's directory up to `canon_root`.
    let mut ec_merged: BTreeMap<String, String> = BTreeMap::new();
    let mut ec_sources: Vec<String> = Vec::new();
    let mut cur_dir = canon_file.parent().map(std::path::Path::to_path_buf);
    while let Some(dir) = cur_dir {
        let candidate = dir.join(".editorconfig");
        if let Some(text) = read_config(&candidate) {
            let (is_root, found) = parse_editorconfig_settings(&text, file_name, &rel_path);
            if !found.is_empty() {
                let label = candidate
                    .strip_prefix(&canon_root)
                    .map(|p| p.to_string_lossy().replace('\\', "/"))
                    .unwrap_or_else(|_| candidate.display().to_string());
                ec_sources.push(label);
                for (k, v) in found {
                    ec_merged.entry(k).or_insert(v);
                }
            }
            if is_root {
                break;
            }
        }
        if dir == canon_root {
            break;
        }
        cur_dir = dir.parent().map(std::path::Path::to_path_buf);
    }
    if !ec_merged.is_empty() {
        layers.push(FormatterScopeLayer {
            scope: "editorconfig".into(),
            source_label: ec_sources.join(", "),
            settings: ec_merged,
        });
    }

    // 2. Project formatter config files (`.prettierrc`, `.prettierrc.json`, `biome.json`, `rustfmt.toml`).
    for name in [".prettierrc", ".prettierrc.json"] {
        let p = canon_root.join(name);
        if let Some(text) = read_config(&p) {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) {
                let mut settings = BTreeMap::new();
                if let Some(w) = val.get("tabWidth").and_then(|v| v.as_u64()) {
                    settings.insert("indent_size".into(), w.to_string());
                }
                if let Some(tabs) = val.get("useTabs").and_then(|v| v.as_bool()) {
                    settings.insert(
                        "indent_style".into(),
                        if tabs { "tab" } else { "space" }.into(),
                    );
                }
                if let Some(eol) = val.get("endOfLine").and_then(|v| v.as_str()) {
                    settings.insert("end_of_line".into(), eol.to_ascii_lowercase());
                }
                if let Some(pw) = val.get("printWidth").and_then(|v| v.as_u64()) {
                    settings.insert("max_line_length".into(), pw.to_string());
                }
                if !settings.is_empty() {
                    layers.push(FormatterScopeLayer {
                        scope: "prettier".into(),
                        source_label: name.into(),
                        settings,
                    });
                    break;
                }
            }
        }
    }

    let biome = canon_root.join("biome.json");
    if let Some(text) = read_config(&biome) {
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&text) {
            if let Some(fmt) = val.get("formatter") {
                let mut settings = BTreeMap::new();
                if let Some(w) = fmt.get("indentWidth").and_then(|v| v.as_u64()) {
                    settings.insert("indent_size".into(), w.to_string());
                }
                if let Some(style) = fmt.get("indentStyle").and_then(|v| v.as_str()) {
                    settings.insert("indent_style".into(), style.to_ascii_lowercase());
                }
                if let Some(eol) = fmt.get("lineEnding").and_then(|v| v.as_str()) {
                    settings.insert("end_of_line".into(), eol.to_ascii_lowercase());
                }
                if let Some(lw) = fmt.get("lineWidth").and_then(|v| v.as_u64()) {
                    settings.insert("max_line_length".into(), lw.to_string());
                }
                if !settings.is_empty() {
                    layers.push(FormatterScopeLayer {
                        scope: "project_formatter".into(),
                        source_label: "biome.json".into(),
                        settings,
                    });
                }
            }
        }
    }

    let rustfmt = canon_root.join("rustfmt.toml");
    if file_name.ends_with(".rs") {
        if let Some(text) = read_config(&rustfmt) {
            let mut settings = BTreeMap::new();
            for line in text.lines() {
                let t = line.trim();
                if let Some((k, v)) = t.split_once('=') {
                    let key = k.trim();
                    let val = v.trim().trim_matches('"');
                    match key {
                        "tab_spaces" => {
                            settings.insert("indent_size".into(), val.into());
                        }
                        "hard_tabs" => {
                            settings.insert(
                                "indent_style".into(),
                                if val == "true" { "tab" } else { "space" }.into(),
                            );
                        }
                        "max_width" => {
                            settings.insert("max_line_length".into(), val.into());
                        }
                        _ => {}
                    }
                }
            }
            if !settings.is_empty() {
                layers.push(FormatterScopeLayer {
                    scope: "project_formatter".into(),
                    source_label: "rustfmt.toml".into(),
                    settings,
                });
            }
        }
    }

    // 3. User IDE Editor Preferences layer.
    let mut user_settings = BTreeMap::new();
    if let Some(ts) = user_tab_size {
        user_settings.insert("indent_size".into(), ts.to_string());
    }
    if let Some(style) = user_indent_style.filter(|s| !s.trim().is_empty()) {
        user_settings.insert("indent_style".into(), style.to_ascii_lowercase());
    }
    if let Some(eol) = user_eol.filter(|s| !s.trim().is_empty()) {
        user_settings.insert("end_of_line".into(), eol.to_ascii_lowercase());
    }
    if !user_settings.is_empty() {
        layers.push(FormatterScopeLayer {
            scope: "user_ide".into(),
            source_label: "IDE Editor Preferences".into(),
            settings: user_settings,
        });
    }

    let conflicts = inspect_formatter_scope_conflicts(&layers);
    (layers, conflicts)
}

#[cfg(test)]
mod trust_tests {
    use super::*;

    /// E5: prettier's argv is always planned (never a bare `prettier` that
    /// discovers and runs the repo's JS config), and a refused prettier is
    /// answered by the "skipped" candidate, not by the next formatter.
    #[test]
    fn prettier_candidates_are_planned_and_followed_by_the_skip_answer() {
        for (is_root, marker) in [(true, PRETTIER_PLAN_ROOT), (false, PRETTIER_PLAN_USER)] {
            let cands = formatter_candidates("typescript", "/w/a.ts", false, is_root);
            assert_eq!(cands[0].0, "prettier");
            assert_eq!(cands[0].2[0], marker);
            assert_eq!(cands[1].0, PRETTIER_SKIPPED);
            assert_eq!(cands[1].1, PRETTIER_SKIP_CMD);
            assert_eq!(cands[2].0, "biome");
        }
    }

    #[test]
    fn perf_guard_format_brace_and_shell_fallback_single_pass_parity() {
        let jsonc_in = "\r\n\r\n{\r\n\"a\": {\r\n\"b\": \"}not-close{\",\r\n\"ü\": 1\r\n}\r\n\r\n\r\n\r\n}\r\n\r\n";
        let expected_jsonc =
            "\n\n{\n  \"a\": {\n    \"b\": \"}not-close{\",\n    \"ü\": 1\n  }\n\n\n}\n";
        assert_eq!(
            format_builtin_fallback_inner("jsonc", jsonc_in),
            expected_jsonc
        );
        assert_eq!(format_builtin_fallback_inner("jsonc", "\n\n\r\n"), "");

        let sh_in = "if true; then\r\necho hi\r\n\r\n\r\n\r\nelse\r\necho bye\r\nfi\r\n\r\n";
        let expected_sh = "if true; then\n  echo hi\n\n\nelse\n  echo bye\nfi\n";
        assert_eq!(format_shell_fallback(sh_in), expected_sh);
        assert_eq!(format_shell_fallback("   \n\n"), "");
    }

    #[test]
    fn formatter_scope_conflicts_report_winning_and_overridden_scopes() {
        let layers = vec![
            FormatterScopeLayer {
                scope: "editorconfig".into(),
                source_label: ".editorconfig".into(),
                settings: BTreeMap::from([
                    ("indent_size".into(), "4".into()),
                    ("end_of_line".into(), "lf".into()),
                ]),
            },
            FormatterScopeLayer {
                scope: "prettier".into(),
                source_label: ".prettierrc".into(),
                settings: BTreeMap::from([
                    ("indent_size".into(), "2".into()),
                    ("end_of_line".into(), "lf".into()),
                ]),
            },
            FormatterScopeLayer {
                scope: "user_ide".into(),
                source_label: "IDE Preferences".into(),
                settings: BTreeMap::from([("indent_size".into(), "2".into())]),
            },
        ];

        let conflicts = inspect_formatter_scope_conflicts(&layers);
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].key, "indent_size");
        assert_eq!(conflicts[0].effective_value, "4");
        assert_eq!(conflicts[0].winning_scope, "editorconfig");
        assert_eq!(
            conflicts[0].overridden_values,
            vec![
                ("prettier".to_string(), "2".to_string()),
                ("user_ide".to_string(), "2".to_string()),
            ]
        );
    }

    #[test]
    fn inspect_file_formatter_layers_reads_editorconfig_and_flags_ide_mismatch() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(
            root.join(".editorconfig"),
            "root = true\n\n[*.ts]\nindent_style = space\nindent_size = 4\nend_of_line = lf\n",
        )
        .unwrap();
        let src = root.join("src");
        std::fs::create_dir_all(&src).unwrap();
        let file = src.join("billing.ts");
        std::fs::write(&file, "export const x = 1;\n").unwrap();

        let (layers, conflicts) =
            inspect_file_formatter_layers(root, &file, Some(2), Some("space"), Some("lf"));
        assert_eq!(layers.len(), 2);
        assert_eq!(layers[0].scope, "editorconfig");
        assert_eq!(
            layers[0].settings.get("indent_size").map(String::as_str),
            Some("4")
        );
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].key, "indent_size");
        assert_eq!(conflicts[0].effective_value, "4");
        assert_eq!(conflicts[0].winning_scope, "editorconfig");
    }

    #[test]
    fn formatter_layers_stop_at_the_project_for_an_unsaved_file() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("project");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(tmp.path().join(".editorconfig"), "[*]\nindent_size=9\n").unwrap();
        std::fs::write(root.join(".editorconfig"), "[*.rs]\nindent_style=tab\n").unwrap();
        let inspect =
            |file: &std::path::Path| inspect_file_formatter_layers(&root, file, None, None, None).0;
        assert!(inspect(&root).is_empty());
        assert!(inspect(&root.join("../new.rs")).is_empty());
        assert!(inspect(&tmp.path().join("new.rs")).is_empty());
        let layers = inspect(&root.join("missing/new.rs"));
        assert_eq!(layers.len(), 1);
        assert_eq!(layers[0].settings["indent_style"], "tab");
        assert!(!layers[0].settings.contains_key("indent_size"));
    }

    #[cfg(unix)]
    #[test]
    fn formatter_layers_confine_file_and_config_symlinks() {
        use std::os::unix::fs::symlink;

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("project");
        std::fs::create_dir(&root).unwrap();
        for (name, text) in [
            (".editorconfig", "[*]\nindent_size=9\n"),
            (".prettierrc", r#"{"tabWidth":9}"#),
            (".prettierrc.json", r#"{"tabWidth":9}"#),
            ("biome.json", r#"{"formatter":{"indentWidth":9}}"#),
            ("rustfmt.toml", "tab_spaces = 9"),
        ] {
            let outside = tmp.path().join(name);
            std::fs::write(&outside, text).unwrap();
            symlink(outside, root.join(name)).unwrap();
        }
        let inspect =
            |file: &str| inspect_file_formatter_layers(&root, &root.join(file), None, None, None).0;
        assert!(inspect("new.rs").is_empty());

        // A legitimate in-project config must still be ignored for escaping files.
        std::fs::write(root.join("local.toml"), "tab_spaces = 2").unwrap();
        std::fs::remove_file(root.join("rustfmt.toml")).unwrap();
        symlink("local.toml", root.join("rustfmt.toml")).unwrap();
        assert_eq!(inspect("new.rs")[0].settings["indent_size"], "2");
        let outside = tmp.path().join("outside.rs");
        std::fs::write(&outside, "").unwrap();
        symlink(outside, root.join("link.rs")).unwrap();
        symlink(tmp.path(), root.join("link")).unwrap();
        assert!(inspect("link.rs").is_empty());
        assert!(inspect("link/new.rs").is_empty());
    }
}
