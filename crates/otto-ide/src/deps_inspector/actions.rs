//! Manifest dependency actions (`POST /ide/deps/action`) with automatic Local
//! History snapshots before and after mutation.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Duration;

use otto_core::{Error, Result};
use regex::Regex;

use crate::local_history::LocalHistoryStore;
use crate::target::ExecOutput;
use crate::types::{IdeDepsActionReq, IdeDepsActionResp};

use super::{
    parse_cargo_toml, parse_go_mod, parse_gradle_dependencies, parse_gradle_version_catalog,
    parse_package_json, parse_pom_dependencies_scoped, parse_python_deps,
};

pub async fn run_deps_action(
    canon_root: &Path,
    manifest_path: &Path,
    req: &IdeDepsActionReq,
    env_map: &BTreeMap<String, String>,
    history: &LocalHistoryStore,
) -> Result<IdeDepsActionResp> {
    run_deps_action_as(canon_root, manifest_path, req, env_map, history, false).await
}

pub async fn run_deps_action_as(
    canon_root: &Path,
    manifest_path: &Path,
    req: &IdeDepsActionReq,
    env_map: &BTreeMap<String, String>,
    history: &LocalHistoryStore,
    actor_is_root: bool,
) -> Result<IdeDepsActionResp> {
    run_deps_action_scoped(
        canon_root,
        &[canon_root.to_path_buf()],
        manifest_path,
        req,
        env_map,
        history,
        actor_is_root,
    )
    .await
}

pub async fn run_deps_action_scoped(
    canon_root: &Path,
    allowed_roots: &[PathBuf],
    manifest_path: &Path,
    req: &IdeDepsActionReq,
    env_map: &BTreeMap<String, String>,
    history: &LocalHistoryStore,
    actor_is_root: bool,
) -> Result<IdeDepsActionResp> {
    if !manifest_path.is_file() {
        return Err(Error::NotFound(format!(
            "manifest '{}' does not exist",
            manifest_path.display()
        )));
    }
    let fname = manifest_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("");
    let dir = manifest_path.parent().unwrap_or(canon_root).to_path_buf();

    let raw_action = req.action.trim();
    let action = match raw_action {
        "update_single" | "upgrade" => "update_one",
        "update_all" => "update_all_latest",
        "update_direct" => "update_direct_latest",
        other => other,
    };
    // A preview describes files on disk. Never snapshot them or return their
    // contents to replace a possibly unsaved editor buffer.
    if action == "tidy_preview" {
        if fname != "go.mod" {
            return Err(Error::Invalid(format!(
                "unsupported dependency action '{action}' for '{fname}'"
            )));
        }
        let (ok, output) = match run_dep_command(
            "go",
            &["mod", "tidy", "-diff"],
            &dir,
            env_map,
            actor_is_root,
        )
        .await
        {
            Ok(out) => tidy_preview_result(out),
            Err(message) => (false, message),
        };
        return Ok(IdeDepsActionResp {
            ok,
            output,
            updated_content: None,
        });
    }
    let is_readonly_action = matches!(
        action,
        "why" | "maven_tree" | "sync" | "maven_sync" | "gradle_sync" | "vuln_scan"
    );
    if !is_readonly_action {
        let _ = history.record_existing_file_sync(
            canon_root,
            manifest_path,
            "before_deps_action",
            &format!("Before dependency action ({action})"),
            true,
        );
    }

    let (ok, output) = match (fname, action) {
        ("go.mod", _) => {
            run_go_mod_deps_action(action, manifest_path, &dir, req, env_map, actor_is_root).await?
        }
        ("build.zig.zon", "sync") => {
            exec_cmd("zig", &["build", "--fetch"], &dir, env_map, actor_is_root).await?
        }
        ("CMakeLists.txt", "sync") => {
            exec_cmd(
                "cmake",
                &[
                    "-S",
                    ".",
                    "-B",
                    "build",
                    "-DCMAKE_BUILD_TYPE=Debug",
                    "-DCMAKE_EXPORT_COMPILE_COMMANDS=ON",
                ],
                &dir,
                env_map,
                actor_is_root,
            )
            .await?
        }
        ("vcpkg.json", "sync") => {
            exec_cmd("vcpkg", &["install"], &dir, env_map, actor_is_root).await?
        }
        ("conanfile.txt", "sync") => {
            exec_cmd(
                "conan",
                &["install", ".", "--build=missing"],
                &dir,
                env_map,
                actor_is_root,
            )
            .await?
        }
        (f, "sync")
            if {
                let low = f.to_ascii_lowercase();
                low.ends_with(".csproj")
                    || low.ends_with(".fsproj")
                    || low.ends_with(".vbproj")
                    || low == "directory.packages.props"
            } =>
        {
            exec_cmd("dotnet", &["restore"], &dir, env_map, actor_is_root).await?
        }
        (f, "outdated")
            if {
                let low = f.to_ascii_lowercase();
                low.ends_with(".csproj") || low.ends_with(".fsproj") || low.ends_with(".vbproj")
            } =>
        {
            exec_cmd(
                "dotnet",
                &["list", "package", "--outdated"],
                &dir,
                env_map,
                actor_is_root,
            )
            .await?
        }
        (f, "update_one")
            if {
                let low = f.to_ascii_lowercase();
                low.ends_with(".csproj") || low.ends_with(".fsproj") || low.ends_with(".vbproj")
            } =>
        {
            let m = validate_dep_spec("module", req.module.as_deref().unwrap_or(""))?;
            let mut cmd_args = vec!["add", f, "package", m];
            let v_opt = req.version.as_deref().filter(|s| !s.trim().is_empty());
            let clean_v;
            if let Some(rv) = v_opt {
                clean_v = validate_dep_spec("version", rv)?.to_string();
                if clean_v != "latest" && clean_v != "patch" {
                    cmd_args.push("--version");
                    cmd_args.push(&clean_v);
                }
            }
            exec_cmd("dotnet", &cmd_args, &dir, env_map, actor_is_root).await?
        }
        ("pom.xml", "maven_sync" | "sync") => {
            exec_cmd(
                "mvn",
                &["dependency:resolve", "-q"],
                &dir,
                env_map,
                actor_is_root,
            )
            .await?
        }
        ("pom.xml", "maven_tree") => {
            exec_cmd("mvn", &["dependency:tree"], &dir, env_map, actor_is_root).await?
        }
        (
            "build.gradle" | "build.gradle.kts" | "libs.versions.toml",
            "gradle_sync" | "maven_sync" | "sync",
        ) => {
            let work_dir = if fname == "libs.versions.toml"
                && dir.file_name().and_then(|s| s.to_str()) == Some("gradle")
            {
                dir.parent().unwrap_or(&dir).to_path_buf()
            } else {
                dir.clone()
            };
            let bin = if work_dir.join("gradlew").is_file() {
                "./gradlew"
            } else {
                "gradle"
            };
            exec_cmd(
                bin,
                &["dependencies", "--configuration", "compileClasspath"],
                &work_dir,
                env_map,
                actor_is_root,
            )
            .await?
        }
        ("requirements.txt", "sync") => {
            if let Ok((true, out)) = exec_cmd(
                "uv",
                &["pip", "install", "-r", "requirements.txt"],
                &dir,
                env_map,
                actor_is_root,
            )
            .await
            {
                (true, out)
            } else {
                exec_cmd(
                    "python3",
                    &["-m", "pip", "install", "-r", "requirements.txt"],
                    &dir,
                    env_map,
                    actor_is_root,
                )
                .await?
            }
        }
        ("pyproject.toml", "sync") => {
            if let Ok((true, out)) = exec_cmd("uv", &["sync"], &dir, env_map, actor_is_root).await {
                (true, out)
            } else {
                exec_cmd(
                    "python3",
                    &["-m", "pip", "install", "-e", "."],
                    &dir,
                    env_map,
                    actor_is_root,
                )
                .await?
            }
        }
        (_, "vuln_scan") => {
            let inspect = super::inspect_dependencies_scoped(
                manifest_path,
                None,
                env_map,
                allowed_roots,
                actor_is_root,
            )
            .await;
            let cves: usize = inspect.items.iter().map(|i| i.vulnerabilities.len()).sum();
            (
                true,
                format!(
                    "Scanned {} dependencies ({cves} vulnerabilities)",
                    inspect.items.len()
                ),
            )
        }
        (
            _,
            "update_direct_latest"
            | "update_direct_patch"
            | "update_all_latest"
            | "update_all_patch",
        ) => {
            let patch_only = action.ends_with("_patch");
            let direct_only = action.contains("_direct_");
            let inspect = super::inspect_dependencies_scoped(
                manifest_path,
                None,
                env_map,
                allowed_roots,
                actor_is_root,
            )
            .await;
            let mut text = fs::read_to_string(manifest_path)
                .map_err(|e| crate::target::map_io_err("read manifest", manifest_path, e))?;
            let mut count = 0usize;
            for item in &inspect.items {
                if direct_only && item.indirect {
                    continue;
                }
                let target_ver = if patch_only {
                    item.latest_patch.as_deref()
                } else {
                    item.latest_version.as_deref()
                };
                if let Some(v) = target_ver.filter(|v| *v != item.current_version) {
                    if let Some(next) = bump_manifest_version_in_place_scoped(
                        manifest_path,
                        fname,
                        &text,
                        &item.name,
                        v,
                        allowed_roots,
                        actor_is_root,
                    ) {
                        text = next;
                        count += 1;
                    }
                }
            }
            if count > 0 {
                crate::atomic_fs::atomic_write_bytes(manifest_path, text.as_bytes())
                    .map_err(|e| crate::target::map_io_err("write manifest", manifest_path, e))?;
            }
            (true, format!("Updated {count} dependencies"))
        }
        (_, "update_one") => {
            let m = validate_dep_spec("module", req.module.as_deref().unwrap_or(""))?;
            let v = validate_dep_spec("version", req.version.as_deref().unwrap_or(""))?;
            let raw = fs::read_to_string(manifest_path)
                .map_err(|e| crate::target::map_io_err("read manifest", manifest_path, e))?;
            let updated = bump_manifest_version_in_place_scoped(
                manifest_path,
                fname,
                &raw,
                m,
                v,
                allowed_roots,
                actor_is_root,
            )
            .ok_or_else(|| {
                if is_uneditable_manifest_dep(fname, &raw, m) {
                    Error::Invalid(format!(
                        "dependency '{m}' in {fname} has no inline editable version (plugin-managed or omitted) and cannot be bumped in place"
                    ))
                } else {
                    Error::Invalid(format!("dependency '{m}' not found in {fname}"))
                }
            })?;
            crate::atomic_fs::atomic_write_bytes(manifest_path, updated.as_bytes())
                .map_err(|e| crate::target::map_io_err("write manifest", manifest_path, e))?;
            (true, format!("Updated {m} to {v}"))
        }
        _ => {
            return Err(Error::Invalid(format!(
                "unsupported dependency action '{action}' for '{fname}'"
            )));
        }
    };

    let updated_content = fs::read_to_string(manifest_path).ok();
    if !is_readonly_action && ok {
        if let Some(text) = &updated_content {
            let _ = history.record_bytes_sync(
                canon_root,
                manifest_path,
                text.as_bytes(),
                "saved",
                &format!("Dependency action: {action}"),
                true,
            );
        }
    }

    Ok(IdeDepsActionResp {
        ok,
        updated_content,
        output,
    })
}

async fn run_go_mod_deps_action(
    action: &str,
    manifest_path: &Path,
    dir: &Path,
    req: &IdeDepsActionReq,
    env_map: &BTreeMap<String, String>,
    actor_is_root: bool,
) -> Result<(bool, String)> {
    match action {
        "tidy" => exec_cmd("go", &["mod", "tidy"], dir, env_map, actor_is_root).await,
        "vendor" => exec_cmd("go", &["mod", "vendor"], dir, env_map, actor_is_root).await,
        "sync" => exec_cmd("go", &["mod", "download"], dir, env_map, actor_is_root).await,
        "why" => {
            let m = validate_dep_spec("module", req.module.as_deref().unwrap_or(""))?;
            exec_cmd(
                "go",
                &["mod", "why", "-m", "--", m],
                dir,
                env_map,
                actor_is_root,
            )
            .await
        }
        "merge_directives" => {
            let raw = fs::read_to_string(manifest_path)
                .map_err(|e| crate::target::map_io_err("read go.mod", manifest_path, e))?;
            let merged = merge_go_mod_requires(&raw);
            crate::atomic_fs::atomic_write_bytes(manifest_path, merged.as_bytes())
                .map_err(|e| crate::target::map_io_err("write go.mod", manifest_path, e))?;
            Ok((true, "Merged require directives".into()))
        }
        "update_one" => {
            let m = validate_dep_spec("module", req.module.as_deref().unwrap_or(""))?;
            let v = match req.version.as_deref().filter(|s| !s.trim().is_empty()) {
                Some(rv) => validate_dep_spec("version", rv)?,
                None => "latest",
            };
            if v != "latest" && v != "patch" {
                let raw = fs::read_to_string(manifest_path)
                    .map_err(|e| crate::target::map_io_err("read go.mod", manifest_path, e))?;
                if let Some(updated) = bump_go_mod_in_place(&raw, m, v) {
                    crate::atomic_fs::atomic_write_bytes(manifest_path, updated.as_bytes())
                        .map_err(|e| crate::target::map_io_err("write go.mod", manifest_path, e))?;
                }
            }
            if !otto_core::e2e::isolated() {
                let spec = format!("{m}@{v}");
                let (cmd_ok, out) =
                    exec_cmd("go", &["get", "--", &spec], dir, env_map, actor_is_root).await?;
                if !cmd_ok {
                    Ok((false, out))
                } else {
                    Ok((true, format!("Updated {m} to {v}")))
                }
            } else {
                Ok((true, format!("Updated {m} to {v}")))
            }
        }
        "update_direct_latest"
        | "update_direct_patch"
        | "update_all_latest"
        | "update_all_patch" => {
            let patch_only = action.ends_with("_patch");
            let direct_only = action.contains("_direct_");
            if direct_only {
                let raw = fs::read_to_string(manifest_path).unwrap_or_default();
                let direct_mods: Vec<String> = parse_go_mod(&raw)
                    .into_iter()
                    .filter(|d| !d.indirect && validate_dep_spec("module", &d.name).is_ok())
                    .map(|d| {
                        if patch_only {
                            format!("{}@patch", d.name)
                        } else {
                            format!("{}@latest", d.name)
                        }
                    })
                    .collect();
                if direct_mods.is_empty() {
                    Ok((true, "No direct dependencies to update".into()))
                } else {
                    let mut args: Vec<&str> = vec!["get", "--"];
                    for dm in &direct_mods {
                        args.push(dm.as_str());
                    }
                    exec_cmd("go", &args, dir, env_map, actor_is_root).await
                }
            } else {
                let flag = if patch_only { "-u=patch" } else { "-u" };
                exec_cmd("go", &["get", flag, "./..."], dir, env_map, actor_is_root).await
            }
        }
        _ => Err(Error::Invalid(format!(
            "unsupported dependency action '{action}' for 'go.mod'"
        ))),
    }
}

fn is_uneditable_manifest_dep(fname: &str, content: &str, module: &str) -> bool {
    let items = match fname {
        "build.gradle" | "build.gradle.kts" => parse_gradle_dependencies(content),
        "libs.versions.toml" => parse_gradle_version_catalog(content),
        _ => return false,
    };
    items
        .iter()
        .find(|i| i.name == module)
        .is_some_and(|hit| hit.version_col == 0 || hit.version_end_col <= hit.version_col)
}

fn validate_dep_spec<'a>(label: &str, raw: &'a str) -> Result<&'a str> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(Error::Invalid(format!("{label} is required")));
    }
    if trimmed.starts_with('-')
        || trimmed
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '<' | '>' | '"' | '\''))
    {
        return Err(Error::Invalid(format!(
            "invalid {label} '{trimmed}': must not start with '-' or contain whitespace, quotes, or control characters"
        )));
    }
    Ok(trimmed)
}

/// Go exits 1 for changes and for errors. Only the named unified diff on
/// stdout indicates changes. Diagnostics (including downloads) use stderr.
fn tidy_preview_result(out: ExecOutput) -> (bool, String) {
    let ok = !out.stdout_truncated
        && (out.success() || (out.exit_code == 1 && is_go_tidy_diff(&out.stdout)));
    let message = if out.stdout_truncated {
        "Go tidy preview was truncated."
    } else if out.success() {
        "No changes to go.mod or go.sum."
    } else {
        ""
    };
    let mut output = [message, &out.stdout, &out.stderr]
        .into_iter()
        .map(|text| text.trim_end_matches(['\r', '\n']))
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    if !ok && output.trim().is_empty() {
        output = format!("Go tidy preview failed (exit {}).", out.exit_code);
    }
    (ok, output)
}

fn is_go_tidy_diff(stdout: &str) -> bool {
    let mut lines = stdout.lines();
    let headers = match lines.next() {
        Some("diff current/go.mod tidy/go.mod") => ("--- current/go.mod", "+++ tidy/go.mod"),
        Some("diff current/go.sum tidy/go.sum") => ("--- current/go.sum", "+++ tidy/go.sum"),
        _ => return false,
    };
    lines.next() == Some(headers.0)
        && lines.next() == Some(headers.1)
        && lines.next().is_some_and(|hunk| {
            static RE_HUNK: LazyLock<Regex> = LazyLock::new(|| {
                Regex::new(r"^@@ -[0-9]+(,[0-9]+)? \+[0-9]+(,[0-9]+)? @@$")
                    .expect("valid unified diff hunk pattern")
            });
            RE_HUNK.is_match(hunk)
        })
        && lines.any(|line| line.starts_with(['+', '-']))
}

async fn exec_cmd(
    bin: &str,
    args: &[&str],
    dir: &Path,
    env_map: &BTreeMap<String, String>,
    actor_is_root: bool,
) -> Result<(bool, String)> {
    let out = match run_dep_command(bin, args, dir, env_map, actor_is_root).await {
        Ok(out) => out,
        Err(message) => return Ok((false, message)),
    };
    let combined = format!("{}{}", out.stdout, out.stderr);
    Ok((out.exit_code == 0, combined.trim().to_string()))
}

async fn run_dep_command(
    bin: &str,
    args: &[&str],
    dir: &Path,
    env_map: &BTreeMap<String, String>,
    actor_is_root: bool,
) -> std::result::Result<ExecOutput, String> {
    let mut cmd = tokio::process::Command::new(bin);
    cmd.args(args)
        .current_dir(dir)
        .env_clear()
        .envs(crate::environments::shell_env::collect_safe_non_root_base_env())
        .envs(env_map)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    for go_key in [
        "GOPRIVATE",
        "GONOSUMDB",
        "GONOPROXY",
        "GOPATH",
        "GOMODCACHE",
    ] {
        if !env_map.contains_key(go_key) {
            if let Ok(val) = std::env::var(go_key) {
                if !val.is_empty() {
                    cmd.env(go_key, val);
                }
            }
        }
    }
    if actor_is_root && !env_map.contains_key("SSH_AUTH_SOCK") {
        if let Ok(sock) = std::env::var("SSH_AUTH_SOCK") {
            if !sock.is_empty() {
                cmd.env("SSH_AUTH_SOCK", sock);
            }
        }
    }
    // A missing or slow tool is the command failing, like a non-zero exit.
    // Cap stdout/stderr and reap the entire process group on timeout.
    const MAX_DEP_ACTION_OUTPUT_BYTES: usize = 2 * 1024 * 1024;
    crate::target::ssh_exec::run_command_bounded_with_caps(
        cmd,
        None,
        Duration::from_secs(30),
        MAX_DEP_ACTION_OUTPUT_BYTES,
        MAX_DEP_ACTION_OUTPUT_BYTES,
    )
    .await
    .map_err(|e| {
        let msg = e.to_string();
        if msg.contains("timed out") {
            format!("'{bin}' timed out after 30s")
        } else {
            format!("failed to run '{bin}': {msg}")
        }
    })
}

pub fn bump_go_mod_in_place(content: &str, module: &str, new_ver: &str) -> Option<String> {
    let items = parse_go_mod(content);
    let hit = items.iter().find(|i| i.name == module)?;
    Some(replace_line_col_span(
        content,
        hit.version_line,
        hit.version_col,
        hit.version_end_col,
        new_ver,
    ))
}

#[allow(clippy::disallowed_methods)]
pub fn bump_manifest_version_in_place(
    manifest_path: &Path,
    fname: &str,
    content: &str,
    module: &str,
    new_ver: &str,
) -> Option<String> {
    let dir = manifest_path.parent().unwrap_or_else(|| Path::new("."));
    let default_root = fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    bump_manifest_version_in_place_scoped(
        manifest_path,
        fname,
        content,
        module,
        new_ver,
        &[default_root],
        false,
    )
}

pub fn bump_manifest_version_in_place_scoped(
    manifest_path: &Path,
    fname: &str,
    content: &str,
    module: &str,
    new_ver: &str,
    allowed_roots: &[PathBuf],
    caller_is_root: bool,
) -> Option<String> {
    match fname {
        "go.mod" => bump_go_mod_in_place(content, module, new_ver),
        "pom.xml" => {
            let items = parse_pom_dependencies_scoped(
                manifest_path,
                content,
                allowed_roots,
                caller_is_root,
            );
            let hit = items
                .iter()
                .find(|i| i.name == module || i.name.ends_with(&format!(":{module}")))?;
            if let Some(prop) = &hit.property_name {
                if let Some(updated) = replace_xml_property_tag(content, prop, new_ver) {
                    return Some(updated);
                }
            }
            if hit.managed_in.is_some() || hit.current_version.is_empty() {
                let lines: Vec<&str> = content.lines().collect();
                let art_idx = (hit.line as usize).saturating_sub(1);
                let art_line = *lines.get(art_idx)?;
                let indent: String = art_line.chars().take_while(|c| c.is_whitespace()).collect();
                let mut out_lines: Vec<String> = lines.iter().map(|s| (*s).to_string()).collect();
                out_lines.insert(art_idx + 1, format!("{indent}<version>{new_ver}</version>"));
                return Some(
                    out_lines.join("\n") + if content.ends_with('\n') { "\n" } else { "" },
                );
            }
            Some(replace_line_col_span(
                content,
                hit.version_line,
                hit.version_col,
                hit.version_end_col,
                new_ver,
            ))
        }
        "build.gradle" | "build.gradle.kts" => {
            let items = parse_gradle_dependencies(content);
            let hit = items.iter().find(|i| i.name == module)?;
            if hit.version_col == 0
                || hit.version_end_col <= hit.version_col
                || hit.managed_in.is_some()
            {
                return None;
            }
            Some(replace_line_col_span(
                content,
                hit.version_line,
                hit.version_col,
                hit.version_end_col,
                new_ver,
            ))
        }
        "libs.versions.toml" => {
            let items = parse_gradle_version_catalog(content);
            let hit = items.iter().find(|i| i.name == module)?;
            if hit.version_col == 0
                || hit.version_end_col <= hit.version_col
                || hit.managed_in.is_some()
            {
                return None;
            }
            Some(replace_line_col_span(
                content,
                hit.version_line,
                hit.version_col,
                hit.version_end_col,
                new_ver,
            ))
        }
        "package.json" => {
            let items = parse_package_json(content);
            let hit = items.iter().find(|i| i.name == module)?;
            let line = content
                .lines()
                .nth(hit.version_line.saturating_sub(1) as usize)?;
            let cur_slice: String = line
                .chars()
                .skip(hit.version_col.saturating_sub(1) as usize)
                .take(hit.version_end_col.saturating_sub(hit.version_col) as usize)
                .collect();
            let prefix = if cur_slice.starts_with('^') {
                "^"
            } else if cur_slice.starts_with('~') {
                "~"
            } else {
                ""
            };
            Some(replace_line_col_span(
                content,
                hit.version_line,
                hit.version_col,
                hit.version_end_col,
                &format!("{prefix}{new_ver}"),
            ))
        }
        "Cargo.toml" => {
            let items = parse_cargo_toml(content);
            let hit = items.iter().find(|i| i.name == module)?;
            Some(replace_line_col_span(
                content,
                hit.version_line,
                hit.version_col,
                hit.version_end_col,
                new_ver,
            ))
        }
        "requirements.txt" | "pyproject.toml" => {
            let items = parse_python_deps(fname, content);
            let hit = items.iter().find(|i| i.name == module)?;
            Some(replace_line_col_span(
                content,
                hit.version_line,
                hit.version_col,
                hit.version_end_col,
                new_ver,
            ))
        }
        _ => None,
    }
}

fn replace_line_col_span(
    content: &str,
    line_1: u32,
    col_1: u32,
    end_col_1: u32,
    replacement: &str,
) -> String {
    let trailing_nl = content.ends_with('\n');
    let mut lines: Vec<String> = content.lines().map(str::to_string).collect();
    if let Some(target) = lines.get_mut((line_1 as usize).saturating_sub(1)) {
        let chars: Vec<char> = target.chars().collect();
        let s = (col_1 as usize).saturating_sub(1).min(chars.len());
        let e = (end_col_1 as usize).saturating_sub(1).min(chars.len());
        let mut rebuilt = String::new();
        rebuilt.extend(&chars[..s]);
        rebuilt.push_str(replacement);
        rebuilt.extend(&chars[e..]);
        *target = rebuilt;
    }
    let mut joined = lines.join("\n");
    if trailing_nl {
        joined.push('\n');
    }
    joined
}

pub(super) fn merge_go_mod_requires(content: &str) -> String {
    let items = parse_go_mod(content);
    if items.is_empty() {
        return content.to_string();
    }
    let raw_lines: Vec<&str> = content.lines().collect();
    let mut header_lines = Vec::new();
    let mut in_req = false;
    for line in &raw_lines {
        let code_t = line.split_once("//").map_or(*line, |(c, _)| c).trim();
        if let Some(rest) = code_t.strip_prefix("require") {
            if rest.is_empty() || rest.starts_with(char::is_whitespace) || rest.starts_with('(') {
                let after = rest.trim();
                if after.starts_with('(') && !after.contains(')') {
                    in_req = true;
                }
                continue;
            }
        }
        if in_req {
            if code_t.starts_with(')') || code_t.ends_with(')') {
                in_req = false;
            }
            continue;
        }
        header_lines.push((*line).to_string());
    }
    while header_lines.last().is_some_and(|l| l.trim().is_empty()) {
        header_lines.pop();
    }
    let inline_comment_for = |line_no: u32| -> Option<String> {
        let line = raw_lines.get((line_no as usize).saturating_sub(1))?;
        let (_, comment) = line.split_once("//")?;
        let trimmed = comment.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    };
    let direct: Vec<_> = items.iter().filter(|d| !d.indirect).collect();
    let indirect: Vec<_> = items.iter().filter(|d| d.indirect).collect();
    if !direct.is_empty() {
        header_lines.push(String::new());
        header_lines.push("require (".into());
        for d in direct {
            match inline_comment_for(d.line) {
                Some(c) => header_lines.push(format!("\t{} {} // {c}", d.name, d.current_version)),
                None => header_lines.push(format!("\t{} {}", d.name, d.current_version)),
            }
        }
        header_lines.push(")".into());
    }
    if !indirect.is_empty() {
        header_lines.push(String::new());
        header_lines.push("require (".into());
        for d in indirect {
            match inline_comment_for(d.line) {
                Some(c) => header_lines.push(format!("\t{} {} // {c}", d.name, d.current_version)),
                None => {
                    header_lines.push(format!("\t{} {} // indirect", d.name, d.current_version))
                }
            }
        }
        header_lines.push(")".into());
    }
    header_lines.push(String::new());
    header_lines.join("\n")
}

/// Zero-regex replacement for Maven `<prop>...</prop>` tags matching
/// `(<prop>\s*)[^<]*?(\s*</prop>)`, preserving surrounding whitespace.
fn replace_xml_property_tag(content: &str, prop: &str, new_ver: &str) -> Option<String> {
    if prop.is_empty() {
        return None;
    }
    let bytes = content.as_bytes();
    let mut from = 0usize;
    while let Some(rel) = content[from..].find(prop) {
        let prop_start = from + rel;
        let prop_end = prop_start + prop.len();
        from = prop_end;
        if prop_start == 0 || bytes[prop_start - 1] != b'<' || bytes.get(prop_end) != Some(&b'>') {
            continue;
        }
        let after_open = prop_end + 1;
        // Find the next `</prop>` without an intervening `<`.
        let lt_rel = content[after_open..].find('<')?;
        let close_start = after_open + lt_rel;
        if bytes.get(close_start + 1) != Some(&b'/') {
            continue;
        }
        let close_prop_start = close_start + 2;
        let close_prop_end = close_prop_start + prop.len();
        if content
            .get(close_prop_start..close_prop_end)
            .is_some_and(|s| s == prop)
            && bytes.get(close_prop_end) == Some(&b'>')
        {
            let inner = &content[after_open..close_start];
            let lead_ws = inner.len().saturating_sub(inner.trim_start().len());
            let trimmed_start = &inner[lead_ws..];
            let trail_ws = trimmed_start
                .len()
                .saturating_sub(trimmed_start.trim_end().len());
            let inner_trimmed_len = inner.len().saturating_sub(lead_ws).saturating_sub(trail_ws);
            let mut out = String::with_capacity(
                content
                    .len()
                    .saturating_sub(inner_trimmed_len)
                    .saturating_add(new_ver.len()),
            );
            out.push_str(&content[..after_open + lead_ws]);
            out.push_str(new_ver);
            out.push_str(&content[close_start.saturating_sub(trail_ws)..]);
            return Some(out);
        }
    }
    None
}

#[cfg(test)]
mod xml_prop_perf_tests {
    use super::replace_xml_property_tag;

    #[test]
    fn perf_guard_replace_xml_property_tag_parity() {
        let pom = "<properties>\n  <jackson.version> 2.15.0 </jackson.version>\n</properties>";
        assert_eq!(
            replace_xml_property_tag(pom, "jackson.version", "2.18.2").as_deref(),
            Some("<properties>\n  <jackson.version> 2.18.2 </jackson.version>\n</properties>")
        );
        // Nested tag inside property is skipped (matches `[^<]*?`), later valid tag matches.
        let nested = "<ver><inner/>1.0</ver><ver>1.2.3</ver>";
        assert_eq!(
            replace_xml_property_tag(nested, "ver", "2.0.0").as_deref(),
            Some("<ver><inner/>1.0</ver><ver>2.0.0</ver>")
        );
        assert!(replace_xml_property_tag(pom, "missing.ver", "1.0").is_none());
    }
}

#[cfg(test)]
#[path = "actions_tests.rs"]
mod tests;
