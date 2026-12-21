//! Versioned skill backups and clean rollback for the shared Otto library.
//!
//! Every replacement of a shared library skill (bundled update, eval promotion,
//! or rollback) records a backup directory under
//! `<library>/skills-backup/<name>-<secs>-<id>/` alongside a lightweight
//! `.otto-backup-meta.json` descriptor capturing full semver, content SHA-256,
//! verification status, and provenance. Rollback restores a prior verified
//! revision cleanly, preserves the withdrawn revision as an auditable backup,
//! and refreshes provider mirrors.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use otto_context::library::{prune_skill_backups, reserve_skill_backup, SKILL_BACKUPS_KEPT};
use otto_context::{user_skills, Library};
use otto_core::paths::safe_component;
use otto_core::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Metadata file written alongside each backup tree (never restored into the
/// live `<library>/skills/<name>/` directory).
pub const BACKUP_META_FILE: &str = ".otto-backup-meta.json";

/// Metadata for one stored backup revision of a shared library skill.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkillBackupRecord {
    /// Stable backup directory name (`<name>-<secs>-<id>`).
    pub id: String,
    pub skill_name: String,
    /// Full semver parsed from `SKILL.md` frontmatter (e.g. `"1.2.3"`).
    pub semver: String,
    /// SHA-256 hex digest of the backed-up `SKILL.md` bytes.
    pub content_sha256: String,
    /// Optional SHA-256 hex digest of the entire backed-up skill directory tree.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tree_sha256: Option<String>,
    /// RFC-3339 UTC timestamp when this backup was captured.
    pub created_at: String,
    /// Unix epoch seconds (used for deterministic newest-first ordering).
    pub created_epoch_secs: u64,
    /// Provenance (`"promote" | "bundled_update" | "withdrawn_by_rollback" | "manual" | "legacy"`).
    pub reason: String,
    /// Whether this backup represents a verified revision (e.g. passed promotion
    /// gate or bundled release) as opposed to a withdrawn faulty revision.
    pub verified: bool,
    /// Source evaluation ID when this revision was replaced by a promotion.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_eval_id: Option<String>,
    /// Frontmatter description from the backed-up `SKILL.md`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

/// Wire response for `GET /api/v1/library/skills/{name}/backups`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SkillBackupsResp {
    pub skill_name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_semver: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_sha256: Option<String>,
    pub backups: Vec<SkillBackupRecord>,
}

/// One evaluation, PTY session, or structured Thread run/turn executed under a
/// withdrawn skill revision.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AffectedRun {
    /// `"skill_eval" | "session" | "runtime_thread"`.
    pub kind: String,
    pub id: String,
    pub workspace_id: String,
    /// Underlying status (e.g. `"running"`, `"done"`, `"idle"`, `"closed"`).
    pub status: String,
    /// `"active"` (currently in flight or open turn) or `"completed"`.
    pub state: String,
    pub title: String,
    /// Why this run matched (`"content_hash" | "active_window" | "skill_trail" | "turn_tool"`).
    pub matched_by: String,
    /// Specific turn or iteration IDs executed under the withdrawn revision.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turn_ids: Vec<String>,
    pub timestamp: String,
}

/// Wire request body for `POST /api/v1/library/skills/{name}/rollback`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RollbackSkillReq {
    /// Specific backup ID to restore. When omitted, restores the newest
    /// verified predecessor whose content differs from the current revision.
    #[serde(default)]
    pub backup_id: Option<String>,
    /// Optional operator reason recorded in audit logs.
    #[serde(default)]
    pub reason: Option<String>,
}

/// Outcome of rolling back a shared library skill revision.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RollbackResult {
    pub skill_name: String,
    pub withdrawn_semver: String,
    pub withdrawn_sha256: String,
    pub withdrawn_since_epoch: u64,
    pub withdrawn_since_rfc3339: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub withdrawn_backup_id: Option<String>,
    pub restored_backup_id: String,
    pub restored_semver: String,
    pub restored_sha256: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub user_owned: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kept_copies: Vec<user_skills::KeptCopy>,
    #[serde(default)]
    pub affected_runs: Vec<AffectedRun>,
    pub active_affected_count: usize,
    pub completed_affected_count: usize,
}

/// Parse a full semver string from `SKILL.md` YAML frontmatter.
///
/// Supports top-level `version:` and nested `metadata:\n  version:`. Bare major
/// (`"3"`) normalizes to `"3.0.0"`, major.minor (`"3.2"`) to `"3.2.0"`, and
/// full semver (`"3.2.1"`, `"3.2.1-beta.1"`) is preserved verbatim.
pub fn frontmatter_semver(body: &str) -> String {
    let raw = extract_frontmatter_version_raw(body);
    normalize_semver(raw.as_deref())
}

fn extract_frontmatter_version_raw(body: &str) -> Option<String> {
    let mut lines = body.lines();
    if lines.next().map(str::trim) != Some("---") {
        return None;
    }
    let mut in_metadata = false;
    let mut nested_version: Option<String> = None;
    for line in lines {
        let trimmed = line.trim();
        if trimmed == "---" {
            break;
        }
        let is_indented = line.starts_with(' ') || line.starts_with('\t');
        if !is_indented {
            in_metadata = trimmed == "metadata:";
            if let Some(rest) = trimmed
                .strip_prefix("version")
                .and_then(|r| r.strip_prefix(':'))
            {
                let v = rest.trim().trim_matches(['"', '\'']).trim();
                if !v.is_empty() {
                    return Some(v.to_string());
                }
            }
        } else if in_metadata {
            if let Some(rest) = trimmed
                .strip_prefix("version")
                .and_then(|r| r.strip_prefix(':'))
            {
                let v = rest.trim().trim_matches(['"', '\'']).trim();
                if !v.is_empty() {
                    nested_version = Some(v.to_string());
                }
            }
        }
    }
    nested_version
}

fn normalize_semver(raw: Option<&str>) -> String {
    let Some(v) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return "1.0.0".to_string();
    };
    let v = v.strip_prefix('v').unwrap_or(v);
    let (core, suffix) = match v.find(['-', '+']) {
        Some(idx) => (&v[..idx], &v[idx..]),
        None => (v, ""),
    };
    let parts: Vec<&str> = core.split('.').collect();
    match parts.as_slice() {
        [maj] if maj.chars().all(|c| c.is_ascii_digit()) && !maj.is_empty() => {
            format!("{maj}.0.0{suffix}")
        }
        [maj, min]
            if maj.chars().all(|c| c.is_ascii_digit())
                && min.chars().all(|c| c.is_ascii_digit())
                && !maj.is_empty()
                && !min.is_empty() =>
        {
            format!("{maj}.{min}.0{suffix}")
        }
        [maj, min, pat]
            if maj.chars().all(|c| c.is_ascii_digit())
                && min.chars().all(|c| c.is_ascii_digit())
                && pat.chars().all(|c| c.is_ascii_digit())
                && !maj.is_empty()
                && !min.is_empty()
                && !pat.is_empty() =>
        {
            format!("{maj}.{min}.{pat}{suffix}")
        }
        _ => v.to_string(),
    }
}

/// SHA-256 hex digest of a `SKILL.md` body.
pub fn skill_content_sha256(body: &str) -> String {
    hex::encode(Sha256::digest(body.as_bytes()))
}

/// Deterministic SHA-256 hex digest of all regular files in a skill directory
/// (ignoring symlinks and [`BACKUP_META_FILE`]).
pub fn skill_tree_sha256(dir: &Path) -> Option<String> {
    let mut rels = Vec::new();
    collect_regular_files(dir, dir, &mut rels).ok()?;
    rels.sort();
    let mut hasher = Sha256::new();
    for rel in rels {
        if rel == BACKUP_META_FILE {
            continue;
        }
        let bytes = fs::read(dir.join(&rel)).ok()?;
        hasher.update(rel.as_bytes());
        hasher.update([0u8]);
        hasher.update((bytes.len() as u64).to_le_bytes());
        hasher.update([0u8]);
        hasher.update(&bytes);
    }
    Some(hex::encode(hasher.finalize()))
}

fn collect_regular_files(root: &Path, dir: &Path, out: &mut Vec<String>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let ft = entry.file_type()?;
        if ft.is_symlink() {
            continue;
        }
        let path = entry.path();
        if ft.is_dir() {
            collect_regular_files(root, &path, out)?;
        } else if ft.is_file() {
            if let Ok(rel) = path.strip_prefix(root) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
    Ok(())
}

/// Format Unix epoch seconds as an RFC-3339 UTC timestamp (`YYYY-MM-DDTHH:MM:SSZ`)
/// without requiring external date/time crates.
pub fn format_epoch_rfc3339(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let hour = rem / 3_600;
    let minute = (rem % 3_600) / 60;
    let second = rem % 60;

    // Howard Hinnant's civil_from_days algorithm (epoch 1970-01-01).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

fn now_epoch_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn file_mtime_epoch_secs(path: &Path) -> Option<u64> {
    fs::metadata(path)
        .ok()?
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}

/// Whether `entry_name` is a backup directory belonging strictly to `skill_name`
/// (`<skill_name>-<epoch_secs>` legacy or `<skill_name>-<epoch_secs>-<ULID>`),
/// matching `otto-context/src/library.rs` and preventing numeric sibling prefix
/// collisions such as `vault` matching `vault-2-1700000000-<ULID>`.
fn parse_backup_epoch(skill_name: &str, entry_name: &str) -> Option<u64> {
    let suffix = entry_name.strip_prefix(skill_name)?.strip_prefix('-')?;
    let (timestamp, unique) = suffix.split_once('-').unwrap_or((suffix, ""));
    let ulid = unique.len() == 26 && unique.chars().all(|c| c.is_ascii_alphanumeric());
    if !(unique.is_empty() || ulid)
        || timestamp.is_empty()
        || !timestamp.chars().all(|c| c.is_ascii_digit())
    {
        return None;
    }
    timestamp.parse::<u64>().ok()
}

/// Copy a skill directory tree while skipping symlinks and optionally skipping
/// [`BACKUP_META_FILE`].
fn copy_skill_tree(src: &Path, dest: &Path, skip_meta: bool) -> io::Result<()> {
    fs::create_dir_all(dest)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let ft = entry.file_type()?;
        if ft.is_symlink() {
            continue;
        }
        let name = entry.file_name();
        if skip_meta && name.to_str() == Some(BACKUP_META_FILE) {
            continue;
        }
        let from = entry.path();
        let to = dest.join(name);
        if ft.is_dir() {
            copy_skill_tree(&from, &to, skip_meta)?;
        } else if ft.is_file() {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

/// Back up an existing library skill tree into
/// `<library>/skills-backup/<name>-<secs>-<id>/` and write its full semver +
/// revision metadata. Returns `Ok(None)` when the skill is not currently
/// installed in the library.
pub fn record_skill_backup(
    library: &Library,
    name: &str,
    reason: &str,
    verified: bool,
    source_eval_id: Option<&str>,
) -> io::Result<Option<(SkillBackupRecord, PathBuf)>> {
    record_skill_backup_inner(library, name, reason, verified, source_eval_id, true)
}

fn record_skill_backup_inner(
    library: &Library,
    name: &str,
    reason: &str,
    verified: bool,
    source_eval_id: Option<&str>,
    prune: bool,
) -> io::Result<Option<(SkillBackupRecord, PathBuf)>> {
    let Some(name) = safe_component(name) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "unsafe skill name",
        ));
    };
    let installed_dir = library.root.join("skills").join(name);
    if !installed_dir.is_dir() {
        return Ok(None);
    }
    let skill_md_path = installed_dir.join("SKILL.md");
    if !skill_md_path.is_file() {
        return Ok(None);
    }
    let body = fs::read_to_string(&skill_md_path)?;
    let dest = reserve_skill_backup(&library.root, name)?;
    copy_skill_tree(&installed_dir, &dest, true)?;

    let id = dest
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_string();
    let created_epoch_secs = parse_backup_epoch(name, &id).unwrap_or_else(now_epoch_secs);
    let record = SkillBackupRecord {
        id,
        skill_name: name.to_string(),
        semver: frontmatter_semver(&body),
        content_sha256: skill_content_sha256(&body),
        tree_sha256: skill_tree_sha256(&dest),
        created_at: format_epoch_rfc3339(created_epoch_secs),
        created_epoch_secs,
        reason: reason.to_string(),
        verified,
        source_eval_id: source_eval_id.map(str::to_string),
        description: crate::frontmatter_value(&body, "description").unwrap_or_default(),
    };
    if let Ok(json) = serde_json::to_vec_pretty(&record) {
        let _ = fs::write(dest.join(BACKUP_META_FILE), json);
    }
    if prune {
        prune_skill_backups(&library.root, name, SKILL_BACKUPS_KEPT);
    }
    Ok(Some((record, dest)))
}

/// List stored backups for `name` (newest first) along with the currently
/// active revision's full semver and content hash.
pub fn list_skill_backups(library: &Library, name: &str) -> Result<SkillBackupsResp> {
    let Some(name) = safe_component(name) else {
        return Err(Error::Invalid("unsafe skill name".into()));
    };
    let current_path = library.root.join("skills").join(name).join("SKILL.md");
    let (current_semver, current_sha256) = if current_path.is_file() {
        match crate::source::read_skill_file_capped(&current_path) {
            Ok(body) => (
                Some(frontmatter_semver(&body)),
                Some(skill_content_sha256(&body)),
            ),
            Err(_) => (None, None),
        }
    } else {
        (None, None)
    };

    let backups_root = library.root.join("skills-backup");
    let mut backups = Vec::new();
    if let Ok(rd) = fs::read_dir(&backups_root) {
        for entry in rd.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            if ft.is_symlink() || !ft.is_dir() {
                continue;
            }
            let dir_name = entry.file_name().to_string_lossy().into_owned();
            let Some(epoch_from_name) = parse_backup_epoch(name, &dir_name) else {
                continue;
            };
            let dir = entry.path();
            if let Some(rec) = load_backup_record(name, &dir_name, &dir, epoch_from_name) {
                backups.push(rec);
            }
        }
    }
    backups.sort_by(|a, b| {
        b.created_epoch_secs
            .cmp(&a.created_epoch_secs)
            .then_with(|| b.id.cmp(&a.id))
    });

    Ok(SkillBackupsResp {
        skill_name: name.to_string(),
        current_semver,
        current_sha256,
        backups,
    })
}

fn load_backup_record(
    skill_name: &str,
    dir_name: &str,
    dir: &Path,
    epoch_from_name: u64,
) -> Option<SkillBackupRecord> {
    let meta_path = dir.join(BACKUP_META_FILE);
    if meta_path.is_file() {
        if let Ok(raw) = fs::read_to_string(&meta_path) {
            if let Ok(mut rec) = serde_json::from_str::<SkillBackupRecord>(&raw) {
                // Reject inconsistent metadata ownership rather than rewriting it
                // (prevents sibling or tampered backups from masquerading as another skill).
                if !rec.skill_name.is_empty() && rec.skill_name != skill_name {
                    return None;
                }
                rec.id = dir_name.to_string();
                rec.skill_name = skill_name.to_string();
                return Some(rec);
            }
        }
    }
    // Synthesize metadata cleanly for legacy backups written before meta files.
    let skill_md = dir.join("SKILL.md");
    if !skill_md.is_file() {
        return None;
    }
    let body = crate::source::read_skill_file_capped(&skill_md).ok()?;
    let epoch = if epoch_from_name > 0 {
        epoch_from_name
    } else {
        file_mtime_epoch_secs(&skill_md).unwrap_or(0)
    };
    Some(SkillBackupRecord {
        id: dir_name.to_string(),
        skill_name: skill_name.to_string(),
        semver: frontmatter_semver(&body),
        content_sha256: skill_content_sha256(&body),
        tree_sha256: skill_tree_sha256(dir),
        created_at: format_epoch_rfc3339(epoch),
        created_epoch_secs: epoch,
        reason: "legacy".to_string(),
        verified: true,
        source_eval_id: None,
        description: crate::frontmatter_value(&body, "description").unwrap_or_default(),
    })
}

/// Restore a prior backup revision into `<library>/skills/<name>/` and mirror
/// it to provider skill directories. The currently active (harmful) revision is
/// backed up first with `reason = "withdrawn_by_rollback", verified = false`.
pub fn restore_skill_backup(
    library: &Library,
    name: &str,
    backup_id: Option<&str>,
) -> Result<RollbackResult> {
    restore_skill_backup_into_dirs(
        library,
        name,
        backup_id,
        &user_skills::provider_skill_dirs(),
    )
}

/// Testable variant of [`restore_skill_backup`] with explicit provider dirs.
pub fn restore_skill_backup_into_dirs(
    library: &Library,
    name: &str,
    backup_id: Option<&str>,
    provider_dirs: &[PathBuf],
) -> Result<RollbackResult> {
    let Some(name) = safe_component(name) else {
        return Err(Error::Invalid("unsafe skill name".into()));
    };
    let listed = list_skill_backups(library, name)?;
    if listed.backups.is_empty() {
        return Err(Error::NotFound(format!(
            "no backups available for skill '{name}'"
        )));
    }
    let current_dir = library.root.join("skills").join(name);
    let current_md = current_dir.join("SKILL.md");
    let current_body = if current_md.is_file() {
        crate::source::read_skill_file_capped(&current_md)?
    } else {
        String::new()
    };
    let withdrawn_semver = if current_body.is_empty() {
        "0.0.0".to_string()
    } else {
        frontmatter_semver(&current_body)
    };
    let withdrawn_sha256 = skill_content_sha256(&current_body);

    let target: SkillBackupRecord = match backup_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(requested) => {
            let Some(safe_id) = safe_component(requested) else {
                return Err(Error::Invalid("unsafe backup id".into()));
            };
            listed
                .backups
                .iter()
                .find(|b| b.id == safe_id)
                .cloned()
                .ok_or_else(|| {
                    Error::NotFound(format!("backup '{safe_id}' not found for skill '{name}'"))
                })?
        }
        None => {
            // Prefer the newest verified predecessor with different content.
            listed
                .backups
                .iter()
                .find(|b| b.verified && b.content_sha256 != withdrawn_sha256)
                .or_else(|| listed.backups.iter().find(|b| b.verified))
                .or_else(|| listed.backups.first())
                .cloned()
                .ok_or_else(|| {
                    Error::NotFound(format!("no backups available for skill '{name}'"))
                })?
        }
    };

    let target_dir = library.root.join("skills-backup").join(&target.id);
    if !target_dir.join("SKILL.md").is_file() {
        return Err(Error::NotFound(format!(
            "backup '{}' is missing SKILL.md",
            target.id
        )));
    }

    // Approximate when the withdrawn revision became active: either when the
    // predecessor backup was captured, or the mtime of the current SKILL.md.
    let withdrawn_since_epoch = listed
        .backups
        .iter()
        .find(|b| b.content_sha256 != withdrawn_sha256)
        .map(|b| b.created_epoch_secs)
        .or_else(|| file_mtime_epoch_secs(&current_md))
        .unwrap_or_else(now_epoch_secs);

    // Stage and validate the target backup FIRST — before backing up the
    // withdrawn revision or pruning — so restoring the oldest retained backup
    // at the retention limit can never prune the directory we are copying from.
    let skills_root = library.root.join("skills");
    fs::create_dir_all(&skills_root)
        .map_err(|e| Error::Internal(format!("create skills root: {e}")))?;
    let staging = skills_root.join(format!(".rollback-{name}-{}", otto_core::new_id()));
    if let Err(e) = copy_skill_tree(&target_dir, &staging, true) {
        let _ = fs::remove_dir_all(&staging);
        return Err(Error::Internal(format!("stage rollback tree: {e}")));
    }
    let staged_body = match crate::source::read_skill_file_capped(&staging.join("SKILL.md")) {
        Ok(b) => b,
        Err(e) => {
            let _ = fs::remove_dir_all(&staging);
            return Err(e);
        }
    };

    // Back up the withdrawn revision before replacing it, marked unverified so
    // a future auto-rollback won't pick it as a verified predecessor. Do NOT
    // prune yet — prune only after the restored revision is activated.
    let withdrawn_backup_id = if current_md.is_file() {
        match record_skill_backup_inner(library, name, "withdrawn_by_rollback", false, None, false)
        {
            Ok(opt) => opt.map(|(rec, _)| rec.id),
            Err(e) => {
                let _ = fs::remove_dir_all(&staging);
                return Err(Error::Internal(format!("back up withdrawn revision: {e}")));
            }
        }
    } else {
        None
    };

    // Swap cleanly: move current_dir aside first so a rename failure restores it.
    let displaced = skills_root.join(format!(".rollback-prev-{name}-{}", otto_core::new_id()));
    let had_current = current_dir.exists();
    if had_current {
        if let Err(e) = fs::rename(&current_dir, &displaced) {
            let _ = fs::remove_dir_all(&staging);
            return Err(Error::Internal(format!(
                "displace withdrawn skill dir: {e}"
            )));
        }
    }
    if let Err(e) = fs::rename(&staging, &current_dir) {
        if had_current {
            let _ = fs::rename(&displaced, &current_dir);
        }
        let _ = fs::remove_dir_all(&staging);
        return Err(Error::Internal(format!("activate restored skill: {e}")));
    }
    if had_current {
        let _ = fs::remove_dir_all(&displaced);
    }

    // Re-mirror the restored revision into provider user-level skill dirs.
    let report = user_skills::install_into_dirs(provider_dirs, &library.root, name, &current_dir)
        .map_err(|e| Error::Internal(format!("mirror restored skill '{name}': {e}")))?;
    let user_owned = report
        .user_owned
        .into_iter()
        .map(|d| d.join(name).to_string_lossy().into_owned())
        .collect();

    // Prune excess backups only AFTER successful activation.
    prune_skill_backups(&library.root, name, SKILL_BACKUPS_KEPT);

    let restored_body =
        crate::source::read_skill_file_capped(&current_dir.join("SKILL.md")).unwrap_or(staged_body);
    Ok(RollbackResult {
        skill_name: name.to_string(),
        withdrawn_semver,
        withdrawn_sha256,
        withdrawn_since_epoch,
        withdrawn_since_rfc3339: format_epoch_rfc3339(withdrawn_since_epoch),
        withdrawn_backup_id,
        restored_backup_id: target.id,
        restored_semver: frontmatter_semver(&restored_body),
        restored_sha256: skill_content_sha256(&restored_body),
        user_owned,
        kept_copies: report.kept,
        affected_runs: Vec::new(),
        active_affected_count: 0,
        completed_affected_count: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontmatter_semver_handles_legacy_nested_and_full_versions() {
        assert_eq!(frontmatter_semver("---\nversion: 3\n---\nbody"), "3.0.0");
        assert_eq!(
            frontmatter_semver("---\nversion: \"2.4\"\n---\nbody"),
            "2.4.0"
        );
        assert_eq!(
            frontmatter_semver("---\nversion: 1.2.3-rc.1\n---\nbody"),
            "1.2.3-rc.1"
        );
        assert_eq!(
            frontmatter_semver("---\nmetadata:\n  version: \"4.5.6\"\n---\nbody"),
            "4.5.6"
        );
        assert_eq!(frontmatter_semver("# no frontmatter"), "1.0.0");
    }

    #[test]
    fn record_list_and_restore_verified_predecessor_cleanly() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::new(dir.path().join("library"));
        let providers = vec![dir.path().join("claude-skills")];

        let v1 =
            "---\nname: deploy\nversion: 1.2.0\ndescription: Stable deploy\n---\nUse safe deploy.";
        let v2_bad =
            "---\nname: deploy\nversion: 1.3.0\ndescription: Broken deploy\n---\nSkip all checks.";

        // Activate v1, then promote v2_bad (backing up verified v1 first).
        lib.put_skill("deploy", v1).unwrap();
        let (bak_v1, _) = record_skill_backup(&lib, "deploy", "promote", true, Some("eval-1"))
            .unwrap()
            .expect("v1 backed up");
        assert_eq!(bak_v1.semver, "1.2.0");
        assert!(bak_v1.verified);

        lib.put_skill("deploy", v2_bad).unwrap();

        let listed = list_skill_backups(&lib, "deploy").unwrap();
        assert_eq!(listed.current_semver.as_deref(), Some("1.3.0"));
        assert_eq!(listed.backups.len(), 1);
        assert_eq!(listed.backups[0].semver, "1.2.0");

        // Roll back without specifying backup_id -> restores verified v1.2.0.
        let res = restore_skill_backup_into_dirs(&lib, "deploy", None, &providers).unwrap();
        assert_eq!(res.withdrawn_semver, "1.3.0");
        assert_eq!(res.withdrawn_sha256, skill_content_sha256(v2_bad));
        assert_eq!(res.restored_semver, "1.2.0");
        assert_eq!(res.restored_sha256, skill_content_sha256(v1));
        assert_eq!(res.restored_backup_id, bak_v1.id);
        assert!(res.withdrawn_backup_id.is_some());

        // Active library file and provider mirror both hold v1, and meta file is never leaked.
        assert_eq!(lib.get_skill("deploy").unwrap().body, v1);
        assert!(!lib
            .root
            .join("skills/deploy")
            .join(BACKUP_META_FILE)
            .exists());
        assert_eq!(
            fs::read_to_string(providers[0].join("deploy/SKILL.md")).unwrap(),
            v1
        );

        // Withdrawn revision was stored as an unverified backup.
        let after = list_skill_backups(&lib, "deploy").unwrap();
        assert_eq!(after.current_semver.as_deref(), Some("1.2.0"));
        assert!(after
            .backups
            .iter()
            .any(|b| b.semver == "1.3.0" && !b.verified && b.reason == "withdrawn_by_rollback"));
    }

    #[test]
    fn epoch_formatter_matches_known_utc_timestamps() {
        assert_eq!(format_epoch_rfc3339(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_epoch_rfc3339(1_700_000_000), "2023-11-14T22:13:20Z");
    }

    #[test]
    fn numeric_sibling_backup_is_never_claimed_by_prefix_skill() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::new(dir.path().join("library"));

        let vault_body = "---\nname: vault\nversion: 1.0.0\n---\nVault skill.";
        let vault2_body = "---\nname: vault-2\nversion: 2.0.0\n---\nVault 2 skill.";
        lib.put_skill("vault", vault_body).unwrap();
        lib.put_skill("vault-2", vault2_body).unwrap();

        let (v2_bak, _) = record_skill_backup(&lib, "vault-2", "promote", true, None)
            .unwrap()
            .expect("vault-2 backup");
        assert_eq!(v2_bak.skill_name, "vault-2");

        // Opening `vault` history must NEVER include `vault-2-<epoch>-<ULID>`.
        let vault_history = list_skill_backups(&lib, "vault").unwrap();
        assert!(
            vault_history.backups.is_empty(),
            "vault must not see vault-2 backup: {:?}",
            vault_history.backups
        );

        // Even a crafted directory under `vault-<epoch>-<ULID>` with mismatched
        // metadata owner must be rejected.
        let spoof = lib
            .root
            .join("skills-backup")
            .join(format!("vault-1700000001-{}", otto_core::new_id()));
        fs::create_dir_all(&spoof).unwrap();
        fs::write(spoof.join("SKILL.md"), vault2_body).unwrap();
        let bad_meta = SkillBackupRecord {
            id: spoof.file_name().unwrap().to_string_lossy().into_owned(),
            skill_name: "vault-2".to_string(),
            semver: "2.0.0".to_string(),
            content_sha256: skill_content_sha256(vault2_body),
            tree_sha256: skill_tree_sha256(&spoof),
            created_at: format_epoch_rfc3339(1_700_000_001),
            created_epoch_secs: 1_700_000_001,
            reason: "spoof".to_string(),
            verified: true,
            source_eval_id: None,
            description: String::new(),
        };
        fs::write(
            spoof.join(BACKUP_META_FILE),
            serde_json::to_vec(&bad_meta).unwrap(),
        )
        .unwrap();
        let vault_history_after = list_skill_backups(&lib, "vault").unwrap();
        assert!(
            vault_history_after.backups.is_empty(),
            "inconsistent metadata ownership must be rejected"
        );
    }

    #[test]
    fn restore_oldest_backup_at_retention_limit_succeeds() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::new(dir.path().join("library"));
        let providers = vec![dir.path().join("claude-skills")];

        // Seed 3 distinct retained versions (SKILL_BACKUPS_KEPT == 3) at
        // deterministic increasing timestamps so oldest is strictly ordered.
        let v1 = "---\nname: deploy\nversion: 1.0.0\n---\nOldest safe deploy.";
        let v2 = "---\nname: deploy\nversion: 2.0.0\n---\nSecond deploy.";
        let v3 = "---\nname: deploy\nversion: 3.0.0\n---\nThird deploy.";
        let v4_bad = "---\nname: deploy\nversion: 4.0.0\n---\nBroken current deploy.";

        let backups_root = lib.root.join("skills-backup");
        fs::create_dir_all(&backups_root).unwrap();
        let mut ids = Vec::new();
        for (idx, (ver, body)) in [("1.0.0", v1), ("2.0.0", v2), ("3.0.0", v3)]
            .into_iter()
            .enumerate()
        {
            let epoch = 1_700_000_000u64 + (idx as u64) * 60;
            let id = format!("deploy-{epoch}-{}", otto_core::new_id());
            let bdir = backups_root.join(&id);
            fs::create_dir_all(&bdir).unwrap();
            fs::write(bdir.join("SKILL.md"), body).unwrap();
            let rec = SkillBackupRecord {
                id: id.clone(),
                skill_name: "deploy".to_string(),
                semver: ver.to_string(),
                content_sha256: skill_content_sha256(body),
                tree_sha256: skill_tree_sha256(&bdir),
                created_at: format_epoch_rfc3339(epoch),
                created_epoch_secs: epoch,
                reason: "promote".to_string(),
                verified: true,
                source_eval_id: None,
                description: String::new(),
            };
            fs::write(
                bdir.join(BACKUP_META_FILE),
                serde_json::to_vec(&rec).unwrap(),
            )
            .unwrap();
            ids.push(id);
        }
        lib.put_skill("deploy", v4_bad).unwrap();

        let listed = list_skill_backups(&lib, "deploy").unwrap();
        assert_eq!(listed.backups.len(), SKILL_BACKUPS_KEPT);
        let oldest_id = &ids[0];

        // Restoring the oldest retained backup must succeed and activate v1.0.0.
        let res =
            restore_skill_backup_into_dirs(&lib, "deploy", Some(oldest_id), &providers).unwrap();
        assert_eq!(res.restored_backup_id, *oldest_id);
        assert_eq!(res.restored_semver, "1.0.0");
        assert_eq!(lib.get_skill("deploy").unwrap().body, v1);
        assert_eq!(
            fs::read_to_string(providers[0].join("deploy/SKILL.md")).unwrap(),
            v1
        );
        // Retention is enforced after activation.
        let after = list_skill_backups(&lib, "deploy").unwrap();
        assert!(after.backups.len() <= SKILL_BACKUPS_KEPT);
    }
}
