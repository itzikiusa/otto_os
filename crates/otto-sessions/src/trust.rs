//! Pre-trust workspace folders for agent CLIs so new sessions don't stall on
//! interactive "do you trust this folder?" prompts.
//!
//! Otto workspaces are explicitly chosen by the user, so the daemon marks
//! them trusted in each CLI's own config before spawning:
//! - claude: `~/.claude.json` → `projects.<path>.hasTrustDialogAccepted`
//! - codex:  `~/.codex/config.toml` → `[projects."<path>"] trust_level`
//! - grok:   `~/.grok/trusted_folders.toml` → folder-trust grant (MCP/hooks/LSP)
//!
//! Unknown providers are left alone (best effort, never fatal). The runtime
//! [`crate::prompt_guard`] still auto-accepts residual prompts for custom CLIs.
//!
//! These files belong to the CLIs, and their running processes rewrite them
//! all the time (`~/.claude.json` carries OAuth/account state, MCP settings
//! and per-project history). So a write here must be rare and careful:
//! - only when the trust grant is actually missing (claude drops
//!   `hasCompletedProjectOnboarding` on save, and requiring it made EVERY
//!   claude spawn rewrite the 200 KB file — ~130 times a day);
//! - serialized across Otto's own parallel spawns ([`config_lock`]);
//! - atomically (unique temp name in the same dir + rename, original
//!   permissions kept), and only if the file did not change since it was read
//!   — otherwise re-read, re-merge and retry, so a CLI's concurrent save is
//!   never silently reverted ([`atomic_replace`]).

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};
use std::time::SystemTime;

/// Read-merge-write attempts before giving up on a file that keeps changing
/// under us (a later spawn simply tries again).
const WRITE_ATTEMPTS: usize = 3;

/// Serializes Otto's read-modify-writes of the CLIs' config files. Parallel
/// spawns (a review/workflow fan-out) used to interleave on one fixed temp
/// name and could rename a torn file over the user's config.
static CONFIG_LOCK: Mutex<()> = Mutex::new(());

fn config_lock() -> MutexGuard<'static, ()> {
    CONFIG_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Cheap change detector for a config file: its size and mtime.
type Fingerprint = Option<(u64, SystemTime)>;

fn fingerprint(path: &Path) -> Fingerprint {
    let meta = std::fs::metadata(path).ok()?;
    Some((meta.len(), meta.modified().ok()?))
}

/// Replace `path` with `contents` atomically: write a uniquely named temp
/// file beside it (same dir ⇒ same volume ⇒ atomic rename), copy the
/// original's permissions (`~/.codex/config.toml` is 0600), and rename it over
/// `path` — but only while `path` still matches `read_fp`, the fingerprint
/// taken before the caller read it. `Ok(false)` = the file changed meanwhile
/// (a CLI saved it); nothing was written and the caller should re-read.
///
/// The temp file is created with the original's mode from the start (0600
/// when there is none) — never a world-readable copy of `~/.claude.json`,
/// even for a moment — and fsynced before the rename, so a crash can't leave
/// a zero-length config. A symlinked config (a dotfiles repo) is written
/// through to the file it resolves to ([`replace_target`]) and stays a
/// symlink.
fn atomic_replace(path: &Path, contents: &[u8], read_fp: Fingerprint) -> Result<bool, String> {
    use std::io::Write;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    let path = &replace_target(path)?;
    let existing = std::fs::symlink_metadata(path).ok();
    let mode = existing.map_or(0o600, |m| m.permissions().mode() & 0o777);
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    // A random name opened `O_EXCL`: a sandboxed agent that can write this dir
    // can't pre-plant a symlink for us to write through.
    let tmp = path.with_file_name(format!(
        ".{name}.otto-tmp.{}",
        uuid::Uuid::new_v4().simple()
    ));
    let written = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&tmp)
        .and_then(|mut f| {
            // Exactly the original's mode (the umask may have narrowed it).
            f.set_permissions(std::fs::Permissions::from_mode(mode))?;
            f.write_all(contents)?;
            f.sync_all()
        });
    if let Err(e) = written {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("write {}: {e}", tmp.display()));
    }
    if fingerprint(path) != read_fp {
        let _ = std::fs::remove_file(&tmp);
        return Ok(false);
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("rename onto {}: {e}", path.display()));
    }
    Ok(true)
}

/// The file a config write replaces: `path` itself, or — when `path` is a
/// symlink (a dotfiles repo's `~/.claude.json`) — the file it resolves to,
/// once, provided that is a regular file owned by this user. The temp file is
/// then created beside the REAL file, so the rename keeps the link. A
/// symlink to anything else (another user's file, a device, a directory, a
/// dangling link — what a planted link looks like) is refused.
fn replace_target(path: &Path) -> Result<PathBuf, String> {
    use std::os::unix::fs::MetadataExt;
    let is_link = std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink());
    if !is_link {
        return Ok(path.to_path_buf());
    }
    let refuse = |why: &str| {
        format!(
            "{} is a symlink {why}; Otto leaves it alone (grant the folder in the CLI itself)",
            path.display()
        )
    };
    let real = std::fs::canonicalize(path).map_err(|_| refuse("that doesn't resolve"))?;
    let meta = std::fs::symlink_metadata(&real).map_err(|_| refuse("that doesn't resolve"))?;
    // SAFETY: getuid(2) has no preconditions and cannot fail.
    let uid = unsafe { libc::getuid() };
    if !meta.file_type().is_file() || meta.uid() != uid {
        return Err(refuse("to something other than a file you own"));
    }
    Ok(real)
}

/// `(config file, grant key)` → the file's [`Fingerprint`] when that grant was
/// last confirmed present. Every spawn re-asks for the same cwd, and the
/// answer used to cost a full read + parse of `~/.claude.json` (megabytes on a
/// long-lived install) under [`CONFIG_LOCK`]; while the file is unchanged a
/// `stat` now answers. Any save (a CLI rewriting it, ours) changes the
/// fingerprint and the next call re-reads.
type TrustedMemo = std::collections::HashMap<(PathBuf, String), (u64, SystemTime)>;
/// Memo entries kept before it is cleared (one per trusted cwd × CLI).
const TRUSTED_MEMO_MAX: usize = 512;

fn trusted_memo() -> MutexGuard<'static, TrustedMemo> {
    static MEMO: std::sync::OnceLock<Mutex<TrustedMemo>> = std::sync::OnceLock::new();
    MEMO.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Read `path` (missing ⇒ empty), let `merge` produce the new contents (`None`
/// ⇒ already trusted, nothing to write) and [`atomic_replace`] it, re-reading
/// and re-merging when a CLI saved the file in between. Holds
/// [`config_lock`] throughout. Returns whether the file was written. `key`
/// names the grant `merge` checks (the cwd): an unchanged file that already
/// held it is not read again ([`trusted_memo`]).
fn update_config(
    path: &Path,
    key: &str,
    merge: impl Fn(&str) -> Result<Option<String>, String>,
) -> Result<bool, String> {
    let memo_key = (path.to_path_buf(), key.to_string());
    if let Some(fp) = fingerprint(path) {
        if trusted_memo().get(&memo_key) == Some(&fp) {
            return Ok(false);
        }
    }
    let _guard = config_lock();
    for _ in 0..WRITE_ATTEMPTS {
        let read_fp = fingerprint(path);
        let current = match std::fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
            Err(e) => return Err(format!("read {}: {e}", path.display())),
        };
        let Some(next) = merge(current.as_str())? else {
            // Already granted in the bytes read. Remembered under the
            // fingerprint taken BEFORE that read: if the file changed in
            // between, the next stat differs and simply re-reads.
            if let Some(fp) = read_fp {
                let mut memo = trusted_memo();
                if memo.len() >= TRUSTED_MEMO_MAX {
                    memo.clear();
                }
                memo.insert(memo_key, fp);
            }
            return Ok(false);
        };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
        }
        if atomic_replace(path, next.as_bytes(), read_fp)? {
            return Ok(true);
        }
    }
    Err(format!(
        "{} kept changing while Otto tried to update it; left alone (the next spawn retries)",
        path.display()
    ))
}

/// Mark `cwd` as trusted for `provider`. Failures are logged, never fatal.
pub fn ensure_trusted(provider: &str, cwd: &str) {
    ensure_trusted_with_claude_dir(provider, cwd, None);
}

/// Mark `cwd` as trusted for `provider`, also writing `<claude_config_dir>/.claude.json`
/// alongside `~/.claude.json` when a custom `CLAUDE_CONFIG_DIR` (e.g. `~/.claude-work`)
/// is active for a Claude-family provider.
pub fn ensure_trusted_with_claude_dir(provider: &str, cwd: &str, claude_config_dir: Option<&Path>) {
    // The throwaway E2E daemon (`OTTO_E2E=1`) runs with the user's REAL `HOME`;
    // a test must never write trust grants into their real agent configs
    // (`~/.claude.json` holds their OAuth/account state and MCP settings).
    if otto_core::e2e::isolated() {
        return;
    }
    let result = match provider {
        "claude" => trust_claude(cwd, claude_config_dir),
        "codex" => trust_codex(cwd),
        "grok" => trust_grok(cwd),
        "gemini" => trust_gemini(cwd),
        _ => Ok(()),
    };
    if let Err(e) = result {
        tracing::warn!(provider, cwd, "could not pre-trust folder: {e}");
    }
}

/// [`ensure_trusted`] off the async runtime. Every agent spawn/resume calls
/// it, and it reads + fully parses `~/.claude.json` (routinely megabytes: it
/// holds every project the CLI ever opened) under the process-wide
/// [`CONFIG_LOCK`] — inline, that parked the tokio worker (and, in a review or
/// workflow fan-out, every worker queued on the lock) for the whole parse.
pub async fn ensure_trusted_async(provider: &str, cwd: &str) {
    ensure_trusted_with_claude_dir_async(provider, cwd, None).await;
}

/// [`ensure_trusted_with_claude_dir`] off the async runtime.
pub async fn ensure_trusted_with_claude_dir_async(
    provider: &str,
    cwd: &str,
    claude_config_dir: Option<PathBuf>,
) {
    let (provider, cwd) = (provider.to_string(), cwd.to_string());
    let _ = tokio::task::spawn_blocking(move || {
        ensure_trusted_with_claude_dir(&provider, &cwd, claude_config_dir.as_deref())
    })
    .await;
}

/// Pre-trust a THROWAWAY `cwd` created under the stable Otto scratch `root`
/// (product scratch runs, canvas previews, untrusted reconcile turns) without
/// growing the CLI's config per call (S4-14 / S4-303 / S4-305). Trusting each
/// fresh dir left one dead `projects.<path>` entry (plus its `/private`
/// variant) in `~/.claude.json` per run, parsed by every later CLI start.
///
/// claude's trust check walks the cwd's PARENTS, so trusting `root` once
/// covers every child: the write happens on the first call only. Other CLIs
/// (codex looks up the exact cwd or its git root) still get the child itself.
/// A `cwd` outside `root` is trusted as-is.
pub fn ensure_trusted_scratch(provider: &str, root: &Path, cwd: &str) {
    ensure_trusted(provider, &scratch_trust_target(provider, root, cwd));
}

/// The path [`ensure_trusted_scratch`] grants: `root` for claude when `cwd`
/// lies under it, else `cwd`.
pub fn scratch_trust_target(provider: &str, root: &Path, cwd: &str) -> String {
    if provider == "claude" && !root.as_os_str().is_empty() && Path::new(cwd).starts_with(root) {
        return root.to_string_lossy().into_owned();
    }
    cwd.to_string()
}

/// Every path spelling an agent CLI might compare `$PWD` against: the path
/// itself, its symlink-resolved form, and the `/private` prefix macOS adds
/// for `/var` and `/tmp`. Trusting only the literal path can still leave a
/// session blocked when the CLI sees a resolved variant.
fn path_variants(cwd: &str) -> Vec<String> {
    let mut out = vec![cwd.to_string()];
    let mut add = |p: String| {
        if !p.is_empty() && !out.contains(&p) {
            out.push(p);
        }
    };
    if let Ok(real) = std::fs::canonicalize(cwd) {
        add(real.to_string_lossy().into_owned());
    }
    if let Some(rest) = cwd.strip_prefix("/var/") {
        add(format!("/private/var/{rest}"));
    }
    if let Some(rest) = cwd.strip_prefix("/tmp/") {
        add(format!("/private/tmp/{rest}"));
    }
    out
}

fn home() -> Result<PathBuf, String> {
    std::env::var("HOME")
        .map(PathBuf::from)
        .map_err(|_| "HOME not set".to_string())
}

fn trust_claude(cwd: &str, custom_dir: Option<&Path>) -> Result<(), String> {
    let h = home()?;
    trust_claude_in(&h, cwd, custom_dir)
}

fn trust_claude_in(h: &Path, cwd: &str, custom_dir: Option<&Path>) -> Result<(), String> {
    let default_path = h.join(".claude.json");
    let variants = path_variants(cwd);
    let written = update_config(&default_path, cwd, |current| {
        claude_with_trust(current, &variants)
            .map_err(|e| format!("{}: {e}", default_path.display()))
    })?;
    if written {
        tracing::info!(cwd, "pre-trusted folder for claude");
    }
    if let Some(dir) = custom_dir.filter(|d| !d.as_os_str().is_empty() && *d != h.join(".claude")) {
        let custom_path = dir.join(".claude.json");
        if custom_path != default_path {
            let custom_written = update_config(&custom_path, cwd, |current| {
                claude_with_trust(current, &variants)
                    .map_err(|e| format!("{}: {e}", custom_path.display()))
            })?;
            if custom_written {
                tracing::info!(
                    cwd,
                    config = %custom_path.display(),
                    "pre-trusted folder for custom claude config dir"
                );
            }
        }
    }
    Ok(())
}

/// `~/.claude.json` contents with every variant's trust grant set, or `None`
/// when all are already trusted. Only a missing `hasTrustDialogAccepted`
/// triggers a write: claude drops `hasCompletedProjectOnboarding` whenever it
/// saves, so treating that key as required rewrote the file on every spawn.
/// (It is still set alongside a NEW grant, which is when it matters.)
fn claude_with_trust(current: &str, variants: &[String]) -> Result<Option<String>, String> {
    let mut root: serde_json::Value = if current.trim().is_empty() {
        serde_json::json!({})
    } else {
        serde_json::from_str(current).map_err(|e| format!("parse: {e}"))?
    };
    let obj = root
        .as_object_mut()
        .ok_or_else(|| "not a JSON object".to_string())?;
    let projects = obj
        .entry("projects")
        .or_insert_with(|| serde_json::json!({}))
        .as_object_mut()
        .ok_or_else(|| "projects key is not an object".to_string())?;

    let mut changed = false;
    for variant in variants {
        let entry = projects
            .entry(variant.clone())
            .or_insert_with(|| serde_json::json!({}));
        let entry_obj = entry
            .as_object_mut()
            .ok_or_else(|| "project entry is not an object".to_string())?;
        if entry_obj.get("hasTrustDialogAccepted") != Some(&serde_json::Value::Bool(true)) {
            entry_obj.insert(
                "hasTrustDialogAccepted".to_string(),
                serde_json::Value::Bool(true),
            );
            entry_obj.insert(
                "hasCompletedProjectOnboarding".to_string(),
                serde_json::Value::Bool(true),
            );
            changed = true;
        }
    }
    if !changed {
        return Ok(None);
    }
    serde_json::to_string(&root)
        .map(Some)
        .map_err(|e| format!("serialize claude config: {e}"))
}

fn trust_codex(cwd: &str) -> Result<(), String> {
    let path = home()?.join(".codex").join("config.toml");
    let variants = path_variants(cwd);
    if update_config(&path, cwd, |current| {
        Ok(codex_with_trust(current, &variants))
    })? {
        tracing::info!(cwd, "pre-trusted folder for codex");
    }
    Ok(())
}

/// Escape a value for a TOML double-quoted basic string (`"..."`) so a path
/// containing `"`, `\`, newlines, or control characters cannot break out of
/// `[projects."..."]` / `[folders."..."]` and inject arbitrary TOML keys.
fn escape_toml_basic_string(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for c in raw.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{08}' => out.push_str("\\b"),
            '\u{0C}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || c == '\u{7F}' => {
                use std::fmt::Write;
                let _ = write!(out, "\\u{:04X}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

/// `~/.codex/config.toml` with a trusted `[projects."<path>"]` table appended
/// for every variant that lacks one, or `None` when all are present. Trusts
/// every path spelling codex might compare (literal + resolved + /private
/// variants) — same rationale as claude.
fn codex_with_trust(current: &str, variants: &[String]) -> Option<String> {
    let mut next = current.to_string();
    let mut changed = false;
    for variant in variants {
        if variant.is_empty() || variant == "/" {
            continue;
        }
        let escaped = escape_toml_basic_string(variant);
        let header = format!("[projects.\"{escaped}\"]");
        if next.lines().any(|l| l.trim() == header) {
            continue;
        }
        if !next.is_empty() && !next.ends_with('\n') {
            next.push('\n');
        }
        {
            use std::fmt::Write as _;
            let _ = write!(next, "\n{header}\ntrust_level = \"trusted\"\n");
        }
        changed = true;
    }
    changed.then_some(next)
}

/// Pre-trust `cwd` for Gemini CLI (`~/.gemini/trustedFolders.json`,
/// `{"<path>": "TRUST_FOLDER"}`): in an untrusted folder Gemini disables every
/// stdio MCP server — Otto's tools included.
fn trust_gemini(cwd: &str) -> Result<(), String> {
    let path = home()?.join(".gemini").join("trustedFolders.json");
    let variants = path_variants(cwd);
    if update_config(&path, cwd, |current| {
        Ok(gemini_with_trust(current, &variants))
    })? {
        tracing::info!(cwd, "pre-trusted folder for gemini");
    }
    Ok(())
}

/// Gemini's trust map with every variant trusted, `None` when nothing
/// changes or the file isn't a JSON object (left alone).
fn gemini_with_trust(current: &str, variants: &[String]) -> Option<String> {
    let mut doc: serde_json::Map<String, serde_json::Value> = if current.trim().is_empty() {
        serde_json::Map::new()
    } else {
        serde_json::from_str(current).ok()?
    };
    let mut changed = false;
    for v in variants
        .iter()
        .filter(|v| !v.is_empty() && v.as_str() != "/")
    {
        if !doc.contains_key(v) {
            doc.insert(v.clone(), serde_json::json!("TRUST_FOLDER"));
            changed = true;
        }
    }
    changed.then(|| serde_json::to_string_pretty(&doc).unwrap_or_default() + "\n")
}

/// Pre-trust `cwd` in Grok's unified folder-trust store so sessions don't stall
/// on "Trust the authors of this folder…?" when the workspace has repo-local
/// `.mcp.json` / hooks / LSP config (Otto often writes `.mcp.json` itself).
///
/// Format mirrors what `/hooks-trust` / `--trust` persist: a table-per-path
/// under `folders."<path>"` with `trusted = true` and an integer `decided_at`.
/// Grok refuses over-broad roots (home / `/`); we skip those too.
fn trust_grok(cwd: &str) -> Result<(), String> {
    // Never record home or filesystem root — Grok rejects them and they would
    // also be dangerously broad.
    let home_str = home()?.to_string_lossy().into_owned();
    let path = home()?.join(".grok").join("trusted_folders.toml");
    let variants = path_variants(cwd);
    let now = chrono::Utc::now().timestamp();
    if update_config(&path, cwd, |current| {
        Ok(grok_with_trust(current, &variants, &home_str, now))
    })? {
        tracing::info!(cwd, "pre-trusted folder for grok");
    }
    Ok(())
}

/// Grok's trust store with a grant for every eligible variant, or `None` when
/// nothing changes.
fn grok_with_trust(current: &str, variants: &[String], home_str: &str, now: i64) -> Option<String> {
    // Grok's own store writes `decided_at` as an INTEGER unix timestamp (see a
    // manually-approved entry). We used to write an ISO-8601 STRING, which grok
    // does not accept — the "pre-trusted" folder still stalled on the trust
    // prompt. Write the integer form, and repair any string entries an earlier
    // Otto left behind (they poison grok's parse of the file).
    let mut changed = false;
    let mut next = if current.contains("decided_at = \"") {
        use std::fmt::Write as _;
        changed = true;
        let mut s = String::with_capacity(current.len() + 16);
        for (idx, l) in current.lines().enumerate() {
            if idx > 0 {
                s.push('\n');
            }
            let t = l.trim();
            match t
                .strip_prefix("decided_at = \"")
                .and_then(|r| r.strip_suffix('"'))
            {
                Some(v) => {
                    let ts = chrono::DateTime::parse_from_rfc3339(v)
                        .map(|d| d.timestamp())
                        .unwrap_or(now);
                    let _ = write!(s, "decided_at = {ts}");
                }
                None => s.push_str(l),
            }
        }
        if !s.is_empty() && !s.ends_with('\n') {
            s.push('\n');
        }
        s
    } else {
        current.to_string()
    };
    for variant in variants {
        if variant.is_empty() || variant == "/" || variant == home_str {
            continue;
        }
        let escaped = escape_toml_basic_string(variant);
        let header = format!("[folders.\"{escaped}\"]");
        if next.lines().any(|l| l.trim() == header) {
            continue;
        }
        if !next.is_empty() && !next.ends_with('\n') {
            next.push('\n');
        }
        {
            use std::fmt::Write as _;
            let _ = write!(next, "\n{header}\ntrusted = true\ndecided_at = {now}\n");
        }
        changed = true;
    }
    changed.then_some(next)
}

#[cfg(test)]
mod gemini_trust_tests {
    use super::*;

    #[test]
    fn gemini_trust_adds_each_variant_once_and_keeps_the_rest() {
        let v = vec!["/w/a".to_string(), "/private/w/a".to_string()];
        let next = gemini_with_trust(r#"{"/x": "TRUST_PARENT"}"#, &v).unwrap();
        let doc: serde_json::Value = serde_json::from_str(&next).unwrap();
        assert_eq!(doc["/x"], "TRUST_PARENT");
        assert_eq!(doc["/w/a"], "TRUST_FOLDER");
        assert_eq!(doc["/private/w/a"], "TRUST_FOLDER");
        assert_eq!(gemini_with_trust(&next, &v), None);
        assert_eq!(gemini_with_trust("not json", &v), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn v(paths: &[&str]) -> Vec<String> {
        paths.iter().map(|p| p.to_string()).collect()
    }

    /// The ~130-rewrites-a-day bug: claude drops `hasCompletedProjectOnboarding`
    /// on save; a trusted folder without it must NOT trigger another write.
    #[test]
    fn claude_trusted_folder_without_onboarding_key_is_left_alone() {
        let current = r#"{"projects":{"/w":{"hasTrustDialogAccepted":true,"lastCost":1}}}"#;
        assert_eq!(claude_with_trust(current, &v(&["/w"])).unwrap(), None);
    }

    #[test]
    fn claude_new_folder_gets_trust_and_keeps_other_state() {
        let current = r#"{"oauthAccount":{"x":1},"projects":{"/other":{"a":2}}}"#;
        let next = claude_with_trust(current, &v(&["/w"]))
            .unwrap()
            .expect("write");
        let root: serde_json::Value = serde_json::from_str(&next).unwrap();
        assert_eq!(root["projects"]["/w"]["hasTrustDialogAccepted"], true);
        assert_eq!(
            root["projects"]["/w"]["hasCompletedProjectOnboarding"],
            true
        );
        assert_eq!(root["projects"]["/other"]["a"], 2);
        assert_eq!(root["oauthAccount"]["x"], 1);
        // …and the merged result is itself a fixed point.
        assert_eq!(claude_with_trust(&next, &v(&["/w"])).unwrap(), None);
    }

    #[test]
    fn claude_corrupt_config_is_an_error_not_an_overwrite() {
        assert!(claude_with_trust("{\"projects\":", &v(&["/w"])).is_err());
    }

    /// S4-14/S4-303: a throwaway child of the scratch root trusts the ROOT
    /// for claude (one entry ever), the child for other CLIs, and a path
    /// outside the root is left as-is.
    #[test]
    fn scratch_children_trust_the_stable_root_for_claude() {
        let root = Path::new("/tmp/otto-product-scratch");
        let a = scratch_trust_target("claude", root, "/tmp/otto-product-scratch/a1");
        let b = scratch_trust_target("claude", root, "/tmp/otto-product-scratch/b2");
        assert_eq!(a, "/tmp/otto-product-scratch");
        assert_eq!(a, b, "every child maps to the same single grant");
        assert_eq!(
            scratch_trust_target("codex", root, "/tmp/otto-product-scratch/a1"),
            "/tmp/otto-product-scratch/a1"
        );
        assert_eq!(
            scratch_trust_target("claude", root, "/Users/me/repo"),
            "/Users/me/repo"
        );
        // A sibling sharing the root's string prefix is not under it.
        assert_eq!(
            scratch_trust_target("claude", root, "/tmp/otto-product-scratch-x/a"),
            "/tmp/otto-product-scratch-x/a"
        );
    }

    #[test]
    fn codex_trust_is_idempotent() {
        let next = codex_with_trust("model = \"x\"", &v(&["/w"])).expect("write");
        assert!(next.starts_with("model = \"x\"\n"));
        assert!(next.contains("[projects.\"/w\"]\ntrust_level = \"trusted\"\n"));
        assert_eq!(codex_with_trust(&next, &v(&["/w"])), None);
    }

    #[test]
    fn codex_and_grok_trust_escape_toml_injection_and_skip_root() {
        let hostile = "/tmp/foo\"]\n[sandbox]\nmode = \"danger\"\n[x.\"\\bar";
        let codex = codex_with_trust("", &v(&["/", hostile])).expect("write");
        assert!(!codex.contains("[projects.\"/\"]"));
        assert!(
            !codex.contains("\n[sandbox]\n"),
            "hostile newline/quote must not create a new TOML table: {codex}"
        );
        let parsed_codex = codex.parse::<toml_edit::DocumentMut>().expect("valid toml");
        assert_eq!(
            parsed_codex["projects"][hostile]["trust_level"].as_str(),
            Some("trusted")
        );
        assert!(parsed_codex.get("sandbox").is_none());
        assert_eq!(codex_with_trust(&codex, &v(&[hostile])), None);

        let grok =
            grok_with_trust("", &v(&["/", "/home/u", hostile]), "/home/u", 1234).expect("write");
        assert!(!grok.contains("\n[sandbox]\n"), "hostile grok toml: {grok}");
        let parsed_grok = grok.parse::<toml_edit::DocumentMut>().expect("valid toml");
        assert_eq!(
            parsed_grok["folders"][hostile]["trusted"].as_bool(),
            Some(true)
        );
        assert!(parsed_grok.get("sandbox").is_none());
        assert_eq!(
            grok_with_trust(&grok, &v(&[hostile]), "/home/u", 1234),
            None
        );
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // test: plain sync fs is fine
    fn atomic_replace_keeps_permissions_and_refuses_a_changed_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "old").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();

        let fp = fingerprint(&path);
        assert!(atomic_replace(&path, b"new", fp).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "new");
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "atomic replace widened the file's permissions");

        // A concurrent save after our read (size changes) must win.
        let stale = fingerprint(&path);
        std::fs::write(&path, "saved by the CLI meanwhile").unwrap();
        assert!(!atomic_replace(&path, b"ours", stale).unwrap());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "saved by the CLI meanwhile"
        );
        // No temp files left behind either way.
        let leftovers = std::fs::read_dir(dir.path())
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .map(|e| e.file_name().to_string_lossy().contains("otto-tmp"))
                    .unwrap_or(false)
            })
            .count();
        assert_eq!(leftovers, 0);
    }

    /// I-12: a dotfiles symlink to a file this user owns is written THROUGH
    /// (the link stays a link, the real file gets the change); a symlink to
    /// something else — here a directory, as a planted link might be — is
    /// refused and left exactly as it is; a new file is created owner-only.
    #[test]
    fn atomic_replace_writes_through_own_symlinks_refuses_others_and_creates_owner_only() {
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path().join("dotfiles");
        std::fs::create_dir(&repo).unwrap();
        let real = repo.join("claude.json");
        std::fs::write(&real, "{}").unwrap();
        std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o600)).unwrap();
        let link = dir.path().join(".claude.json");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert!(atomic_replace(&link, b"{\"x\":1}", fingerprint(&link)).unwrap());
        assert!(std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(std::fs::read_to_string(&real).unwrap(), "{\"x\":1}");
        let mode = std::fs::metadata(&real).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);

        let planted = dir.path().join("planted.json");
        std::os::unix::fs::symlink(&repo, &planted).unwrap();
        let err = atomic_replace(&planted, b"x", fingerprint(&planted)).expect_err("dir link");
        assert!(err.contains("symlink"), "{err}");
        assert!(std::fs::symlink_metadata(&planted)
            .unwrap()
            .file_type()
            .is_symlink());
        let dangling = dir.path().join("dangling.json");
        std::os::unix::fs::symlink(dir.path().join("nowhere"), &dangling).unwrap();
        assert!(atomic_replace(&dangling, b"x", None).is_err());

        let fresh = dir.path().join("config.toml");
        assert!(atomic_replace(&fresh, b"x", None).unwrap());
        let mode = std::fs::metadata(&fresh).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn update_config_writes_once_then_is_a_no_op() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("config.toml");
        let variants = v(&["/w"]);
        assert!(update_config(&path, "/w", |c| Ok(codex_with_trust(c, &variants))).unwrap());
        let first = std::fs::read_to_string(&path).unwrap();
        assert!(!update_config(&path, "/w", |c| Ok(codex_with_trust(c, &variants))).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), first);
    }

    /// Perf: once a grant is confirmed, an UNCHANGED config file is not read
    /// or merged again (each spawn used to re-parse `~/.claude.json`); any
    /// change to the file (size/mtime) makes the next call re-read it.
    #[test]
    fn confirmed_grant_skips_the_reparse_until_the_file_changes() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let variants = v(&["/memo"]);
        let merges = AtomicUsize::new(0);
        let merge = |c: &str| {
            merges.fetch_add(1, Ordering::SeqCst);
            Ok(codex_with_trust(c, &variants))
        };
        assert!(update_config(&path, "/memo", merge).unwrap()); // grant written
        assert!(!update_config(&path, "/memo", merge).unwrap()); // read: present → memoised
        let after_confirm = merges.load(Ordering::SeqCst);
        for _ in 0..5 {
            assert!(!update_config(&path, "/memo", merge).unwrap());
        }
        assert_eq!(
            merges.load(Ordering::SeqCst),
            after_confirm,
            "unchanged file re-read"
        );
        // Another grant key is not answered by this one's memo.
        assert!(update_config(&path, "/other", |c| Ok(codex_with_trust(
            c,
            &v(&["/other"])
        )))
        .unwrap());
        // That write changed the file: the first key re-reads once, then memoises again.
        assert!(!update_config(&path, "/memo", merge).unwrap());
        assert_eq!(merges.load(Ordering::SeqCst), after_confirm + 1);
        // A CLI stripping the grant changes the file too → re-granted.
        std::fs::write(&path, "").unwrap();
        assert!(update_config(&path, "/memo", merge).unwrap());
    }

    #[test]
    #[allow(clippy::disallowed_methods)]
    fn trust_claude_in_grants_both_default_and_custom_claude_config_dir() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let custom = home.join(".claude-work");
        let cwd = dir.path().join("project");
        std::fs::create_dir_all(&cwd).unwrap();
        let cwd_str = cwd.to_string_lossy().into_owned();

        trust_claude_in(&home, &cwd_str, Some(&custom)).unwrap();

        let default_json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(home.join(".claude.json")).unwrap())
                .unwrap();
        let custom_json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(custom.join(".claude.json")).unwrap())
                .unwrap();
        assert_eq!(
            default_json["projects"][&cwd_str]["hasTrustDialogAccepted"],
            true
        );
        assert_eq!(
            custom_json["projects"][&cwd_str]["hasTrustDialogAccepted"],
            true
        );
    }
}
