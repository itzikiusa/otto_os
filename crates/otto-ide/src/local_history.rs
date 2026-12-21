//! Bounded, zero-cache, content-addressed Local History store (`ide-local-history`).
//!
//! Captures file creation, pre-edit external state, saves, renames, and
//! pre-delete file/directory snapshots under `<data_dir>/ide-local-history/`
//! so users can diff or restore any edited or deleted file without Git commits.
//!
//! Memory & disk bounds:
//! - Max [`MAX_HISTORY_ENTRIES_PER_ROOT`] (`250`) entries per project root.
//! - Default [`DEFAULT_HISTORY_MAX_BYTES_PER_ROOT`] (`32 MiB`) unique-blob byte budget per root.
//! - Fair-share per-file protection: at least [`MIN_PROTECTED_ENTRIES_PER_FILE`] (`2`) recent
//!   checkpoints per file are protected before busy files are trimmed by count or byte budget.
//! - Default [`DEFAULT_HISTORY_RETENTION_DAYS`] (`14` days, configurable `1..=365`).
//! - Max [`MAX_HISTORY_FILE_BYTES`] (`2 MiB`) per UTF-8 text file (binary & secret files skipped).
//! - Content-addressed SHA-256 blobs: identical saves consume `0` extra bytes,
//!   and unreferenced blobs are garbage-collected automatically on prune.
//! - Zero persistent in-memory content cache (`< 1 MiB` steady-state RAM).

mod retention;
mod storage;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use otto_core::{new_id, Error, Result};
use sha2::{Digest, Sha256};

use crate::jsonrpc_framing::sha256_hex;
use crate::target::enforce_non_root_path;
use crate::types::{IdeHistoryListResp, IdeHistoryRetentionInfo, IdeLocalHistoryEntry};

pub use self::retention::LocalHistoryPolicy;
use self::retention::{prune_entries, RetentionAccumulator};
use self::storage::{
    entry_path_allowed, gc_unreferenced_blobs_for_shas, is_binary_or_invalid_utf8,
    is_denied_secret_snapshot_path, normalize_snapshot_target, normalize_target_filter, now_ms,
    read_index, scan_root_overlaps_filter, write_atomic_sync, write_index, StoredEntry,
};

/// Maximum history timeline entries retained per project root.
pub const MAX_HISTORY_ENTRIES_PER_ROOT: usize = 250;
/// Default deduplicated blob byte budget retained per project root (`32 MiB`).
pub const DEFAULT_HISTORY_MAX_BYTES_PER_ROOT: u64 = 32 * 1024 * 1024;
/// Minimum recent checkpoints protected per file before fair-share eviction trims it.
pub const MIN_PROTECTED_ENTRIES_PER_FILE: usize = 2;
/// Default retention window for Local History entries (`14` days).
pub const DEFAULT_HISTORY_RETENTION_DAYS: u32 = 14;
/// Maximum file size eligible for Local History snapshots (`2 MiB`).
pub const MAX_HISTORY_FILE_BYTES: usize = 2 * 1024 * 1024;
/// Maximum files snapshotted when deleting a directory tree.
pub const MAX_DELETED_DIR_FILES: usize = 200;
/// Default entry count returned by `GET /ide/history/list`.
const DEFAULT_LIST_LIMIT: usize = 100;
/// Total blob bytes scanned by a single Local History text search query (`32 MiB`).
const MAX_HISTORY_SEARCH_SCAN_BYTES: usize = 32 * 1024 * 1024;

fn contains_ignore_ascii_case(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if !needle_lower.is_ascii() {
        return haystack.to_lowercase().contains(needle_lower);
    }
    let hb = haystack.as_bytes();
    let nb = needle_lower.as_bytes();
    if nb.len() > hb.len() {
        return false;
    }
    let first = nb[0].to_ascii_lowercase();
    let first_is_alpha = first.is_ascii_lowercase();
    let tail = &nb[1..];
    for i in 0..=hb.len() - nb.len() {
        let b = hb[i];
        let hit = if first_is_alpha {
            (b | 0x20) == first
        } else {
            b == first
        };
        if hit && hb[i + 1..i + nb.len()].eq_ignore_ascii_case(tail) {
            return true;
        }
    }
    false
}

struct StagingDirGuard(PathBuf);
impl Drop for StagingDirGuard {
    #[allow(clippy::disallowed_methods)] // best-effort cleanup of private staging tempdir on Drop
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

// A filename alone is not proof that the previous bytes survived. Check
// before deduplication, using bounded memory even if the blob was damaged.
fn blob_matches(path: &Path, bytes: &[u8]) -> bool {
    use std::io::Read;
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    if !file
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() == bytes.len() as u64)
    {
        return false;
    }
    let mut scratch = [0u8; 8192];
    bytes.chunks(scratch.len()).all(|chunk| {
        let buf = &mut scratch[..chunk.len()];
        file.read_exact(buf).is_ok() && buf == chunk
    })
}

/// Atomic temp-file write without per-blob `fsync` for batched directory delete
/// snapshots (the batch commits with a single fsynced `write_index`).
fn write_atomic_no_fsync(dest: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let parent = dest
        .parent()
        .ok_or_else(|| Error::Invalid("path has no parent directory".into()))?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)
        .map_err(|e| Error::Internal(format!("create temp file in '{}': {e}", parent.display())))?;
    tmp.write_all(bytes)
        .map_err(|e| Error::Internal(format!("write temp file '{}': {e}", tmp.path().display())))?;
    tmp.persist(dest).map_err(|e| {
        Error::Internal(format!(
            "commit atomic write '{}': {}",
            dest.display(),
            e.error
        ))
    })?;
    Ok(())
}

/// Status of a single file candidate when recovering a deleted folder (OT-16.12).
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeletedFolderRecoveryStatus {
    CleanRestore,
    CollisionExists,
    MissingBlob,
}

/// Preview/result entry for one file inside a selective deleted-folder recovery plan.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DeletedFolderRecoveryItem {
    pub entry_id: String,
    pub path: String,
    pub rel_path: String,
    pub timestamp_ms: u64,
    pub size_bytes: u64,
    pub status: DeletedFolderRecoveryStatus,
    pub restored: bool,
}

/// Summary returned by [`LocalHistoryStore::recover_deleted_folder_selective`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct DeletedFolderRecoveryReport {
    pub folder_prefix: String,
    pub dry_run: bool,
    pub items: Vec<DeletedFolderRecoveryItem>,
    pub restored_count: usize,
    pub skipped_collision_count: usize,
    pub missing_blob_count: usize,
}

/// Input revision from legacy Workbench history for one-time scratch import (OT-16.27).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LegacyWorkbenchRevisionInput {
    pub legacy_id: String,
    pub rel_path: String,
    pub timestamp_ms: u64,
    pub label: Option<String>,
    pub content: Vec<u8>,
}

/// Summary returned by [`LocalHistoryStore::import_legacy_workbench_revisions_once`].
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct LegacyWorkbenchImportReport {
    pub dry_run: bool,
    pub imported_count: usize,
    pub skipped_duplicate_count: usize,
    pub imported_entry_ids: Vec<String>,
}

/// Thread-safe, disk-backed Local History store with zero retained blob cache.
#[derive(Clone)]
pub struct LocalHistoryStore {
    base_dir: PathBuf,
    stripes: Arc<[Mutex<()>; 16]>,
    policy: LocalHistoryPolicy,
}

impl LocalHistoryStore {
    pub fn new(data_dir: PathBuf) -> Self {
        Self::with_policy(data_dir, LocalHistoryPolicy::default())
    }

    pub fn with_policy(data_dir: PathBuf, policy: LocalHistoryPolicy) -> Self {
        Self {
            base_dir: data_dir.join("ide-local-history"),
            stripes: Arc::new(std::array::from_fn(|_| Mutex::new(()))),
            policy: policy.normalized(),
        }
    }

    pub fn with_max_bytes_per_root(mut self, max_bytes_per_root: u64) -> Self {
        self.policy.max_bytes_per_root = max_bytes_per_root.max(1);
        self
    }

    pub fn policy(&self) -> LocalHistoryPolicy {
        self.policy
    }

    fn lock_bucket(&self, bucket: &str) -> MutexGuard<'_, ()> {
        let idx = bucket
            .get(..2)
            .and_then(|s| u8::from_str_radix(s, 16).ok())
            .unwrap_or(0) as usize
            & 15;
        self.stripes[idx].lock().unwrap_or_else(|e| e.into_inner())
    }

    fn bucket_dir(&self, canon_root: &Path) -> (String, PathBuf) {
        let key = canon_root.to_string_lossy();
        let mut hasher = Sha256::new();
        hasher.update(key.as_bytes());
        let digest = hasher.finalize();
        let bucket = hex::encode(&digest[..8]);
        let dir = self.base_dir.join(&bucket);
        (bucket, dir)
    }

    /// Record a UTF-8 snapshot if `bytes` is non-binary and `<= 2 MiB`.
    pub fn record_bytes_sync(
        &self,
        canon_root: &Path,
        canon_file: &Path,
        bytes: &[u8],
        event_kind: &str,
        label: &str,
        skip_if_unchanged: bool,
    ) -> Result<Option<IdeLocalHistoryEntry>> {
        self.record_bytes_with_retention_sync(
            canon_root,
            canon_file,
            bytes,
            event_kind,
            label,
            skip_if_unchanged,
            None,
        )
    }

    /// Record a UTF-8 snapshot with an optional custom retention window (`days`).
    #[allow(clippy::too_many_arguments)]
    pub fn record_bytes_with_retention_sync(
        &self,
        canon_root: &Path,
        canon_file: &Path,
        bytes: &[u8],
        event_kind: &str,
        label: &str,
        skip_if_unchanged: bool,
        retention_days: Option<u32>,
    ) -> Result<Option<IdeLocalHistoryEntry>> {
        if bytes.len() > MAX_HISTORY_FILE_BYTES || is_binary_or_invalid_utf8(bytes) {
            return Ok(None);
        }
        let verified_file = match normalize_snapshot_target(canon_root, canon_file) {
            Ok(p) => p,
            Err(_) => return Ok(None),
        };
        if is_denied_secret_snapshot_path(canon_file)
            || is_denied_secret_snapshot_path(&verified_file)
        {
            return Ok(None);
        }
        let sha = sha256_hex(bytes);
        let root_str = canon_root.to_string_lossy().into_owned();
        let file_str = verified_file.to_string_lossy().into_owned();
        let rel_path = verified_file
            .strip_prefix(canon_root)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| file_str.clone());

        let (bucket, root_dir) = self.bucket_dir(canon_root);
        let _guard = self.lock_bucket(&bucket);

        let blobs_dir = root_dir.join("blobs");
        std::fs::create_dir_all(&blobs_dir)
            .map_err(|e| Error::Internal(format!("create local history dir: {e}")))?;

        let loaded = read_index(&root_dir)?;
        let mut idx = loaded.index;
        let blob_path = blobs_dir.join(format!("{sha}.blob"));
        if !blob_matches(&blob_path, bytes) {
            write_atomic_sync(&blob_path, bytes)?;
        }

        if skip_if_unchanged {
            if let Some(latest) = idx.entries.iter().rev().find(|s| s.entry.path == file_str) {
                if latest.entry.sha256 == sha && latest.entry.event_kind != "deleted" {
                    if retention_days.is_some() && retention_days != idx.retention_days {
                        idx.retention_days = retention_days;
                        write_index(&root_dir, &idx)?;
                    }
                    return Ok(Some(latest.entry.clone()));
                }
            }
        }

        let ts = now_ms();
        idx.next_seq = idx.next_seq.saturating_add(1);
        let entry = IdeLocalHistoryEntry {
            id: format!("lh_{}", new_id()),
            root: root_str,
            path: file_str,
            rel_path,
            event_kind: event_kind.to_string(),
            label: label.to_string(),
            timestamp_ms: ts,
            size_bytes: bytes.len() as u64,
            sha256: sha,
        };
        idx.entries.push(StoredEntry {
            seq: idx.next_seq,
            entry: entry.clone(),
        });

        let removed_shas = prune_entries(&mut idx, ts, retention_days, self.policy);
        write_index(&root_dir, &idx)?;
        if loaded.allow_gc && !removed_shas.is_empty() {
            gc_unreferenced_blobs_for_shas(&blobs_dir, &idx, &removed_shas);
        }
        Ok(Some(entry))
    }

    /// Record up to two snapshots (`external` pre-edit and `saved` post-edit) in a
    /// single bucket lock, single `index.json` read/write, and reusing caller-supplied
    /// bytes/SHA-256 hashes without re-reading or re-hashing disk files.
    #[allow(clippy::too_many_arguments)]
    pub fn record_save_pair_with_retention_sync(
        &self,
        canon_root: &Path,
        canon_file: &Path,
        pre_edit: Option<(&[u8], &str)>,
        saved: (&[u8], &str),
        retention_days: Option<u32>,
    ) -> Result<()> {
        let verified_file = match normalize_snapshot_target(canon_root, canon_file) {
            Ok(p) => p,
            Err(_) => return Ok(()),
        };
        if is_denied_secret_snapshot_path(canon_file)
            || is_denied_secret_snapshot_path(&verified_file)
        {
            return Ok(());
        }
        let pre_ok = pre_edit
            .filter(|(b, _)| b.len() <= MAX_HISTORY_FILE_BYTES && !is_binary_or_invalid_utf8(b));
        let saved_ok = (saved.0.len() <= MAX_HISTORY_FILE_BYTES
            && !is_binary_or_invalid_utf8(saved.0))
        .then_some(saved);
        if pre_ok.is_none() && saved_ok.is_none() {
            return Ok(());
        }

        let root_str = canon_root.to_string_lossy().into_owned();
        let file_str = verified_file.to_string_lossy().into_owned();
        let rel_path = verified_file
            .strip_prefix(canon_root)
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|_| file_str.clone());

        let (bucket, root_dir) = self.bucket_dir(canon_root);
        let _guard = self.lock_bucket(&bucket);
        let blobs_dir = root_dir.join("blobs");
        std::fs::create_dir_all(&blobs_dir)
            .map_err(|e| Error::Internal(format!("create local history dir: {e}")))?;

        let loaded = read_index(&root_dir)?;
        let mut idx = loaded.index;
        let ts = now_ms();
        let mut added = false;

        let mut push_one = |bytes: &[u8], sha: &str, event_kind: &str, label: &str| -> Result<()> {
            let blob_path = blobs_dir.join(format!("{sha}.blob"));
            if !blob_matches(&blob_path, bytes) {
                write_atomic_no_fsync(&blob_path, bytes)?;
            }
            if let Some(latest) = idx.entries.iter().rev().find(|s| s.entry.path == file_str) {
                if latest.entry.sha256 == sha && latest.entry.event_kind != "deleted" {
                    return Ok(());
                }
            }
            idx.next_seq = idx.next_seq.saturating_add(1);
            let entry = IdeLocalHistoryEntry {
                id: format!("lh_{}", new_id()),
                root: root_str.clone(),
                path: file_str.clone(),
                rel_path: rel_path.clone(),
                event_kind: event_kind.to_string(),
                label: label.to_string(),
                timestamp_ms: ts,
                size_bytes: bytes.len() as u64,
                sha256: sha.to_string(),
            };
            idx.entries.push(StoredEntry {
                seq: idx.next_seq,
                entry,
            });
            added = true;
            Ok(())
        };

        if let Some((old_bytes, old_sha)) = pre_ok {
            push_one(old_bytes, old_sha, "external", "Before edit")?;
        }
        if let Some((new_bytes, new_sha)) = saved_ok {
            push_one(new_bytes, new_sha, "saved", "Saved")?;
        }
        if !added {
            if retention_days.is_some() && retention_days != idx.retention_days {
                idx.retention_days = retention_days;
                write_index(&root_dir, &idx)?;
            }
            return Ok(());
        }

        let removed_shas = prune_entries(&mut idx, ts, retention_days, self.policy);
        write_index(&root_dir, &idx)?;
        if loaded.allow_gc && !removed_shas.is_empty() {
            gc_unreferenced_blobs_for_shas(&blobs_dir, &idx, &removed_shas);
        }
        Ok(())
    }

    /// Snapshot an existing regular file on disk before edit/delete/restore if eligible.
    pub fn record_existing_file_sync(
        &self,
        canon_root: &Path,
        canon_file: &Path,
        event_kind: &str,
        label: &str,
        skip_if_unchanged: bool,
    ) -> Option<IdeLocalHistoryEntry> {
        self.record_existing_file_with_retention_sync(
            canon_root,
            canon_file,
            event_kind,
            label,
            skip_if_unchanged,
            None,
        )
    }

    /// Snapshot an existing regular file on disk with optional retention days.
    pub fn record_existing_file_with_retention_sync(
        &self,
        canon_root: &Path,
        canon_file: &Path,
        event_kind: &str,
        label: &str,
        skip_if_unchanged: bool,
        retention_days: Option<u32>,
    ) -> Option<IdeLocalHistoryEntry> {
        let sym_meta = std::fs::symlink_metadata(canon_file).ok()?;
        if sym_meta.file_type().is_symlink() || !sym_meta.is_file() {
            return None;
        }
        if sym_meta.len() > MAX_HISTORY_FILE_BYTES as u64 {
            return None;
        }
        let real_file = std::fs::canonicalize(canon_file).ok()?;
        if !real_file.starts_with(canon_root)
            || is_denied_secret_snapshot_path(canon_file)
            || is_denied_secret_snapshot_path(&real_file)
        {
            return None;
        }
        let bytes = std::fs::read(&real_file).ok()?;
        self.record_bytes_with_retention_sync(
            canon_root,
            &real_file,
            &bytes,
            event_kind,
            label,
            skip_if_unchanged,
            retention_days,
        )
        .ok()
        .flatten()
    }

    /// Walk up to [`MAX_DELETED_DIR_FILES`] non-symlink UTF-8 files inside `canon_dir`
    /// before deletion, strictly confining canonicalized targets to workspace roots.
    pub fn record_deleted_dir_sync(&self, canon_root: &Path, canon_dir: &Path) -> usize {
        self.record_deleted_dir_with_retention_sync(canon_root, &[], canon_dir, false, None)
    }

    pub fn record_deleted_dir_with_retention_sync(
        &self,
        canon_root: &Path,
        additional_roots: &[PathBuf],
        canon_dir: &Path,
        is_root_user: bool,
        retention_days: Option<u32>,
    ) -> usize {
        use std::io::Read;
        let walker = ignore::WalkBuilder::new(canon_dir)
            .hidden(false)
            .git_ignore(false)
            .follow_links(false)
            .max_depth(Some(12))
            .filter_entry(|e| {
                let name = e.file_name().to_str().unwrap_or("");
                !matches!(
                    name,
                    ".git" | "node_modules" | "target" | ".otto-local-history" | ".DS_Store"
                )
            })
            .build();

        struct PendingDeletedMeta {
            root_str: String,
            file_str: String,
            rel_path: String,
            sha: String,
            size_bytes: u64,
        }

        struct BucketStage {
            root_dir: PathBuf,
            blobs_dir: PathBuf,
            _staging_guard: StagingDirGuard,
            staging_dir: PathBuf,
            staged_shas: HashSet<String>,
            entries: Vec<PendingDeletedMeta>,
        }

        let mut stages: HashMap<String, BucketStage> = HashMap::new();
        let mut scratch: Vec<u8> = Vec::with_capacity(64 * 1024);
        let mut recorded = 0usize;
        for item in walker.flatten() {
            if recorded >= MAX_DELETED_DIR_FILES {
                break;
            }
            if !item.file_type().is_some_and(|ft| ft.is_file()) {
                continue;
            }
            let p = item.path();
            let Ok(sym_meta) = std::fs::symlink_metadata(p) else {
                continue;
            };
            if sym_meta.file_type().is_symlink()
                || !sym_meta.is_file()
                || sym_meta.len() > MAX_HISTORY_FILE_BYTES as u64
            {
                continue;
            }
            let Ok(canon_p) = std::fs::canonicalize(p) else {
                continue;
            };
            let Some(matched_root) = std::iter::once(canon_root)
                .chain(additional_roots.iter().map(PathBuf::as_path))
                .find(|r| canon_p.starts_with(r))
            else {
                continue;
            };
            if is_denied_secret_snapshot_path(p) || is_denied_secret_snapshot_path(&canon_p) {
                continue;
            }
            if !is_root_user
                && (enforce_non_root_path(p).is_err() || enforce_non_root_path(&canon_p).is_err())
            {
                continue;
            }
            let Ok(f) = std::fs::File::open(&canon_p) else {
                continue;
            };
            scratch.clear();
            if f.take((MAX_HISTORY_FILE_BYTES as u64) + 1)
                .read_to_end(&mut scratch)
                .is_err()
            {
                continue;
            }
            if scratch.len() > MAX_HISTORY_FILE_BYTES || is_binary_or_invalid_utf8(&scratch) {
                continue;
            }
            let Ok(verified_file) = normalize_snapshot_target(matched_root, &canon_p) else {
                continue;
            };
            if is_denied_secret_snapshot_path(&verified_file) {
                continue;
            }
            let sha = sha256_hex(&scratch);
            let (bucket, root_dir) = self.bucket_dir(matched_root);
            let stage = match stages.entry(bucket) {
                std::collections::hash_map::Entry::Occupied(e) => e.into_mut(),
                std::collections::hash_map::Entry::Vacant(e) => {
                    let blobs_dir = root_dir.join("blobs");
                    let staging_dir = root_dir.join(format!("staging-{}", new_id()));
                    if std::fs::create_dir_all(&blobs_dir).is_err()
                        || std::fs::create_dir_all(&staging_dir).is_err()
                    {
                        continue;
                    }
                    e.insert(BucketStage {
                        root_dir,
                        blobs_dir,
                        _staging_guard: StagingDirGuard(staging_dir.clone()),
                        staging_dir,
                        staged_shas: HashSet::new(),
                        entries: Vec::new(),
                    })
                }
            };
            if !stage.staged_shas.contains(&sha)
                && !blob_matches(&stage.blobs_dir.join(format!("{sha}.blob")), &scratch)
            {
                let staged_path = stage.staging_dir.join(format!("{sha}.blob"));
                if write_atomic_no_fsync(&staged_path, &scratch).is_err() {
                    continue;
                }
                stage.staged_shas.insert(sha.clone());
            }
            let root_str = matched_root.to_string_lossy().into_owned();
            let file_str = verified_file.to_string_lossy().into_owned();
            let rel_path = verified_file
                .strip_prefix(matched_root)
                .map(|rel| rel.to_string_lossy().into_owned())
                .unwrap_or_else(|_| file_str.clone());
            stage.entries.push(PendingDeletedMeta {
                root_str,
                file_str,
                rel_path,
                sha,
                size_bytes: scratch.len() as u64,
            });
            recorded += 1;
        }
        drop(scratch);

        let mut committed = 0usize;
        for (bucket, stage) in stages {
            let _guard = self.lock_bucket(&bucket);
            if std::fs::create_dir_all(&stage.blobs_dir).is_err() {
                continue;
            }
            let mut failed = HashSet::new();
            for sha in &stage.staged_shas {
                let src = stage.staging_dir.join(format!("{sha}.blob"));
                let dst = stage.blobs_dir.join(format!("{sha}.blob"));
                if std::fs::rename(&src, &dst).is_err() {
                    failed.insert(sha.as_str());
                }
            }
            let Ok(loaded) = read_index(&stage.root_dir) else {
                continue;
            };
            let mut idx = loaded.index;
            let ts = now_ms();
            let mut added_in_bucket = 0usize;

            for f in stage.entries {
                if failed.contains(f.sha.as_str())
                    || !stage.blobs_dir.join(format!("{}.blob", f.sha)).is_file()
                {
                    continue;
                }
                idx.next_seq = idx.next_seq.saturating_add(1);
                let entry = IdeLocalHistoryEntry {
                    id: format!("lh_{}", new_id()),
                    root: f.root_str,
                    path: f.file_str,
                    rel_path: f.rel_path,
                    event_kind: "deleted".to_string(),
                    label: "Deleted".to_string(),
                    timestamp_ms: ts,
                    size_bytes: f.size_bytes,
                    sha256: f.sha,
                };
                idx.entries.push(StoredEntry {
                    seq: idx.next_seq,
                    entry,
                });
                added_in_bucket += 1;
            }
            if added_in_bucket == 0 {
                continue;
            }
            let removed_shas = prune_entries(&mut idx, ts, retention_days, self.policy);
            if write_index(&stage.root_dir, &idx).is_ok() {
                committed += added_in_bucket;
                if loaded.allow_gc && !removed_shas.is_empty() {
                    gc_unreferenced_blobs_for_shas(&stage.blobs_dir, &idx, &removed_shas);
                }
            }
        }
        committed
    }

    /// List Local History entries for a specific file or folder/root (skipping disjoint
    /// multi-root buckets, memoizing path validation per unique path, and running text
    /// search newest-first under a shared scan-byte budget and cancellation flag).
    #[allow(clippy::too_many_arguments)]
    pub fn list_entries(
        &self,
        canon_root: &Path,
        additional_roots: &[PathBuf],
        is_root_user: bool,
        target_path: Option<&str>,
        include_deleted: bool,
        limit: Option<usize>,
        search_query: Option<&str>,
    ) -> Result<IdeHistoryListResp> {
        self.list_entries_cancellable(
            canon_root,
            additional_roots,
            is_root_user,
            target_path,
            include_deleted,
            limit,
            search_query,
            None,
        )
    }

    /// Read the current retention budget utilization and expiration summary for a root.
    pub fn retention_info(
        &self,
        canon_root: &Path,
        additional_roots: &[PathBuf],
        is_root_user: bool,
    ) -> Result<IdeHistoryRetentionInfo> {
        let mut seen_buckets = HashSet::new();
        let mut allowed_memo: HashMap<String, bool> = HashMap::new();
        let mut retention_acc = RetentionAccumulator::new();

        for scan_root in
            std::iter::once(canon_root).chain(additional_roots.iter().map(PathBuf::as_path))
        {
            let (bucket, root_dir) = self.bucket_dir(scan_root);
            if !seen_buckets.insert(bucket.clone()) {
                continue;
            }
            let idx = {
                let _guard = self.lock_bucket(&bucket);
                read_index(&root_dir)?.index
            };
            retention_acc.record_bucket_ledger(idx.retention_days, &idx.prune_ledger);

            for stored in &idx.entries {
                let allowed = check_entry_allowed(
                    &mut allowed_memo,
                    canon_root,
                    additional_roots,
                    is_root_user,
                    &stored.entry.path,
                );
                if allowed {
                    retention_acc.record_live_entry(&bucket, &stored.entry, true);
                }
            }
            for expired in &idx.prune_ledger.expired_files {
                let allowed = check_entry_allowed(
                    &mut allowed_memo,
                    canon_root,
                    additional_roots,
                    is_root_user,
                    &expired.path,
                );
                retention_acc.record_expired_file(expired, allowed, true);
            }
        }

        Ok(retention_acc.finish(self.policy, true, None))
    }

    #[allow(clippy::too_many_arguments)]
    pub fn list_entries_cancellable(
        &self,
        canon_root: &Path,
        additional_roots: &[PathBuf],
        is_root_user: bool,
        target_path: Option<&str>,
        include_deleted: bool,
        limit: Option<usize>,
        search_query: Option<&str>,
        cancel: Option<&AtomicBool>,
    ) -> Result<IdeHistoryListResp> {
        use std::io::Read;
        let filter_path = normalize_target_filter(canon_root, target_path)?;
        if !is_root_user {
            if let Some(fp) = &filter_path {
                enforce_non_root_path(Path::new(fp))?;
            }
        }
        let cap = limit.unwrap_or(DEFAULT_LIST_LIMIT).clamp(1, 500);
        let q_lower = search_query
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.to_lowercase());
        let folder_prefix = filter_path
            .as_ref()
            .map(|p| format!("{}/", p.trim_end_matches('/')));
        let canon_root_str = canon_root.to_string_lossy();
        let is_root_scope = filter_path
            .as_deref()
            .is_none_or(|fp| fp == canon_root_str.as_ref());
        let scope_label = filter_path.as_deref().map(|fp| {
            Path::new(fp)
                .strip_prefix(canon_root)
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|_| fp.to_string())
        });

        let mut seen_buckets = HashSet::new();
        let mut allowed_memo: HashMap<String, bool> = HashMap::new();
        let mut candidates: Vec<(StoredEntry, PathBuf)> = Vec::new();
        let mut retention_acc = RetentionAccumulator::new();

        for scan_root in
            std::iter::once(canon_root).chain(additional_roots.iter().map(PathBuf::as_path))
        {
            if cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                return Ok(IdeHistoryListResp {
                    entries: Vec::new(),
                    retention: None,
                });
            }
            if !scan_root_overlaps_filter(scan_root, filter_path.as_deref()) {
                continue;
            }
            let (bucket, root_dir) = self.bucket_dir(scan_root);
            if !seen_buckets.insert(bucket.clone()) {
                continue;
            }
            let idx = {
                let _guard = self.lock_bucket(&bucket);
                read_index(&root_dir)?.index
            };
            let scan_root_str = scan_root.to_string_lossy();
            let blobs_dir = root_dir.join("blobs");
            retention_acc.record_bucket_ledger(idx.retention_days, &idx.prune_ledger);

            for stored in idx.entries {
                let allowed = check_entry_allowed(
                    &mut allowed_memo,
                    canon_root,
                    additional_roots,
                    is_root_user,
                    &stored.entry.path,
                );
                if !allowed {
                    continue;
                }
                let path_ok = path_matches_filter(
                    &stored.entry.path,
                    scan_root_str.as_ref(),
                    filter_path.as_deref(),
                    folder_prefix.as_deref(),
                );
                retention_acc.record_live_entry(&bucket, &stored.entry, path_ok);
                if !path_ok || (!include_deleted && stored.entry.event_kind == "deleted") {
                    continue;
                }
                candidates.push((stored, blobs_dir.clone()));
            }

            for expired in &idx.prune_ledger.expired_files {
                let allowed = check_entry_allowed(
                    &mut allowed_memo,
                    canon_root,
                    additional_roots,
                    is_root_user,
                    &expired.path,
                );
                let path_ok = path_matches_filter(
                    &expired.path,
                    scan_root_str.as_ref(),
                    filter_path.as_deref(),
                    folder_prefix.as_deref(),
                );
                retention_acc.record_expired_file(expired, allowed, path_ok);
            }
        }

        candidates.sort_by(|(a, _), (b, _)| {
            b.entry
                .timestamp_ms
                .cmp(&a.entry.timestamp_ms)
                .then_with(|| b.seq.cmp(&a.seq))
        });

        let mut entries = Vec::with_capacity(cap.min(candidates.len()));
        if let Some(q) = &q_lower {
            let mut scratch: Vec<u8> = Vec::with_capacity(64 * 1024);
            let mut scanned_bytes = 0usize;
            for (stored, blobs_dir) in candidates {
                if entries.len() >= cap || cancel.is_some_and(|c| c.load(Ordering::Relaxed)) {
                    break;
                }
                if contains_ignore_ascii_case(&stored.entry.label, q)
                    || contains_ignore_ascii_case(&stored.entry.rel_path, q)
                {
                    entries.push(stored.entry);
                    continue;
                }
                // Only blob reads spend the byte budget. Older labels and
                // paths are already in memory and must remain searchable.
                if scanned_bytes >= MAX_HISTORY_SEARCH_SCAN_BYTES {
                    continue;
                }
                let blob_path = blobs_dir.join(format!("{}.blob", stored.entry.sha256));
                let Ok(f) = std::fs::File::open(&blob_path) else {
                    continue;
                };
                scratch.clear();
                if f.take((MAX_HISTORY_FILE_BYTES as u64) + 1)
                    .read_to_end(&mut scratch)
                    .is_err()
                {
                    continue;
                }
                scanned_bytes = scanned_bytes.saturating_add(scratch.len());
                let Ok(text) = std::str::from_utf8(&scratch) else {
                    continue;
                };
                if contains_ignore_ascii_case(text, q)
                    && sha256_hex(&scratch) == stored.entry.sha256
                {
                    entries.push(stored.entry);
                }
            }
        } else {
            entries.extend(candidates.into_iter().take(cap).map(|(s, _)| s.entry));
        }

        let retention = retention_acc.finish(self.policy, is_root_scope, scope_label.as_deref());
        Ok(IdeHistoryListResp {
            entries,
            retention: Some(retention),
        })
    }

    /// Preview or selectively recover deleted files under `folder_rel_prefix` from Local History
    /// (OT-16.12). When `dry_run` is `true`, no files are written. Existing files on disk are
    /// flagged as [`DeletedFolderRecoveryStatus::CollisionExists`] and skipped unless their
    /// `rel_path` is explicitly listed in `force_overwrite_rel_paths`.
    #[allow(clippy::too_many_arguments)]
    pub fn recover_deleted_folder_selective(
        &self,
        canon_root: &Path,
        additional_roots: &[PathBuf],
        is_root_user: bool,
        folder_rel_prefix: &str,
        selected_rel_paths: Option<&HashSet<String>>,
        force_overwrite_rel_paths: &HashSet<String>,
        dry_run: bool,
    ) -> Result<DeletedFolderRecoveryReport> {
        let norm_prefix = folder_rel_prefix
            .replace('\\', "/")
            .trim_matches('/')
            .to_string();
        if norm_prefix.is_empty() {
            return Err(Error::Invalid(
                "deleted folder prefix must not be empty".into(),
            ));
        }
        let prefix_slash = format!("{norm_prefix}/");
        let (bucket, root_dir) = self.bucket_dir(canon_root);
        let blobs_dir = root_dir.join("blobs");

        let idx = {
            let _guard = self.lock_bucket(&bucket);
            read_index(&root_dir)?.index
        };

        // Pick newest deleted snapshot per rel_path under the target folder.
        let mut latest_by_rel: HashMap<String, IdeLocalHistoryEntry> = HashMap::new();
        for stored in &idx.entries {
            let e = &stored.entry;
            if e.event_kind != "deleted" {
                continue;
            }
            let rel = e.rel_path.replace('\\', "/");
            if !rel.starts_with(&prefix_slash) {
                continue;
            }
            if selected_rel_paths.is_some_and(|sel| !sel.contains(&rel)) {
                continue;
            }
            let replace = match latest_by_rel.get(&rel) {
                None => true,
                Some(prev) => e.timestamp_ms >= prev.timestamp_ms,
            };
            if replace {
                latest_by_rel.insert(rel, e.clone());
            }
        }

        let mut ordered: Vec<(String, IdeLocalHistoryEntry)> = latest_by_rel.into_iter().collect();
        ordered.sort_by(|a, b| a.0.cmp(&b.0));

        let mut items = Vec::with_capacity(ordered.len());
        let mut restored_count = 0usize;
        let mut skipped_collision_count = 0usize;
        let mut missing_blob_count = 0usize;

        for (rel, entry) in ordered {
            let blob_ok = blobs_dir.join(format!("{}.blob", entry.sha256)).is_file();
            let exists_on_disk = Path::new(&entry.path).exists();
            let status = if !blob_ok {
                DeletedFolderRecoveryStatus::MissingBlob
            } else if exists_on_disk {
                DeletedFolderRecoveryStatus::CollisionExists
            } else {
                DeletedFolderRecoveryStatus::CleanRestore
            };

            let mut restored = false;
            if status == DeletedFolderRecoveryStatus::MissingBlob {
                missing_blob_count += 1;
            } else if status == DeletedFolderRecoveryStatus::CollisionExists
                && !force_overwrite_rel_paths.contains(&rel)
            {
                skipped_collision_count += 1;
            } else if !dry_run {
                self.restore_entry(canon_root, additional_roots, is_root_user, &entry.id)?;
                restored = true;
                restored_count += 1;
            }

            items.push(DeletedFolderRecoveryItem {
                entry_id: entry.id,
                path: entry.path,
                rel_path: rel,
                timestamp_ms: entry.timestamp_ms,
                size_bytes: entry.size_bytes,
                status,
                restored,
            });
        }

        Ok(DeletedFolderRecoveryReport {
            folder_prefix: norm_prefix,
            dry_run,
            items,
            restored_count,
            skipped_collision_count,
            missing_blob_count,
        })
    }

    /// Idempotently import legacy Workbench revisions into scratch Local History once,
    /// preserving original `timestamp_ms` and deduplicating by legacy key and snapshot
    /// signature (OT-16.27). When `dry_run` is `true`, nothing is written to disk.
    pub fn import_legacy_workbench_revisions_once(
        &self,
        canon_scratches_root: &Path,
        revisions: &[LegacyWorkbenchRevisionInput],
        dry_run: bool,
    ) -> Result<LegacyWorkbenchImportReport> {
        let (bucket, root_dir) = self.bucket_dir(canon_scratches_root);
        let blobs_dir = root_dir.join("blobs");
        let _guard = self.lock_bucket(&bucket);

        let loaded = read_index(&root_dir)?;
        let mut idx = loaded.index;

        let mut existing_sigs: HashSet<(String, u64, String)> = idx
            .entries
            .iter()
            .map(|s| {
                (
                    s.entry.rel_path.replace('\\', "/"),
                    s.entry.timestamp_ms,
                    s.entry.sha256.clone(),
                )
            })
            .collect();

        let mut ordered: Vec<&LegacyWorkbenchRevisionInput> = revisions.iter().collect();
        ordered.sort_by(|a, b| {
            a.timestamp_ms
                .cmp(&b.timestamp_ms)
                .then_with(|| a.legacy_id.cmp(&b.legacy_id))
        });

        let mut batch_keys: HashSet<String> = HashSet::new();
        let mut imported_entry_ids = Vec::new();
        let mut imported_count = 0usize;
        let mut skipped_duplicate_count = 0usize;
        let root_str = canon_scratches_root.to_string_lossy().into_owned();

        if !dry_run {
            std::fs::create_dir_all(&blobs_dir).map_err(|e| {
                Error::Internal(format!(
                    "create local history blobs dir '{}': {e}",
                    blobs_dir.display()
                ))
            })?;
        }

        for rev in ordered {
            if rev.content.len() > MAX_HISTORY_FILE_BYTES || is_binary_or_invalid_utf8(&rev.content)
            {
                skipped_duplicate_count += 1;
                continue;
            }
            let rel_clean = rev
                .rel_path
                .replace('\\', "/")
                .trim_start_matches('/')
                .to_string();
            if rel_clean.is_empty() || rel_clean.split('/').any(|seg| seg == "..") {
                return Err(Error::Invalid(format!(
                    "invalid legacy scratch relative path '{}'",
                    rev.rel_path
                )));
            }
            let target_file = canon_scratches_root.join(&rel_clean);
            let verified_file = normalize_snapshot_target(canon_scratches_root, &target_file)?;
            if is_denied_secret_snapshot_path(&verified_file) {
                skipped_duplicate_count += 1;
                continue;
            }

            let sha = sha256_hex(&rev.content);
            let import_key = format!(
                "wb::{}::{}::{}::{}",
                rev.legacy_id, rel_clean, rev.timestamp_ms, sha
            );
            let sig = (rel_clean.clone(), rev.timestamp_ms, sha.clone());

            if idx.imported_legacy_keys.contains(&import_key)
                || batch_keys.contains(&import_key)
                || existing_sigs.contains(&sig)
            {
                skipped_duplicate_count += 1;
                continue;
            }

            batch_keys.insert(import_key.clone());
            existing_sigs.insert(sig);
            imported_count += 1;

            if dry_run {
                continue;
            }

            let blob_path = blobs_dir.join(format!("{sha}.blob"));
            if !blob_matches(&blob_path, &rev.content) {
                write_atomic_sync(&blob_path, &rev.content)?;
            }

            idx.next_seq = idx.next_seq.saturating_add(1);
            let id = format!("lh_wb_{}", new_id());
            let entry = IdeLocalHistoryEntry {
                id: id.clone(),
                root: root_str.clone(),
                path: verified_file.to_string_lossy().into_owned(),
                rel_path: rel_clean,
                event_kind: "legacy_workbench_import".to_string(),
                label: rev
                    .label
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Imported from Workbench")
                    .to_string(),
                timestamp_ms: rev.timestamp_ms,
                size_bytes: rev.content.len() as u64,
                sha256: sha,
            };
            idx.entries.push(StoredEntry {
                seq: idx.next_seq,
                entry,
            });
            idx.imported_legacy_keys.insert(import_key);
            imported_entry_ids.push(id);
        }

        if !dry_run && imported_count > 0 {
            write_index(&root_dir, &idx)?;
        }

        Ok(LegacyWorkbenchImportReport {
            dry_run,
            imported_count,
            skipped_duplicate_count,
            imported_entry_ids,
        })
    }
}

fn check_entry_allowed(
    memo: &mut HashMap<String, bool>,
    canon_root: &Path,
    additional_roots: &[PathBuf],
    is_root_user: bool,
    path: &str,
) -> bool {
    if let Some(&cached) = memo.get(path) {
        return cached;
    }
    let ok = entry_path_allowed(canon_root, additional_roots, is_root_user, path).is_ok();
    memo.insert(path.to_string(), ok);
    ok
}

fn path_matches_filter(
    entry_path: &str,
    scan_root_str: &str,
    filter_path: Option<&str>,
    folder_prefix: Option<&str>,
) -> bool {
    match (filter_path, folder_prefix) {
        (None, _) => true,
        (Some(fp), _) if fp == scan_root_str => true,
        (Some(fp), Some(prefix)) => entry_path == fp || entry_path.starts_with(prefix),
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snapshot(root: &Path) -> (LocalHistoryStore, IdeLocalHistoryEntry) {
        let store = LocalHistoryStore::new(root.join("data"));
        let entry = store
            .record_bytes_sync(root, &root.join("note.md"), b"old", "saved", "Saved", false)
            .unwrap()
            .unwrap();
        (store, entry)
    }

    #[test]
    fn restore_refuses_corrupt_blob_without_touching_disk() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (store, entry) = snapshot(&root);
        let blob = store
            .bucket_dir(&root)
            .1
            .join(format!("blobs/{}.blob", entry.sha256));
        std::fs::write(&blob, "bad").unwrap();
        std::fs::write(&entry.path, "current").unwrap();
        assert!(store.restore_entry(&root, &[], true, &entry.id).is_err());
        assert_eq!(std::fs::read(&entry.path).unwrap(), b"current");
    }

    #[test]
    fn restore_preserves_files_that_cannot_be_snapshotted() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (store, entry) = snapshot(&root);
        for bytes in [
            vec![0, 1],
            vec![0xff],
            vec![b'x'; MAX_HISTORY_FILE_BYTES + 1],
        ] {
            std::fs::write(&entry.path, &bytes).unwrap();
            assert!(store.restore_entry(&root, &[], true, &entry.id).is_err());
            assert_eq!(std::fs::read(&entry.path).unwrap(), bytes);
        }
    }

    #[test]
    fn restore_leaves_read_only_file_alone() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (store, entry) = snapshot(&root);
        std::fs::write(&entry.path, "locked").unwrap();
        let mut perms = std::fs::metadata(&entry.path).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&entry.path, perms).unwrap();
        assert!(store.restore_entry(&root, &[], true, &entry.id).is_err());
        assert_eq!(std::fs::read(&entry.path).unwrap(), b"locked");
    }

    #[cfg(unix)]
    #[test]
    fn restore_cannot_follow_a_replaced_path_to_another_file() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (store, entry) = snapshot(&root);
        let other = root.join("other.md");
        std::fs::write(&other, "unrelated").unwrap();
        std::os::unix::fs::symlink(&other, &entry.path).unwrap();
        assert!(store.restore_entry(&root, &[], true, &entry.id).is_err());
        assert_eq!(std::fs::read(other).unwrap(), b"unrelated");
    }

    #[test]
    fn saving_unchanged_content_repairs_missing_blobs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (store, entry) = snapshot(&root);
        let blob = store
            .bucket_dir(&root)
            .1
            .join(format!("blobs/{}.blob", entry.sha256));
        for paired in [false, true] {
            std::fs::remove_file(&blob).unwrap();
            if paired {
                store
                    .record_save_pair_with_retention_sync(
                        &root,
                        Path::new(&entry.path),
                        None,
                        (b"old", &entry.sha256),
                        None,
                    )
                    .unwrap();
            } else {
                store
                    .record_bytes_sync(
                        &root,
                        Path::new(&entry.path),
                        b"old",
                        "saved",
                        "Saved",
                        true,
                    )
                    .unwrap();
            }
            assert_eq!(
                store
                    .get_entry(&root, &[], true, &entry.id)
                    .unwrap()
                    .content,
                "old"
            );
        }
    }

    #[test]
    fn restore_recreates_missing_file_and_preserves_the_previous_edit() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (store, entry) = snapshot(&root);
        assert!(
            store
                .restore_entry(&root, &[], true, &entry.id)
                .unwrap()
                .recreated
        );
        std::fs::write(&entry.path, "latest").unwrap();
        assert!(
            !store
                .restore_entry(&root, &[], true, &entry.id)
                .unwrap()
                .recreated
        );
        let history = store
            .list_entries(&root, &[], true, None, true, None, None)
            .unwrap();
        assert_eq!(
            store
                .get_entry(&root, &[], true, &history.entries[1].id)
                .unwrap()
                .content,
            "latest"
        );
        assert_eq!(std::fs::read(&entry.path).unwrap(), b"old");
    }

    #[test]
    fn restore_keeps_the_configured_history_window() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let store = LocalHistoryStore::new(root.join("data"));
        let note = root.join("note.md");
        let entry = store
            .record_bytes_with_retention_sync(
                &root,
                &note,
                b"first",
                "saved",
                "Saved",
                false,
                Some(14),
            )
            .unwrap()
            .unwrap();
        // A changed retention preference can arrive with a duplicate save.
        store
            .record_save_pair_with_retention_sync(
                &root,
                &note,
                None,
                (b"first", &entry.sha256),
                Some(60),
            )
            .unwrap();
        let bucket = store.bucket_dir(&root).1;
        let mut index = read_index(&bucket).unwrap().index;
        index.entries[0].entry.timestamp_ms -= 30 * 86_400_000;
        write_index(&bucket, &index).unwrap();
        std::fs::write(&note, "second").unwrap();
        store.restore_entry(&root, &[], true, &entry.id).unwrap();
        assert_eq!(std::fs::read(&note).unwrap(), b"first");
        assert_eq!(
            store
                .get_entry(&root, &[], true, &entry.id)
                .unwrap()
                .content,
            "first"
        );
    }

    #[cfg(unix)]
    #[test]
    fn unreadable_index_cannot_be_replaced_with_one_record() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (store, _) = snapshot(&root);
        let index = store.bucket_dir(&root).1.join("index.json");
        std::fs::rename(&index, index.with_extension("held")).unwrap();
        std::os::unix::fs::symlink("index.json", &index).unwrap();
        assert!(store
            .record_bytes_sync(
                &root,
                &root.join("note.md"),
                b"second",
                "saved",
                "Saved",
                false
            )
            .is_err());
        assert!(index.is_symlink());
    }

    #[test]
    fn corrupt_blobs_are_repaired_before_duplicate_snapshots_and_deletions() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (store, entry) = snapshot(&root);
        let blob = store
            .bucket_dir(&root)
            .1
            .join(format!("blobs/{}.blob", entry.sha256));
        let folder = root.join("draft");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("copy.md"), "old").unwrap();
        for step in 0..3 {
            std::fs::write(&blob, b"bad").unwrap();
            match step {
                0 => {
                    store
                        .record_bytes_sync(
                            &root,
                            Path::new(&entry.path),
                            b"old",
                            "saved",
                            "Saved",
                            true,
                        )
                        .unwrap();
                }
                1 => store
                    .record_save_pair_with_retention_sync(
                        &root,
                        Path::new(&entry.path),
                        None,
                        (b"old", &entry.sha256),
                        None,
                    )
                    .unwrap(),
                _ => assert_eq!(store.record_deleted_dir_sync(&root, &folder), 1),
            }
            assert_eq!(
                store
                    .get_entry(&root, &[], true, &entry.id)
                    .unwrap()
                    .content,
                "old"
            );
        }
    }

    #[test]
    fn history_content_search_does_not_report_corrupt_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let (store, entry) = snapshot(&root);
        let blob = store
            .bucket_dir(&root)
            .1
            .join(format!("blobs/{}.blob", entry.sha256));
        std::fs::write(&blob, b"bad").unwrap();
        let hits = store
            .list_entries(&root, &[], true, None, true, None, Some("bad"))
            .unwrap();
        assert!(hits.entries.is_empty());
    }

    #[test]
    fn text_search_keeps_path_hits_after_the_blob_budget() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let store = LocalHistoryStore::new(root.clone());
        let add = |name: &str, bytes: &[u8]| {
            store
                .record_bytes_sync(&root, &root.join(name), bytes, "saved", "Saved", false)
                .unwrap()
                .unwrap();
        };
        add("needle.txt", b"first");
        add("unrelated.txt", b"needle");
        let full = vec![b'x'; MAX_HISTORY_FILE_BYTES];
        for _ in 0..MAX_HISTORY_SEARCH_SCAN_BYTES / MAX_HISTORY_FILE_BYTES {
            add("recent.txt", &full);
        }
        let response = store
            .list_entries(&root, &[], true, None, true, None, Some("needle"))
            .unwrap();
        assert_eq!(response.entries.len(), 1);
        assert_eq!(response.entries[0].rel_path, "needle.txt");
    }

    #[allow(clippy::disallowed_methods)] // synchronous unit test measuring on-disk blob bytes
    fn disk_blob_bytes(blobs_dir: &Path) -> u64 {
        let Ok(entries) = std::fs::read_dir(blobs_dir) else {
            return 0;
        };
        entries
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|ext| ext == "blob"))
            .filter_map(|e| e.metadata().ok().map(|m| m.len()))
            .sum()
    }

    fn padded_payload(tag: &str, total_len: usize) -> Vec<u8> {
        let mut out = tag.as_bytes().to_vec();
        assert!(out.len() <= total_len);
        out.resize(total_len, b'a');
        out
    }

    #[test]
    fn busy_file_300_revisions_preserves_important_file_and_explains_entry_budget_expiry() {
        use crate::types::IdeHistoryPruneReason;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let store = LocalHistoryStore::new(root.join("data"));
        let important = root.join("important.rs");
        let noisy = root.join("noisy.rs");

        let important_text = "pub const IMPORTANT: &str = \"keep-me\";\n";
        let imp_entry = store
            .record_bytes_sync(
                &root,
                &important,
                important_text.as_bytes(),
                "saved",
                "Saved",
                false,
            )
            .unwrap()
            .unwrap();
        std::fs::write(&important, "overwritten\n").unwrap();

        let mut last_noisy = None;
        for rev in 1..=300 {
            let body = format!("// noisy revision {rev:03}\n");
            last_noisy = store
                .record_bytes_sync(&root, &noisy, body.as_bytes(), "saved", "Saved", false)
                .unwrap();
        }
        let last_noisy = last_noisy.unwrap();

        let resp = store
            .list_entries(&root, &[], true, None, true, Some(500), None)
            .unwrap();
        assert_eq!(resp.entries.len(), MAX_HISTORY_ENTRIES_PER_ROOT);
        assert_eq!(
            resp.entries
                .iter()
                .filter(|e| e.rel_path == "important.rs")
                .count(),
            1
        );
        assert_eq!(
            resp.entries
                .iter()
                .filter(|e| e.rel_path == "noisy.rs")
                .count(),
            MAX_HISTORY_ENTRIES_PER_ROOT - 1
        );

        assert_eq!(
            store
                .get_entry(&root, &[], true, &imp_entry.id)
                .unwrap()
                .content,
            important_text
        );
        assert_eq!(
            store
                .get_entry(&root, &[], true, &last_noisy.id)
                .unwrap()
                .content,
            "// noisy revision 300\n"
        );

        let retention = resp.retention.as_ref().expect("retention metadata");
        assert_eq!(retention.pruned_count, 51);
        assert_eq!(
            retention.pruned_reason,
            Some(IdeHistoryPruneReason::EntryBudget)
        );
        assert_eq!(retention.pruned_by_entry_budget, 51);
        assert_eq!(retention.pruned_by_byte_budget, 0);
        assert_eq!(retention.pruned_by_retention_window, 0);
        assert_eq!(retention.retained_entries, MAX_HISTORY_ENTRIES_PER_ROOT);
        assert_eq!(retention.retained_files, 2);
        assert_eq!(retention.expired_files.len(), 1);
        assert_eq!(retention.expired_files[0].rel_path, "noisy.rs");
        assert_eq!(retention.expired_files[0].pruned_count, 51);
        assert_eq!(
            retention.expired_files[0].retained_count,
            MAX_HISTORY_ENTRIES_PER_ROOT - 1
        );
        assert_eq!(
            retention.expired_files[0].pruned_reason,
            IdeHistoryPruneReason::EntryBudget
        );
        assert!(retention.explanation.contains("51"));
        assert!(retention.explanation.contains("noisy.rs"));
        assert!(retention.explanation.contains("250-checkpoint"));

        // Scoped query for the protected file confirms none of its checkpoints expired.
        let imp_resp = store
            .list_entries(&root, &[], true, Some("important.rs"), true, Some(50), None)
            .unwrap();
        assert_eq!(imp_resp.entries.len(), 1);
        let imp_ret = imp_resp.retention.as_ref().expect("scoped retention");
        assert_eq!(imp_ret.pruned_count, 0);
        assert!(imp_ret.expired_files.is_empty());
        assert!(imp_ret
            .explanation
            .contains("No checkpoints for important.rs have expired"));
        assert!(imp_ret.explanation.contains("51"));

        // Full end-to-end restore of the protected file succeeds.
        store
            .restore_entry(&root, &[], true, &imp_entry.id)
            .unwrap();
        assert_eq!(std::fs::read_to_string(&important).unwrap(), important_text);
    }

    #[test]
    fn busy_file_300_revisions_stays_within_byte_budget_and_keeps_both_recoverable() {
        use crate::types::IdeHistoryPruneReason;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let budget = 16 * 1024u64;
        let store = LocalHistoryStore::new(root.join("data")).with_max_bytes_per_root(budget);
        let important = root.join("important.rs");
        let noisy = root.join("noisy.rs");

        let important_bytes = padded_payload("IMPORTANT_V1:", 2048);
        let imp_entry = store
            .record_bytes_sync(&root, &important, &important_bytes, "saved", "Saved", false)
            .unwrap()
            .unwrap();
        std::fs::write(&important, "modified\n").unwrap();

        let mut first_noisy = None;
        let mut last_noisy = None;
        for rev in 1..=300 {
            let bytes = padded_payload(&format!("NOISY_REV_{rev:03}:"), 1024);
            let rec = store
                .record_bytes_sync(&root, &noisy, &bytes, "saved", "Saved", false)
                .unwrap()
                .unwrap();
            if rev == 1 {
                first_noisy = Some(rec.clone());
            }
            last_noisy = Some(rec);
        }
        let first_noisy = first_noisy.unwrap();
        let last_noisy = last_noisy.unwrap();

        let resp = store
            .list_entries(&root, &[], true, None, true, Some(500), None)
            .unwrap();
        let retention = resp.retention.as_ref().expect("retention metadata");

        assert_eq!(retention.max_bytes_per_root, budget);
        assert!(retention.used_bytes <= budget);
        assert_eq!(retention.used_bytes, budget);
        let on_disk = disk_blob_bytes(&store.bucket_dir(&root).1.join("blobs"));
        assert!(
            on_disk <= budget,
            "on-disk blobs ({on_disk} B) exceeded byte budget ({budget} B)"
        );

        // 1 important.rs (2 KB) + 14 newest noisy.rs (14 KB) = 16 KB.
        assert_eq!(retention.retained_entries, 15);
        assert_eq!(retention.retained_files, 2);
        assert_eq!(retention.pruned_count, 286);
        assert_eq!(
            retention.pruned_reason,
            Some(IdeHistoryPruneReason::ByteBudget)
        );
        assert_eq!(retention.pruned_by_byte_budget, 286);
        assert_eq!(retention.expired_files.len(), 1);
        assert_eq!(retention.expired_files[0].rel_path, "noisy.rs");
        assert_eq!(retention.expired_files[0].pruned_count, 286);
        assert_eq!(retention.expired_files[0].retained_count, 14);
        assert!(retention.explanation.contains("286"));
        assert!(retention.explanation.contains("noisy.rs"));
        assert!(retention.explanation.contains("16 KB byte budget"));

        // Oldest noisy revision expired, while both important.rs and latest noisy.rs are recoverable.
        assert!(store.get_entry(&root, &[], true, &first_noisy.id).is_err());
        assert_eq!(
            store
                .get_entry(&root, &[], true, &imp_entry.id)
                .unwrap()
                .content
                .as_bytes(),
            important_bytes.as_slice()
        );
        assert!(store
            .get_entry(&root, &[], true, &last_noisy.id)
            .unwrap()
            .content
            .starts_with("NOISY_REV_300:"));

        store
            .restore_entry(&root, &[], true, &imp_entry.id)
            .unwrap();
        assert_eq!(std::fs::read(&important).unwrap(), important_bytes);
        store
            .restore_entry(&root, &[], true, &last_noisy.id)
            .unwrap();
        assert!(std::fs::read_to_string(&noisy)
            .unwrap()
            .starts_with("NOISY_REV_300:"));
    }

    #[test]
    fn protected_floor_preserves_before_and_after_checkpoints_for_quiet_files() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let budget = 16 * 1024u64;
        let store = LocalHistoryStore::new(root.join("data")).with_max_bytes_per_root(budget);
        let important = root.join("important.rs");
        let noisy = root.join("noisy.rs");

        let before = padded_payload("IMPORTANT_BEFORE:", 2048);
        let after = padded_payload("IMPORTANT_AFTER:", 2048);
        let before_sha = sha256_hex(&before);
        let after_sha = sha256_hex(&after);
        store
            .record_save_pair_with_retention_sync(
                &root,
                &important,
                Some((&before, &before_sha)),
                (&after, &after_sha),
                None,
            )
            .unwrap();

        for rev in 1..=300 {
            let bytes = padded_payload(&format!("NOISY_REV_{rev:03}:"), 1024);
            store
                .record_bytes_sync(&root, &noisy, &bytes, "saved", "Saved", false)
                .unwrap();
        }

        let imp_list = store
            .list_entries(&root, &[], true, Some("important.rs"), true, Some(50), None)
            .unwrap();
        assert_eq!(imp_list.entries.len(), MIN_PROTECTED_ENTRIES_PER_FILE);
        let ret = imp_list.retention.as_ref().unwrap();
        assert!(ret.used_bytes <= budget);
        assert_eq!(ret.retained_entries, 14); // 2 important (4 KB) + 12 noisy (12 KB)

        // Ultra-tight budget (6 KB) still keeps at least the newest checkpoint for BOTH files.
        let tight_dir = tempfile::tempdir().unwrap();
        let tight_root = tight_dir.path().canonicalize().unwrap();
        let tight_budget = 6 * 1024u64;
        let tight_store =
            LocalHistoryStore::new(tight_root.join("data")).with_max_bytes_per_root(tight_budget);
        let tight_imp = tight_root.join("important.rs");
        let tight_noisy = tight_root.join("noisy.rs");
        tight_store
            .record_save_pair_with_retention_sync(
                &tight_root,
                &tight_imp,
                Some((&before, &before_sha)),
                (&after, &after_sha),
                None,
            )
            .unwrap();
        for rev in 1..=20 {
            let bytes = padded_payload(&format!("TIGHT_NOISY_{rev:02}:"), 2048);
            tight_store
                .record_bytes_sync(&tight_root, &tight_noisy, &bytes, "saved", "Saved", false)
                .unwrap();
        }
        let tight_list = tight_store
            .list_entries(&tight_root, &[], true, None, true, Some(50), None)
            .unwrap();
        assert!(tight_list.retention.as_ref().unwrap().used_bytes <= tight_budget);
        assert!(tight_list
            .entries
            .iter()
            .any(|e| e.rel_path == "important.rs"));
        assert!(tight_list.entries.iter().any(|e| e.rel_path == "noisy.rs"));
    }

    #[test]
    fn deduplicated_busy_file_evicts_reclaimable_surplus_without_thrashing_pinned_blobs() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let budget = 14 * 1024u64;
        let store = LocalHistoryStore::new(root.join("data")).with_max_bytes_per_root(budget);
        let important = root.join("important.rs");
        let noisy = root.join("noisy.rs");

        let imp_bytes = padded_payload("IMPORTANT_KEEP:", 2048);
        let imp_entry = store
            .record_bytes_sync(&root, &important, &imp_bytes, "saved", "Saved", false)
            .unwrap()
            .unwrap();

        let v1 = padded_payload("DUP_V1:", 5120);
        let v2 = padded_payload("DUP_V2:", 5120);
        let v3 = padded_payload("NEW_V3:", 5120);
        let v4 = padded_payload("NEW_V4:", 5120);

        for i in 0..40usize {
            let payload = if i.is_multiple_of(2) { &v1 } else { &v2 };
            store
                .record_bytes_sync(&root, &noisy, payload, "saved", "Saved", false)
                .unwrap();
        }
        let e3 = store
            .record_bytes_sync(&root, &noisy, &v3, "saved", "Saved", false)
            .unwrap()
            .unwrap();
        let e4 = store
            .record_bytes_sync(&root, &noisy, &v4, "saved", "Saved", false)
            .unwrap()
            .unwrap();

        let resp = store
            .list_entries(&root, &[], true, None, true, Some(100), None)
            .unwrap();
        let retention = resp.retention.as_ref().unwrap();
        assert_eq!(retention.used_bytes, 12 * 1024);
        assert!(retention.used_bytes <= budget);
        assert!(disk_blob_bytes(&store.bucket_dir(&root).1.join("blobs")) <= budget);
        assert_eq!(
            store
                .get_entry(&root, &[], true, &imp_entry.id)
                .unwrap()
                .content
                .as_bytes(),
            imp_bytes.as_slice()
        );
        assert_eq!(
            store
                .get_entry(&root, &[], true, &e3.id)
                .unwrap()
                .content
                .as_bytes(),
            v3.as_slice()
        );
        assert_eq!(
            store
                .get_entry(&root, &[], true, &e4.id)
                .unwrap()
                .content
                .as_bytes(),
            v4.as_slice()
        );
    }

    #[test]
    fn mixed_age_and_budget_expiry_reports_all_reasons_and_survives_restart() {
        use crate::types::IdeHistoryPruneReason;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let data_dir = root.join("data");
        let budget = 10 * 1024u64;
        let store = LocalHistoryStore::new(data_dir.clone()).with_max_bytes_per_root(budget);

        let stale = root.join("stale.rs");
        let important = root.join("important.rs");
        let noisy = root.join("noisy.rs");

        store
            .record_bytes_sync(
                &root,
                &stale,
                &padded_payload("STALE:", 1024),
                "saved",
                "Saved",
                false,
            )
            .unwrap();
        let bucket = store.bucket_dir(&root).1;
        let mut idx = read_index(&bucket).unwrap().index;
        idx.entries[0].entry.timestamp_ms -= 20 * 86_400_000;
        write_index(&bucket, &idx).unwrap();

        let imp_bytes = padded_payload("IMPORTANT:", 2048);
        let imp_entry = store
            .record_bytes_sync(&root, &important, &imp_bytes, "saved", "Saved", false)
            .unwrap()
            .unwrap();

        for rev in 1..=30 {
            let bytes = padded_payload(&format!("NOISY_{rev:02}:"), 1024);
            store
                .record_bytes_sync(&root, &noisy, &bytes, "saved", "Saved", false)
                .unwrap();
        }

        // Simulate daemon restart with a fresh LocalHistoryStore instance on the same data_dir.
        drop(store);
        let restarted = LocalHistoryStore::new(data_dir).with_max_bytes_per_root(budget);
        let retention = restarted.retention_info(&root, &[], true).unwrap();

        assert_eq!(retention.pruned_by_retention_window, 1);
        assert_eq!(retention.pruned_by_byte_budget, 22);
        assert_eq!(retention.pruned_count, 23);
        assert_eq!(
            retention.pruned_reason,
            Some(IdeHistoryPruneReason::ByteBudget)
        );
        assert_eq!(retention.used_bytes, budget);
        assert_eq!(retention.expired_files.len(), 2);
        assert_eq!(retention.expired_files[0].rel_path, "noisy.rs");
        assert_eq!(retention.expired_files[0].pruned_count, 22);
        assert_eq!(retention.expired_files[0].retained_count, 8);
        assert_eq!(retention.expired_files[1].rel_path, "stale.rs");
        assert_eq!(retention.expired_files[1].pruned_count, 1);
        assert_eq!(retention.expired_files[1].retained_count, 0);
        assert!(retention.explanation.contains("past 14-day window"));
        assert!(retention.explanation.contains("10 KB byte budget"));
        assert!(retention.explanation.contains("noisy.rs"));
        assert!(retention.explanation.contains("stale.rs"));
        assert_eq!(
            restarted
                .get_entry(&root, &[], true, &imp_entry.id)
                .unwrap()
                .content
                .as_bytes(),
            imp_bytes.as_slice()
        );
    }

    #[test]
    #[allow(clippy::disallowed_methods)] // unit test deletes its own tempdir fixture folder
    fn selective_deleted_folder_recovery_preserves_collisions_and_cancel_writes_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let store = LocalHistoryStore::new(root.join("data"));

        let folder = root.join("deleted_mod");
        std::fs::create_dir_all(&folder).unwrap();
        let file_a = folder.join("alpha.ts");
        let file_b = folder.join("beta.ts");
        std::fs::write(&file_a, "export const alpha = 1;\n").unwrap();
        std::fs::write(&file_b, "export const beta = 2;\n").unwrap();

        assert_eq!(store.record_deleted_dir_sync(&root, &folder), 2);
        std::fs::remove_dir_all(&folder).unwrap();

        // Recreate alpha.ts with a conflicting external edit; beta.ts remains deleted.
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(&file_a, "export const alpha = 999; // external edit\n").unwrap();

        // Dry-run (cancel preview) writes nothing at all.
        let dry = store
            .recover_deleted_folder_selective(
                &root,
                &[],
                true,
                "deleted_mod",
                None,
                &HashSet::new(),
                true,
            )
            .unwrap();
        assert_eq!(dry.restored_count, 0);
        assert_eq!(dry.skipped_collision_count, 1);
        assert!(!file_b.exists());

        // Apply selective recovery without force: beta.ts is restored, alpha.ts external edit survives.
        let applied = store
            .recover_deleted_folder_selective(
                &root,
                &[],
                true,
                "deleted_mod",
                None,
                &HashSet::new(),
                false,
            )
            .unwrap();
        assert_eq!(applied.restored_count, 1);
        assert_eq!(applied.skipped_collision_count, 1);
        assert_eq!(
            std::fs::read_to_string(&file_a).unwrap(),
            "export const alpha = 999; // external edit\n"
        );
        assert_eq!(
            std::fs::read_to_string(&file_b).unwrap(),
            "export const beta = 2;\n"
        );
    }

    #[test]
    fn legacy_workbench_import_runs_once_preserves_dates_and_avoids_duplicates() {
        let dir = tempfile::tempdir().unwrap();
        let scratches_root = dir.path().canonicalize().unwrap();
        let store = LocalHistoryStore::new(scratches_root.join("data"));

        let ts_older = 1_700_000_123_000u64;
        let ts_newer = 1_705_555_456_000u64;
        let revisions = vec![
            LegacyWorkbenchRevisionInput {
                legacy_id: "wb-1".into(),
                rel_path: "queries/report.sql".into(),
                timestamp_ms: ts_older,
                label: Some("Initial SQL".into()),
                content: b"SELECT 1;\n".to_vec(),
            },
            LegacyWorkbenchRevisionInput {
                legacy_id: "wb-2".into(),
                rel_path: "queries/report.sql".into(),
                timestamp_ms: ts_newer,
                label: Some("Added filter".into()),
                content: b"SELECT * FROM orders WHERE active = 1;\n".to_vec(),
            },
        ];

        // Dry run (cancelled preview) imports nothing.
        let preview = store
            .import_legacy_workbench_revisions_once(&scratches_root, &revisions, true)
            .unwrap();
        assert_eq!(preview.imported_count, 2);
        assert!(preview.imported_entry_ids.is_empty());
        assert!(store
            .list_entries(&scratches_root, &[], true, None, true, Some(50), None)
            .unwrap()
            .entries
            .is_empty());

        // Real one-time import preserves original timestamps.
        let first = store
            .import_legacy_workbench_revisions_once(&scratches_root, &revisions, false)
            .unwrap();
        assert_eq!(first.imported_count, 2);
        assert_eq!(first.skipped_duplicate_count, 0);
        assert_eq!(first.imported_entry_ids.len(), 2);

        let listed = store
            .list_entries(&scratches_root, &[], true, None, true, Some(50), None)
            .unwrap();
        assert_eq!(listed.entries.len(), 2);
        assert!(listed.entries.iter().any(|e| e.timestamp_ms == ts_older));
        assert!(listed.entries.iter().any(|e| e.timestamp_ms == ts_newer));

        // Second import run is a complete no-op with 0 duplicates added.
        let second = store
            .import_legacy_workbench_revisions_once(&scratches_root, &revisions, false)
            .unwrap();
        assert_eq!(second.imported_count, 0);
        assert_eq!(second.skipped_duplicate_count, 2);
        let listed_after = store
            .list_entries(&scratches_root, &[], true, None, true, Some(50), None)
            .unwrap();
        assert_eq!(listed_after.entries.len(), 2);
    }
}
