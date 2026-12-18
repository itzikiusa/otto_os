//! SQLite persistence, `.env` parsing, Python virtualenv discovery, and SDK
//! override helpers for `EnvironmentManager`.

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::Utc;
use otto_core::{Error, Result};
use otto_state::DbPool;
use serde::{Deserialize, Serialize};
use sqlx::Row;

use crate::netbridge::sanitize_network_bridge;
use crate::toolchains::read_subdirs;
use crate::types::{
    canonical_local_root, IdeNetworkBridgeConfig, IdeProjectEnvironment, IdePythonVenvInfo,
    IdeRunConfig, IdeRunnerKind, IdeTargetKind, IdeTargetSpec,
};

use super::module_sdks::{sanitize_module_go_build_tags, sanitize_module_sdks};

/// Reserved internal `StoredEnvVar.key` persisted inside `env_vars_json` to store
/// per-module SDK overrides (`IdeProjectEnvironment.module_sdks`) without altering
/// SQLite migrations (compatible with rollback binaries). Stripped on load and never
/// exposed in `env_vars` or exported as an OS environment variable.
pub(super) const RESERVED_MODULE_SDKS_KEY: &str = "__otto_module_sdks__";
pub(super) const RESERVED_NETBRIDGE_KEY: &str = "__otto_network_bridge__";
pub(super) const RESERVED_GO_BUILD_TAGS_KEY: &str = "__otto_go_build_tags__";
pub(super) const RESERVED_MODULE_GO_BUILD_TAGS_KEY: &str = "__otto_module_go_build_tags__";
pub(super) const RESERVED_MOBILE_SDKS_KEY: &str = "__otto_mobile_sdks__";
pub(super) const RESERVED_RUN_COVERAGE_KEY: &str = "__otto_coverage__";

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(super) struct StoredMobileSdks {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) android_home: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) flutter_root: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) xcode_developer_dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) zig_home: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) cpp_toolchain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) kotlin_home: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) dotnet_root: Option<String>,
}

pub(crate) fn is_reserved_internal_env_key(key: &str) -> bool {
    key.starts_with("__otto_")
        || matches!(
            key,
            RESERVED_MODULE_SDKS_KEY
                | RESERVED_NETBRIDGE_KEY
                | RESERVED_GO_BUILD_TAGS_KEY
                | RESERVED_MODULE_GO_BUILD_TAGS_KEY
                | RESERVED_MOBILE_SDKS_KEY
                | RESERVED_RUN_COVERAGE_KEY
        )
}

/// Environment variables that hijack dynamic linkers, compilers, JVM/Node/Python/Go/Rust
/// startup hooks, SDK roots, `PATH`, `HOME`/`XDG_*`/`TMPDIR`, or non-interactive shells.
/// Forbidden for untrusted/non-root callers across `env_vars`, `.env` files, run overrides, and DAP.
pub(crate) fn is_dangerous_loader_env_key(key: &str) -> bool {
    let upper = key.trim().to_ascii_uppercase();
    upper.starts_with("DYLD_")
        || upper.starts_with("LD_")
        || upper.starts_with("GIT_CONFIG_")
        || upper.starts_with("NPM_CONFIG_")
        || upper.starts_with("XDG_")
        || upper.starts_with("PKG_CONFIG_")
        || upper.starts_with("CGO_")
        || upper.starts_with("DOTNET_")
        || upper.starts_with("CORECLR_")
        || upper.starts_with("COMPLUS_")
        || (upper.starts_with("CARGO_TARGET_")
            && (upper.ends_with("_LINKER") || upper.ends_with("_RUNNER")))
        || matches!(
            upper.as_str(),
            "PATH"
                | "HOME"
                | "USERPROFILE"
                | "TMPDIR"
                | "TMP"
                | "TEMP"
                | "VIRTUAL_ENV"
                | "PYTHONHOME"
                | "PYTHONPATH"
                | "PYTHONUSERBASE"
                | "PYTHONSTARTUP"
                | "__PYVENV_LAUNCHER__"
                | "GOROOT"
                | "GOPATH"
                | "GOFLAGS"
                | "GOENV"
                | "GOCACHEPROG"
                | "GOTOOLDIR"
                | "GOTOOLCHAIN"
                | "GOPROXY"
                | "GOSUMDB"
                | "GONOSUMDB"
                | "GONOPROXY"
                | "GOPRIVATE"
                | "CC"
                | "CXX"
                | "FC"
                | "AR"
                | "LD"
                | "GCCGO"
                | "PKG_CONFIG"
                | "JAVA_HOME"
                | "JAVA_OPTS"
                | "JAVA_TOOL_OPTIONS"
                | "JDK_JAVA_OPTIONS"
                | "_JAVA_OPTIONS"
                | "MAVEN_OPTS"
                | "GRADLE_OPTS"
                | "GRADLE_USER_HOME"
                | "SBT_OPTS"
                | "ANT_OPTS"
                | "CARGO_HOME"
                | "RUSTUP_HOME"
                | "RUSTUP_TOOLCHAIN"
                | "CARGO_BUILD_RUSTC"
                | "CARGO_BUILD_RUSTC_WRAPPER"
                | "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER"
                | "RUSTC"
                | "RUSTC_WRAPPER"
                | "RUSTC_WORKSPACE_WRAPPER"
                | "RUSTFLAGS"
                | "CARGO_ENCODED_RUSTFLAGS"
                | "ZIG_LIB_DIR"
                | "ZIG_GLOBAL_CACHE_DIR"
                | "ZIG_LOCAL_CACHE_DIR"
                | "NODE_OPTIONS"
                | "NODE_PATH"
                | "NODE_EXTRA_CA_CERTS"
                | "BASH_ENV"
                | "ENV"
                | "ZDOTDIR"
                | "SHELLOPTS"
                | "BASHOPTS"
                | "CDPATH"
                | "IFS"
                | "GIT_SSH"
                | "GIT_SSH_COMMAND"
                | "GIT_EXEC_PATH"
                | "GIT_TEMPLATE_DIR"
                | "GIT_EXTERNAL_DIFF"
                | "GIT_ASKPASS"
                | "SSH_ASKPASS"
                | "PERL5OPT"
                | "PERL5LIB"
                | "RUBYOPT"
                | "RUBYLIB"
                | "GLIBC_TUNABLES"
        )
}

/// Internal SQLite representation inside `ide_project_environments.env_vars_json`.
/// Never stores plaintext values when `secret == true`; stores `secret_ref` only.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct StoredEnvVar {
    pub(super) key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) value: Option<String>,
    #[serde(default)]
    pub(super) secret: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) secret_ref: Option<String>,
}

/// Safe, non-evaluating `.env` key-value parser supporting `#` comments,
/// `export KEY=VAL`, single/double quotes, and `\n` / `\"` escapes.
pub fn parse_dotenv(content: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let line = line.strip_prefix("export ").map(str::trim).unwrap_or(line);
        let Some((raw_k, raw_v)) = line.split_once('=') else {
            continue;
        };
        let key = raw_k.trim();
        if !is_valid_env_key(key) {
            continue;
        }
        let v = raw_v.trim();
        let val = if let Some(inner) = v.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
            if inner.contains('\\') {
                inner
                    .replace("\\n", "\n")
                    .replace("\\r", "\r")
                    .replace("\\t", "\t")
                    .replace("\\\"", "\"")
            } else {
                inner.to_string()
            }
        } else if let Some(inner) = v.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')) {
            inner.to_string()
        } else {
            v.split(" #").next().unwrap_or(v).trim().to_string()
        };
        out.insert(key.to_string(), val);
    }
    out
}

pub(crate) fn is_valid_env_key(key: &str) -> bool {
    let mut chars = key.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    (first.is_ascii_alphabetic() || first == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

pub(super) fn secret_key_ref(project_key: &str, var_name: &str) -> String {
    let mut hash: u64 = 0xcbf29ce484222325;
    for b in project_key.as_bytes() {
        hash ^= u64::from(*b);
        hash = hash.wrapping_mul(0x100000001b3);
    }
    format!("ide-env:{hash:016x}:{var_name}")
}

pub(super) fn clean_opt(opt: &Option<String>) -> Option<String> {
    opt.as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
}

pub(crate) fn push_unique(vec: &mut Vec<String>, item: String) {
    if !item.is_empty() && !vec.contains(&item) {
        vec.push(item);
    }
}

pub(crate) fn apply_run_config_sdk_override(
    runner: IdeRunnerKind,
    sdk_path: &str,
    target_kind: IdeTargetKind,
    map: &mut BTreeMap<String, String>,
    path_dirs: &mut Vec<String>,
) {
    let trimmed = sdk_path.trim_end_matches('/');
    match runner {
        IdeRunnerKind::GoRun | IdeRunnerKind::GoBuild | IdeRunnerKind::GoTest => {
            map.insert("GOROOT".into(), trimmed.to_string());
            push_unique(path_dirs, format!("{trimmed}/bin"));
        }
        IdeRunnerKind::JavaMain
        | IdeRunnerKind::JavaJunit
        | IdeRunnerKind::Kotest
        | IdeRunnerKind::Maven
        | IdeRunnerKind::Gradle => {
            map.insert("JAVA_HOME".into(), trimmed.to_string());
            push_unique(path_dirs, format!("{trimmed}/bin"));
        }
        IdeRunnerKind::CargoRun | IdeRunnerKind::CargoTest => {
            if trimmed.starts_with('/') {
                push_unique(path_dirs, format!("{trimmed}/bin"));
            } else {
                map.insert("RUSTUP_TOOLCHAIN".into(), trimmed.to_string());
            }
        }
        IdeRunnerKind::ZigBuild | IdeRunnerKind::ZigRun | IdeRunnerKind::ZigTest => {
            if trimmed.starts_with('/') {
                push_unique(path_dirs, format!("{trimmed}/bin"));
                push_unique(path_dirs, trimmed.to_string());
            }
        }
        IdeRunnerKind::Cmake
        | IdeRunnerKind::Ctest
        | IdeRunnerKind::CppRun
        | IdeRunnerKind::Make
        | IdeRunnerKind::Meson
        | IdeRunnerKind::Unreal => {
            super::env_layers::apply_cpp_toolchain_env(trimmed, target_kind, map, path_dirs);
        }
        IdeRunnerKind::DotnetBuild
        | IdeRunnerKind::DotnetRun
        | IdeRunnerKind::DotnetTest
        | IdeRunnerKind::UnityAttach => {
            if trimmed.starts_with('/') {
                map.insert("DOTNET_ROOT".into(), trimmed.to_string());
                push_unique(path_dirs, trimmed.to_string());
                push_unique(path_dirs, format!("{trimmed}/bin"));
            }
        }
        IdeRunnerKind::Python | IdeRunnerKind::Pytest => {
            let p = Path::new(trimmed);
            if p.is_file() {
                if let Some(bin_dir) = p.parent() {
                    push_unique(path_dirs, bin_dir.to_string_lossy().into_owned());
                    if let Some(venv) = bin_dir.parent() {
                        if venv.join("pyvenv.cfg").is_file() || target_kind == IdeTargetKind::Ssh {
                            map.insert("VIRTUAL_ENV".into(), venv.to_string_lossy().into_owned());
                        }
                    }
                }
            } else {
                if Path::new(trimmed).join("pyvenv.cfg").is_file() {
                    map.insert("VIRTUAL_ENV".into(), trimmed.to_string());
                }
                push_unique(path_dirs, format!("{trimmed}/bin"));
            }
        }
        IdeRunnerKind::Node
        | IdeRunnerKind::Npm
        | IdeRunnerKind::Vitest
        | IdeRunnerKind::Jest
        | IdeRunnerKind::Playwright
        | IdeRunnerKind::Karma
        | IdeRunnerKind::ReactNative => {
            push_unique(path_dirs, format!("{trimmed}/bin"));
        }
        IdeRunnerKind::Xcode => {
            map.insert("DEVELOPER_DIR".into(), trimmed.to_string());
        }
        IdeRunnerKind::Flutter => {
            map.insert("FLUTTER_ROOT".into(), trimmed.to_string());
            push_unique(path_dirs, format!("{trimmed}/bin"));
        }
        IdeRunnerKind::Shell | IdeRunnerKind::Compound | IdeRunnerKind::Custom => {
            if trimmed.starts_with('/') {
                push_unique(path_dirs, format!("{trimmed}/bin"));
            }
        }
    }
}

pub(super) fn validate_attached_folder_path(
    target: &IdeTargetSpec,
    raw_folder: &str,
) -> Result<String> {
    let trimmed = raw_folder.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err(Error::Invalid("folder path must not be empty".into()));
    }
    if trimmed.contains("..") {
        return Err(Error::Invalid("folder path must not contain '..'".into()));
    }
    if !trimmed.starts_with('/') {
        return Err(Error::Invalid(
            "attached project folder must be an absolute path".into(),
        ));
    }
    if target.kind == IdeTargetKind::Local {
        let canon = std::fs::canonicalize(trimmed).map_err(|e| {
            Error::Invalid(format!(
                "attached project folder '{trimmed}' not found: {e}"
            ))
        })?;
        if !canon.is_dir() {
            return Err(Error::Invalid(format!(
                "attached project folder '{}' is not a directory",
                canon.display()
            )));
        }
        let canon_str = canon.to_string_lossy().into_owned();
        if is_forbidden_sensitive_dir(&canon_str) {
            return Err(Error::Forbidden(
                "refusing to attach sensitive credential directory".into(),
            ));
        }
        crate::target::enforce_non_root_path(&canon)?;
        Ok(canon_str)
    } else {
        Ok(crate::target::normalize_posix_clean_root(trimmed))
    }
}

fn is_forbidden_sensitive_dir(path: &str) -> bool {
    if path == "/" || path == "/etc" || path == "/private/etc" {
        return true;
    }
    if let Some(home) = dirs::home_dir() {
        let hs = home.to_string_lossy();
        for rel in [".ssh", ".aws", ".gnupg", ".kube", ".config/gcloud"] {
            let blocked = format!("{}/{rel}", hs.trim_end_matches('/'));
            if path == blocked || path.starts_with(&format!("{blocked}/")) {
                return true;
            }
        }
    }
    false
}

pub(super) async fn persist_project_roots(
    pool: &DbPool,
    target: &IdeTargetSpec,
    roots: &[String],
) -> Result<()> {
    let roots_json = serde_json::to_string(roots)
        .map_err(|e| Error::Internal(format!("serialize additional_roots_json: {e}")))?;
    let now = Utc::now().to_rfc3339();
    let target_kind = match target.kind {
        IdeTargetKind::Local => "local",
        IdeTargetKind::Ssh => "ssh",
    };
    sqlx::query(
        r#"INSERT INTO ide_project_environments (
               project_key, target_kind, root_path, connection_id,
               additional_roots_json, updated_at
           ) VALUES (?, ?, ?, ?, ?, ?)
           ON CONFLICT(project_key) DO UPDATE SET
               additional_roots_json = excluded.additional_roots_json,
               updated_at = excluded.updated_at"#,
    )
    .bind(target.project_key())
    .bind(target_kind)
    .bind(&target.root)
    .bind(&target.connection_id)
    .bind(&roots_json)
    .bind(&now)
    .execute(pool)
    .await
    .map_err(|e| Error::Internal(format!("persist additional_roots_json: {e}")))?;
    Ok(())
}

pub(crate) fn safe_join_allowed_roots(
    allowed_roots: &[String],
    rel_or_abs: &str,
) -> Option<PathBuf> {
    if Path::new(rel_or_abs).is_absolute() {
        let cc = std::fs::canonicalize(rel_or_abs).ok()?;
        for root in allowed_roots {
            if let Ok(cr) = std::fs::canonicalize(root) {
                if cc.starts_with(&cr) {
                    return Some(cc);
                }
            }
        }
        return None;
    }
    if rel_or_abs.contains("..") {
        return None;
    }
    for root in allowed_roots {
        let cand = Path::new(root).join(rel_or_abs);
        if let (Ok(cr), Ok(cc)) = (std::fs::canonicalize(root), std::fs::canonicalize(&cand)) {
            if cc.starts_with(&cr) {
                return Some(cc);
            }
        }
    }
    None
}

fn decode_project_env_row(
    row: &sqlx::sqlite::SqliteRow,
) -> (IdeProjectEnvironment, Vec<StoredEnvVar>) {
    let raw_json: String = row.try_get("env_vars_json").unwrap_or_else(|_| "[]".into());
    let raw_stored: Vec<StoredEnvVar> = serde_json::from_str(&raw_json).unwrap_or_default();
    let mut module_sdks: BTreeMap<String, String> = BTreeMap::new();
    let mut network_bridge: Option<IdeNetworkBridgeConfig> = None;
    let mut go_build_tags: Vec<String> = Vec::new();
    let mut module_go_build_tags: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut mobile_sdks = StoredMobileSdks::default();
    let mut stored: Vec<StoredEnvVar> = Vec::with_capacity(raw_stored.len());
    for item in raw_stored {
        if item.key == RESERVED_MODULE_SDKS_KEY {
            if let Some(raw_map) = &item.value {
                if let Ok(parsed) = serde_json::from_str::<BTreeMap<String, String>>(raw_map) {
                    module_sdks = sanitize_module_sdks(&parsed);
                }
            }
        } else if item.key == RESERVED_NETBRIDGE_KEY {
            if let Some(raw_nb) = &item.value {
                if let Ok(parsed) = serde_json::from_str::<IdeNetworkBridgeConfig>(raw_nb) {
                    network_bridge = sanitize_network_bridge(Some(parsed)).ok().flatten();
                }
            }
        } else if item.key == RESERVED_GO_BUILD_TAGS_KEY {
            if let Some(raw_tags) = &item.value {
                if let Ok(parsed) = serde_json::from_str::<Vec<String>>(raw_tags) {
                    go_build_tags =
                        crate::lsp_service::validate_go_build_tags(&parsed).unwrap_or_default();
                }
            }
        } else if item.key == RESERVED_MODULE_GO_BUILD_TAGS_KEY {
            if let Some(raw_mod_tags) = &item.value {
                if let Ok(parsed) =
                    serde_json::from_str::<BTreeMap<String, Vec<String>>>(raw_mod_tags)
                {
                    module_go_build_tags =
                        sanitize_module_go_build_tags(&parsed).unwrap_or_default();
                }
            }
        } else if item.key == RESERVED_MOBILE_SDKS_KEY {
            if let Some(raw_mob) = &item.value {
                if let Ok(parsed) = serde_json::from_str::<StoredMobileSdks>(raw_mob) {
                    mobile_sdks = parsed;
                }
            }
        } else if !is_reserved_internal_env_key(&item.key) {
            stored.push(item);
        }
    }
    let roots_json: String = row
        .try_get("additional_roots_json")
        .unwrap_or_else(|_| "[]".into());
    let additional_roots: Vec<String> = serde_json::from_str(&roots_json).unwrap_or_default();
    let inherit_shell_env = row.try_get::<i64, _>("inherit_shell_env").unwrap_or(1) != 0;

    let env = IdeProjectEnvironment {
        java_home: row.try_get("java_home").ok().flatten(),
        go_root: row.try_get("go_root").ok().flatten(),
        rust_toolchain: row.try_get("rust_toolchain").ok().flatten(),
        zig_home: mobile_sdks.zig_home,
        cpp_toolchain: mobile_sdks.cpp_toolchain,
        kotlin_home: mobile_sdks.kotlin_home,
        dotnet_root: mobile_sdks.dotnet_root,
        node_home: row.try_get("node_home").ok().flatten(),
        python_interpreter: row.try_get("python_interpreter").ok().flatten(),
        android_home: mobile_sdks.android_home,
        flutter_root: mobile_sdks.flutter_root,
        xcode_developer_dir: mobile_sdks.xcode_developer_dir,
        dotenv_path: row.try_get("dotenv_path").ok().flatten(),
        extra_path: row.try_get("extra_path").ok().flatten(),
        inherit_shell_env,
        additional_roots,
        module_sdks,
        go_build_tags,
        module_go_build_tags,
        network_bridge,
        env_vars: Vec::new(),
    };
    (env, stored)
}

pub(super) async fn load_stored_project_env(
    pool: &DbPool,
    project_key: &str,
) -> Result<(IdeProjectEnvironment, Vec<StoredEnvVar>)> {
    let row = sqlx::query(
        r#"SELECT java_home, go_root, rust_toolchain, node_home, python_interpreter,
                  dotenv_path, extra_path, env_vars_json, additional_roots_json, inherit_shell_env
           FROM ide_project_environments WHERE project_key = ?"#,
    )
    .bind(project_key)
    .fetch_optional(pool)
    .await
    .map_err(|e| Error::Internal(format!("query ide_project_environments: {e}")))?;

    let Some(row) = row else {
        return Ok((IdeProjectEnvironment::default(), Vec::new()));
    };
    Ok(decode_project_env_row(&row))
}

/// 0.7.0 keyed a local project by the root as opened; `IdeTargetSpec::project_key` now
/// resolves symlinks. Copy such rows (environment, run configurations) to the canonical key
/// unless that key already has its own; the originals stay, so a rollback to 0.7.0 still finds
/// them. Runs once (a settings marker), so a copy the person deletes later stays deleted. A
/// secret keeps working: the row stores its Keychain `secret_ref`, it is not derived from the key.
pub(super) async fn adopt_canonical_local_keys(pool: &DbPool) -> Result<()> {
    const DONE: &str = "ide.symlinked_project_keys_copied";
    let settings = otto_state::SettingsRepo::new(pool.clone());
    if settings.get(DONE).await?.is_some() {
        return Ok(());
    }
    let keys: Vec<String> = sqlx::query_scalar(
        "SELECT project_key FROM ide_project_environments WHERE project_key LIKE 'local:%'
         UNION SELECT project_key FROM ide_run_configs WHERE project_key LIKE 'local:%'",
    )
    .fetch_all(pool)
    .await
    .map_err(|e| Error::Internal(format!("query local project keys: {e}")))?;
    for old in keys {
        let new = format!("local:{}", canonical_local_root(&old["local:".len()..]));
        if new == old {
            continue;
        }
        for table in ["ide_project_environments", "ide_run_configs"] {
            let cols: Vec<String> = sqlx::query_scalar("SELECT name FROM pragma_table_info(?1)")
                .bind(table)
                .fetch_all(pool)
                .await
                .map_err(|e| Error::Internal(format!("columns of {table}: {e}")))?;
            let pick: Vec<&str> = cols
                .iter()
                .map(|c| match c.as_str() {
                    "project_key" => "?1",
                    // A run configuration's id is the table's key: the copy gets its own.
                    "id" => "'rc_' || lower(hex(randomblob(8)))",
                    c => c,
                })
                .collect();
            let sql = format!(
                "INSERT INTO {table} ({}) SELECT {} FROM {table} WHERE project_key = ?2
                 AND NOT EXISTS (SELECT 1 FROM {table} WHERE project_key = ?1)",
                cols.join(", "),
                pick.join(", ")
            );
            sqlx::query(sqlx::AssertSqlSafe(sql))
                .bind(&new)
                .bind(&old)
                .execute(pool)
                .await
                .map_err(|e| Error::Internal(format!("copy {table} rows: {e}")))?;
        }
    }
    settings.put(DONE, &serde_json::json!(true)).await
}

pub(super) async fn load_all_stored_project_envs(
    pool: &DbPool,
) -> Result<Vec<(String, IdeProjectEnvironment, Vec<StoredEnvVar>)>> {
    let rows = sqlx::query(
        r#"SELECT project_key, java_home, go_root, rust_toolchain, node_home, python_interpreter,
                  dotenv_path, extra_path, env_vars_json, additional_roots_json, inherit_shell_env
           FROM ide_project_environments"#,
    )
    .fetch_all(pool)
    .await
    .map_err(|e| Error::Internal(format!("query all ide_project_environments: {e}")))?;

    let mut out = Vec::with_capacity(rows.len());
    for row in &rows {
        let key: String = row.try_get("project_key").unwrap_or_default();
        if !key.is_empty() {
            let (env, stored) = decode_project_env_row(row);
            out.push((key, env, stored));
        }
    }
    Ok(out)
}

pub(super) fn row_to_run_config(row: &sqlx::sqlite::SqliteRow) -> IdeRunConfig {
    let runner_s: String = row.try_get("runner").unwrap_or_else(|_| "custom".into());
    let runner: IdeRunnerKind = serde_json::from_value(serde_json::Value::String(runner_s))
        .unwrap_or(IdeRunnerKind::Custom);
    let args_s: String = row.try_get("args_json").unwrap_or_else(|_| "[]".into());
    let flags_s: String = row
        .try_get("build_flags_json")
        .unwrap_or_else(|_| "[]".into());
    let env_s: String = row
        .try_get("env_overrides_json")
        .unwrap_or_else(|_| "{}".into());
    let compound_s: String = row
        .try_get("compound_ids_json")
        .unwrap_or_else(|_| "[]".into());
    let maven_s: String = row
        .try_get("maven_profiles_json")
        .unwrap_or_else(|_| "[]".into());
    let spring_s: String = row
        .try_get("spring_profiles_json")
        .unwrap_or_else(|_| "[]".into());
    let inherit_shell_env = row.try_get::<i64, _>("inherit_shell_env").unwrap_or(1) != 0;
    let skip_tests = row.try_get::<i64, _>("skip_tests").unwrap_or(0) != 0;
    let offline = row.try_get::<i64, _>("offline").unwrap_or(0) != 0;
    let mut env_overrides: BTreeMap<String, String> =
        serde_json::from_str(&env_s).unwrap_or_default();
    let coverage = env_overrides
        .remove(RESERVED_RUN_COVERAGE_KEY)
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"));
    env_overrides.retain(|k, _| !is_reserved_internal_env_key(k));

    IdeRunConfig {
        id: row.try_get("id").unwrap_or_default(),
        name: row.try_get("name").unwrap_or_default(),
        runner,
        command: row.try_get("command").ok().flatten(),
        args: serde_json::from_str(&args_s).unwrap_or_default(),
        build_flags: serde_json::from_str(&flags_s).unwrap_or_default(),
        cwd: row.try_get("cwd").ok().flatten(),
        env_overrides,
        env_file: row.try_get("env_file").ok().flatten(),
        inherit_shell_env,
        sdk_path: row.try_get("sdk_path").ok().flatten(),
        toolchain_id: row.try_get("toolchain_id").ok().flatten(),
        before_launch: row.try_get("before_launch").ok().flatten(),
        target_path: row.try_get("target_path").ok().flatten(),
        test_filter: row.try_get("test_filter").ok().flatten(),
        test_path: Vec::new(),
        compound_configs: serde_json::from_str(&compound_s).unwrap_or_default(),
        maven_profiles: serde_json::from_str(&maven_s).unwrap_or_default(),
        spring_profiles: serde_json::from_str(&spring_s).unwrap_or_default(),
        skip_tests,
        offline,
        coverage,
        auto_detected: false,
    }
}

pub(super) fn discover_local_dotenv_files(root: &Path) -> Vec<String> {
    const CANDIDATES: &[&str] = &[
        ".env",
        ".env.local",
        ".env.development",
        ".env.test",
        ".env.staging",
        ".env.production",
    ];
    CANDIDATES
        .iter()
        .filter(|c| root.join(c).is_file())
        .map(|c| (*c).to_string())
        .collect()
}

const GLOBAL_PYTHON_VENV_TTL: Duration = Duration::from_secs(60);
const GLOBAL_PYTHON_VENV_CACHE_CAP: usize = 8;

type GlobalPythonVenvEntry = (PathBuf, bool, Instant, Vec<IdePythonVenvInfo>);

fn global_python_venv_cache() -> &'static Mutex<Vec<GlobalPythonVenvEntry>> {
    static CACHE: OnceLock<Mutex<Vec<GlobalPythonVenvEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Vec::new()))
}

#[allow(clippy::disallowed_methods)] // bounded local env scan executed inside spawn_blocking
fn push_unique_venv(
    out: &mut Vec<IdePythonVenvInfo>,
    seen: &mut HashSet<PathBuf>,
    p: PathBuf,
    kind: &str,
    ver: Option<String>,
) {
    let canon = std::fs::canonicalize(&p).unwrap_or_else(|_| p.clone());
    if !seen.insert(canon) {
        return;
    }
    let version = ver
        .or_else(|| read_pyvenv_version(&p))
        .or_else(|| read_conda_python_version(&p))
        .unwrap_or_else(|| "3".into());
    out.push(IdePythonVenvInfo {
        version,
        path: p.to_string_lossy().into_owned(),
        kind: kind.into(),
    });
}

/// Scan only per-workspace local virtualenv folders (`.venv`, `venv`, `env`, `.env`)
/// under a single project root.
#[allow(clippy::disallowed_methods)] // bounded local env scan executed inside spawn_blocking
pub(crate) fn discover_root_python_venvs(root: &Path) -> Vec<IdePythonVenvInfo> {
    let mut out = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    for dir_name in [".venv", "venv", "env", ".env"] {
        let p = root.join(dir_name);
        if p.join("bin/python").is_file() {
            let kind = if p.join("pyvenv.cfg").is_file()
                && std::fs::read_to_string(p.join("pyvenv.cfg"))
                    .map(|c| c.contains("uv ="))
                    .unwrap_or(false)
            {
                "uv"
            } else {
                "venv"
            };
            push_unique_venv(&mut out, &mut seen, p, kind, None);
        }
    }
    out
}

/// Scan global machine-level Python environments (Otto-managed `uv` interpreters,
/// Conda registries/installations, and Poetry virtualenvs). Memoized for 60 s per
/// `(data_dir, e2e_isolated)` so multi-root projects do not repeat global filesystem scans.
#[allow(clippy::disallowed_methods)] // bounded local env scan executed inside spawn_blocking
pub(crate) fn discover_global_python_venvs(data_dir: &Path) -> Vec<IdePythonVenvInfo> {
    let isolated = otto_core::e2e::isolated();
    let cache = global_python_venv_cache();
    {
        let guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, _, at, cached)) = guard
            .iter()
            .find(|(dir, iso, _, _)| dir == data_dir && *iso == isolated)
        {
            if at.elapsed() < GLOBAL_PYTHON_VENV_TTL {
                return cached.clone();
            }
        }
    }

    let mut out = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    for py_dir in read_subdirs(&data_dir.join("toolchains/python/interpreters"))
        .into_iter()
        .take(16)
    {
        if py_dir.join("bin/python3").is_file() {
            let ver = py_dir
                .file_name()
                .and_then(|s| s.to_str())
                .map(str::to_string);
            push_unique_venv(&mut out, &mut seen, py_dir, "uv", ver);
        }
    }
    if !isolated {
        if let Some(home) = dirs::home_dir() {
            // 1. Conda's own registry (`~/.conda/environments.txt`) lists every created conda env.
            if let Ok(env_list) = std::fs::read_to_string(home.join(".conda/environments.txt")) {
                for line in env_list.lines().take(24) {
                    let trimmed = line.trim();
                    if trimmed.is_empty() || trimmed.starts_with('#') {
                        continue;
                    }
                    let p = PathBuf::from(trimmed);
                    if p.join("bin/python").is_file() {
                        push_unique_venv(&mut out, &mut seen, p, "conda", None);
                    }
                }
            }
            // 2. Base conda installations
            for base in [
                home.join("miniconda3"),
                home.join("anaconda3"),
                home.join("miniforge3"),
                home.join("mambaforge"),
                PathBuf::from("/opt/homebrew/Caskroom/miniconda/base"),
                PathBuf::from("/opt/homebrew/Caskroom/miniforge/base"),
                PathBuf::from("/opt/anaconda3"),
            ] {
                if base.join("bin/python").is_file() && base.join("conda-meta").is_dir() {
                    push_unique_venv(&mut out, &mut seen, base.clone(), "conda", None);
                }
                for d in read_subdirs(&base.join("envs")).into_iter().take(12) {
                    if d.join("bin/python").is_file() {
                        push_unique_venv(&mut out, &mut seen, d, "conda", None);
                    }
                }
            }
            // 3. Additional ~/.conda/envs and Poetry virtualenvs
            for (kind, parent) in [
                ("conda", home.join(".conda/envs")),
                ("poetry", home.join("Library/Caches/pypoetry/virtualenvs")),
                ("poetry", home.join(".cache/pypoetry/virtualenvs")),
            ] {
                for d in read_subdirs(&parent).into_iter().take(12) {
                    if d.join("bin/python").is_file() {
                        push_unique_venv(&mut out, &mut seen, d, kind, None);
                    }
                }
            }
        }
    }

    {
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        guard.retain(|(dir, iso, at, _)| {
            !(dir == data_dir && *iso == isolated) && at.elapsed() < GLOBAL_PYTHON_VENV_TTL
        });
        if guard.len() >= GLOBAL_PYTHON_VENV_CACHE_CAP {
            guard.remove(0);
        }
        guard.push((
            data_dir.to_path_buf(),
            isolated,
            Instant::now(),
            out.clone(),
        ));
    }
    out
}

#[allow(clippy::disallowed_methods)] // bounded local env scan executed inside spawn_blocking
pub(crate) fn discover_local_python_venvs(root: &Path, data_dir: &Path) -> Vec<IdePythonVenvInfo> {
    let mut out = discover_root_python_venvs(root);
    let mut seen: HashSet<PathBuf> = out
        .iter()
        .map(|v| {
            let p = PathBuf::from(&v.path);
            std::fs::canonicalize(&p).unwrap_or(p)
        })
        .collect();
    for gv in discover_global_python_venvs(data_dir) {
        let p = PathBuf::from(&gv.path);
        let canon = std::fs::canonicalize(&p).unwrap_or(p);
        if seen.insert(canon) {
            out.push(gv);
        }
    }
    out
}

#[allow(clippy::disallowed_methods)]
fn read_conda_python_version(env_dir: &Path) -> Option<String> {
    let rd = std::fs::read_dir(env_dir.join("conda-meta")).ok()?;
    for entry in rd.flatten().take(256) {
        let name = entry.file_name().to_string_lossy().into_owned();
        if let Some(rest) = name.strip_prefix("python-") {
            if let Some(ver) = rest.split('-').next() {
                if ver.chars().next().is_some_and(|c| c.is_ascii_digit()) {
                    return Some(ver.to_string());
                }
            }
        }
    }
    None
}

pub(super) fn read_pyvenv_version(venv: &Path) -> Option<String> {
    let cfg = std::fs::read_to_string(venv.join("pyvenv.cfg")).ok()?;
    cfg.lines()
        .find_map(|l| {
            let (k, v) = l.split_once('=')?;
            matches!(k.trim(), "version" | "version_info").then(|| v.trim().to_string())
        })
        .filter(|s| !s.is_empty())
}
