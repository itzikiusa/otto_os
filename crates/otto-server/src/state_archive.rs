//! Publication and daemon hooks for the archive engine in otto-storage.
use crate::{
    error::{ApiError, ApiResult},
    state::ServerCtx,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use otto_core::Error;
pub use otto_storage::archive::*;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, path::Path};
#[cfg(test)]
use {otto_state::archive_schema as schema, serde_json::json, std::collections::BTreeMap};

fn invalid(message: &str) -> ApiError {
    ApiError(Error::Invalid(message.into()))
}
fn internal(message: &str) -> ApiError {
    ApiError(Error::Internal(message.into()))
}
fn db_error(error: sqlx::Error) -> ApiError {
    ApiError(Error::Internal(format!("Archive database: {error}")))
}
pub async fn build_snapshot(ctx: &ServerCtx, options: SnapshotOptions) -> ApiResult<StateArchive> {
    Ok(build_snapshot_parts(&ctx.pool, &ctx.data_dir, &ctx.version, options).await?)
}

type PlannedFiles = (Vec<(String, usize)>, Vec<RestoreConflict>, String);

fn plan_files(
    ctx: &ServerCtx,
    archive: &StateArchive,
    restore_id: &str,
    skipped_vaults: &BTreeSet<String>,
    skipped_owners: &BTreeSet<(String, String)>,
) -> ApiResult<PlannedFiles> {
    let mut pending = vec![];
    let mut conflicts = vec![];
    let mut signature = Sha256::new();
    for (index, file) in archive.files.iter().enumerate() {
        let root = archive
            .roots
            .iter()
            .find(|r| r.id == file.root)
            .ok_or_else(|| invalid("Unknown file root"))?;
        let relative = format!("{}/{}", files::root_relative(root, restore_id)?, file.path);
        let mut owner_skipped = root.kind == "vault"
            && root
                .owner_id
                .as_ref()
                .is_some_and(|id| skipped_vaults.contains(id));
        let parts: Vec<_> = file.path.split('/').collect();
        let owner = match root.id.as_str() {
            "data-canvas" => Some(("canvas_scenes", parts[0])),
            "data-transcripts" => Some(("sessions", parts[0])),
            "data-product" if parts.len() > 1 => match parts[0] {
                "attachments" => Some(("product_stories", parts[1])),
                "mockup_assist" => Some(("product_attachments", parts[1])),
                _ => None,
            },
            _ => None,
        };
        if let Some((table, id)) = owner {
            owner_skipped |= skipped_owners.contains(&(table.into(), id.into()));
        }
        let exists = files::existing(&ctx.data_dir, &relative)?;
        signature.update(relative.as_bytes());
        signature.update([u8::from(exists), u8::from(owner_skipped)]);
        if exists && root.id == files::DESIGN_BLOBS_ROOT_ID {
            // Content-addressed: an existing blob of that name IS this file.
            continue;
        }
        if exists || owner_skipped {
            conflicts.push(RestoreConflict {
                differences: vec![],
                kind: "file".into(),
                location: format!("{}/{}", file.root, file.path),
                reason: if owner_skipped {
                    "Owning saved record already exists; its assets will be kept"
                } else {
                    "Destination already exists; existing file will be kept"
                }
                .into(),
            });
        } else {
            pending.push((relative, index));
        }
    }
    Ok((pending, conflicts, hex::encode(signature.finalize())))
}
fn preview_token(
    archive: &StateArchive,
    policy: ConflictPolicy,
    rows: &str,
    files: &str,
) -> ApiResult<String> {
    let mut hash = Sha256::new();
    hash_archive(archive, &mut hash)?;
    hash.update(format!("{policy:?}:{rows}:{files}"));
    Ok(hex::encode(hash.finalize()))
}

pub async fn preview_restore(
    ctx: &ServerCtx,
    archive: &StateArchive,
    conflicts: ConflictPolicy,
) -> ApiResult<RestorePreview> {
    let target = version(&mut *ctx.pool.acquire().await.map_err(db_error)?).await?;
    if archive.schema_version < target {
        // An older export must also reconstruct independently. A successful
        // rehearsal never authorizes a live restore.
        recovery::check_rehearsal(archive).await?;
    }
    // IMMEDIATE: the dry run reads, then inserts. A DEFERRED transaction that
    // another connection commits under between the two fails at once with
    // SQLITE_BUSY_SNAPSHOT ("database is locked", code 517) — busy_timeout
    // can't wait that out — which surfaced as a preview that can't restore.
    let mut tx = ctx
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    let tables = validate_archive(&mut tx, archive).await?;
    let restore_id = restore_id(archive)?;
    let applied = apply_rows(&mut tx, &ctx.data_dir, archive, &tables, &restore_id).await;
    let mut preview = RestorePreview {
        preview_token: String::new(),
        can_restore: false,
        record_count: archive.records.values().map(Vec::len).sum(),
        file_count: archive.files.len(),
        table_counts: archive.records.iter().map(|(t, r)| (t.clone(), r.len())).collect(),
        dependencies: recovery::dependencies(&mut tx, archive).await?,
        conflicts: vec![],
        excluded: archive.excluded.clone(),
        reconnect: archive.reconnect.clone(),
        warnings: vec![
            "Existing rows and files are never overwritten. Imported schedules and services stay disabled. Process histories are not resumed.".into(),
            "External repository, connection and provider paths remain references. Reconnect or remap them on this machine.".into(),
            "Archives contain private free-form documents and history. Structured credentials are excluded. Review user-written content before sharing.".into(),
            "Database rows share one snapshot. Files are read individually with change detection. Save edits before exporting for cross-file consistency.".into(),
        ],
    };
    if target > archive.schema_version {
        preview.warnings.push(format!(
            "Isolated rehearsal passed from schema {} to {}. New columns use local defaults.",
            archive.schema_version, target
        ));
    }
    match applied {
        Ok(mut rows) => {
            let (_, file_conflicts, file_signature) = plan_files(
                ctx,
                archive,
                &restore_id,
                &rows.skipped_vaults,
                &rows.skipped_owners,
            )?;
            preview.preview_token =
                preview_token(archive, conflicts, &rows.target_signature, &file_signature)?;
            rows.conflicts.extend(file_conflicts);
            preview.can_restore =
                conflicts == ConflictPolicy::SkipExisting || rows.conflicts.is_empty();
            preview.conflicts = rows.conflicts;
            preview.warnings.extend(rows.warnings);
        }
        Err(error) => preview.warnings.push(error.to_string()),
    }
    tx.rollback().await.map_err(db_error)?;
    Ok(preview)
}

pub async fn restore_snapshot(
    ctx: &ServerCtx,
    archive: &StateArchive,
    options: RestoreOptions,
) -> ApiResult<RestoreResult> {
    // Own the transaction/publication even if the initiating HTTP client disconnects.
    let ctx = ctx.clone();
    let archive = std::sync::Arc::new(archive.clone());
    tokio::spawn(async move { restore_owned(&ctx, archive, options).await })
        .await
        .map_err(|e| internal(&format!("Restore worker: {e}")))?
}
async fn restore_owned(
    ctx: &ServerCtx,
    shared: std::sync::Arc<StateArchive>,
    options: RestoreOptions,
) -> ApiResult<RestoreResult> {
    if !options.confirm || options.preview_token.is_empty() {
        return Err(invalid("Review a preview and confirm before restoring"));
    }
    let archive: &StateArchive = &shared;
    // Decode, write and fsync every archive file into a private stage dir
    // BEFORE the write lock, on the blocking pool (backend-performance-4-01):
    // this is the bulk of a restore's I/O, and under `BEGIN IMMEDIATE` it held
    // every other daemon writer (status transitions, trails, usage) past
    // `busy_timeout`. Files that turn out to be skipped are staged for nothing
    // and dropped with the dir.
    let stage = {
        let data_dir = ctx.data_dir.clone();
        let archive = shared.clone();
        crate::offload::blocking(move || stage_files(&data_dir, &archive)).await?
    };
    // IMMEDIATE for the same reason as the preview: take the write lock (with
    // busy_timeout) before the first read, never upgrade mid-transaction.
    let mut tx = ctx
        .pool
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(db_error)?;
    let tables = validate_archive(&mut tx, archive).await?;
    let id = restore_id(archive)?;
    let rows = apply_rows(&mut tx, &ctx.data_dir, archive, &tables, &id).await?;
    // The existence probes (one openat chain per file) run on the blocking
    // pool, not on the runtime worker that holds the lock.
    let (pending, file_conflicts, file_signature) = {
        let (cx, archive, restore_id) = (ctx.clone(), shared.clone(), id.clone());
        let (vaults, owners) = (rows.skipped_vaults.clone(), rows.skipped_owners.clone());
        crate::offload::blocking(move || plan_files(&cx, &archive, &restore_id, &vaults, &owners))
            .await?
    };
    if preview_token(
        archive,
        options.conflicts,
        &rows.target_signature,
        &file_signature,
    )? != options.preview_token
    {
        return Err(ApiError(Error::Conflict(
            "Restore target changed after preview; preview again".into(),
        )));
    }
    if options.conflicts == ConflictPolicy::Abort
        && (!rows.conflicts.is_empty() || !file_conflicts.is_empty())
    {
        return Err(ApiError(Error::Conflict(
            "Restore has conflicts; choose skip existing or use another profile".into(),
        )));
    }
    let pre_existing_enabled_plugins: BTreeSet<String> = ctx
        .ide
        .plugins
        .reload()
        .into_iter()
        .filter(|p| p.enabled)
        .map(|p| p.slug)
        .collect();
    // Publish from the stage on the blocking pool: a no-replace rename per
    // file (the bytes are already durable), so the lock is held for metadata
    // operations only — no second write, read-back or per-file fsync.
    let published = {
        let (data_dir, archive, policy) = (ctx.data_dir.clone(), shared.clone(), options.conflicts);
        let stage_dir = stage.path().to_path_buf();
        crate::offload::blocking(move || {
            publish_staged(&data_dir, &stage_dir, &archive, &pending, policy)
        })
        .await
    };
    let (published, skipped) = match published {
        Ok((published, skipped)) => (published, skipped + file_conflicts.len()),
        Err((error, published)) => {
            rollback_files(ctx, &published);
            return Err(error);
        }
    };
    if let Err(error) = tx.commit().await {
        rollback_files(ctx, &published);
        return Err(db_error(error));
    }
    // Rebuild derived Vault indexes from the relocated file roots. This never
    // mutates document bytes and makes restored notes immediately discoverable.
    for root in &archive.roots {
        if root.kind == "vault" {
            if let Some(owner) = root.owner_id.as_deref() {
                if let Ok(id) = owner.parse::<i64>() {
                    if !rows.skipped_vaults.contains(owner) {
                        let _ = ctx.vault.scan(id).await;
                    }
                }
            }
        }
    }
    if let Err(e) = ctx.agent_runtime.settle_after_restore().await {
        tracing::warn!("state_archive: runtime settle after restore failed: {e}");
    }
    // A 0.7.9 archive brings back built-in presets with 600 s step budgets.
    if let Err(e) = ctx.flows.normalize_preset_budgets().await {
        tracing::warn!("state_archive: Thread Flow preset budgets after restore: {e}");
    }
    if let Err(e) = ctx.ide.projects.reload_from_db(&ctx.pool).await {
        tracing::warn!("state_archive: failed to reload IDE projects after restore: {e}");
    }
    ctx.ide.environments.reload_from_db(&ctx.pool).await;
    if published
        .iter()
        .any(|(rel, _)| rel == "ide-plugins" || rel.starts_with("ide-plugins/"))
    {
        let mut keep_enabled = pre_existing_enabled_plugins;
        for (rel, _) in &published {
            if let Some(rest) = rel.strip_prefix("ide-plugins/") {
                if let Some(dir_slug) = rest.split('/').next().filter(|s| !s.is_empty()) {
                    keep_enabled.remove(dir_slug);
                }
                if rest.ends_with("/otto-ide-plugin.json") {
                    if let Ok(bytes) = tokio::fs::read(ctx.data_dir.join(rel)).await {
                        if let Ok(doc) = serde_json::from_slice::<Value>(&bytes) {
                            if let Some(slug) = doc.get("slug").and_then(Value::as_str) {
                                keep_enabled.remove(slug);
                            }
                        }
                    }
                }
            }
        }
        if let Err(e) = ctx.ide.plugins.disable_managed_except(&keep_enabled) {
            tracing::error!("state_archive: failed to disable imported IDE plugins: {e}");
            let plugin_files: Published = published
                .iter()
                .filter(|(rel, _)| rel == "ide-plugins" || rel.starts_with("ide-plugins/"))
                .cloned()
                .collect();
            rollback_files(ctx, &plugin_files);
            let _ = ctx.ide.plugins.reload();
            return Err(internal(&format!(
                "Failed to lock imported IDE plugins to disabled state: {e}"
            )));
        }
    } else {
        let _ = ctx.ide.plugins.reload();
    }
    Ok(RestoreResult {
        records_inserted: rows.inserted,
        records_skipped: rows.skipped,
        files_restored: published.len(),
        files_skipped: skipped,
        restore_root: ctx
            .data_dir
            .join("restored")
            .join(id)
            .to_string_lossy()
            .into_owned(),
        reconnect: archive.reconnect.clone(),
    })
}
/// Decode, write and fsync every archive file into a fresh stage dir under
/// `data_dir` (named by its archive index). Runs before the write lock.
fn stage_files(data_dir: &Path, archive: &StateArchive) -> ApiResult<tempfile::TempDir> {
    let stage = tempfile::Builder::new()
        .prefix("otto-restore-")
        .tempdir_in(data_dir)
        .map_err(|e| internal(&format!("Create restore staging directory: {e}")))?;
    for (index, file) in archive.files.iter().enumerate() {
        let bytes = STANDARD
            .decode(&file.content_base64)
            .map_err(|_| invalid("Invalid asset encoding"))?;
        // 0600 like an exclusive publish: the staged file IS what gets
        // renamed into place.
        let mut out = {
            use std::os::unix::fs::OpenOptionsExt;
            std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(stage.path().join(index.to_string()))
        }
        .map_err(|e| internal(&format!("Open staged asset: {e}")))?;
        std::io::Write::write_all(&mut out, &bytes)
            .and_then(|_| out.sync_all())
            .map_err(|e| internal(&format!("Write staged asset: {e}")))?;
    }
    Ok(stage)
}

/// `(relative path, sha256)` of every file a restore has put in place.
type Published = Vec<(String, String)>;

/// Publish every pending staged file into place with a no-replace rename
/// (`renameatx_np(RENAME_EXCL)` / `renameat2(RENAME_NOREPLACE)`): the bytes
/// were written and fsynced before the lock, so this is metadata only. A
/// filesystem without the no-replace rename falls back to an exclusive-create
/// copy ([`files::publish`]). Returns the published `(relative, sha256)` pairs
/// and how many existing destinations were skipped; on failure, the error plus
/// what was already published (the caller rolls those back).
fn publish_staged(
    data_dir: &Path,
    stage: &Path,
    archive: &StateArchive,
    pending: &[(String, usize)],
    policy: ConflictPolicy,
) -> Result<(Published, usize), (ApiError, Published)> {
    let mut published: Published = vec![];
    let mut skipped = 0;
    let stage_fd = match rustix::fs::open(stage, dir_flags(), rustix::fs::Mode::empty()) {
        Ok(fd) => fd,
        Err(error) => return Err((internal(&format!("Open stage dir: {error}")), published)),
    };
    for (relative, index) in pending {
        let name = index.to_string();
        let wrote = match publish_renamed(data_dir, &stage_fd, &name, relative) {
            Ok(Some(done)) => Ok(done),
            Ok(None) => std::fs::read(stage.join(&name))
                .map_err(|e| internal(&format!("Read staged asset: {e}")))
                .and_then(|bytes| files::publish(data_dir, relative, &bytes).map_err(ApiError)),
            Err(error) => Err(error),
        };
        match wrote {
            Ok(true) => published.push((relative.clone(), archive.files[*index].sha256.clone())),
            Ok(false) if policy == ConflictPolicy::SkipExisting => skipped += 1,
            Ok(false) => {
                return Err((
                    ApiError(Error::Conflict(
                        "A destination appeared during restore; preview again".into(),
                    )),
                    published,
                ))
            }
            Err(error) => return Err((error, published)),
        }
    }
    Ok((published, skipped))
}

fn dir_flags() -> rustix::fs::OFlags {
    use rustix::fs::OFlags;
    OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC
}

/// Rename staged `name` to `relative` under `data_dir` without replacing:
/// `Some(true)` published, `Some(false)` the destination exists, `None` the
/// filesystem has no no-replace rename (the caller copies instead). Parents
/// are walked (and created 0700) with no-follow opens, so no symlink in the
/// destination path can redirect the publish — the same discipline as
/// [`files::publish`].
fn publish_renamed(
    data_dir: &Path,
    stage_fd: &rustix::fd::OwnedFd,
    name: &str,
    relative: &str,
) -> ApiResult<Option<bool>> {
    use rustix::fs::{self as rfs, Mode, RenameFlags};
    use rustix::io::Errno;
    let fail = |e: Errno| internal(&format!("Publish asset '{relative}': {e}"));
    let parts = files::relative(relative)?;
    let Some((&leaf, parents)) = parts.split_last() else {
        return Err(invalid("Archive asset path is empty"));
    };
    let mut fd = rfs::open(data_dir, dir_flags(), Mode::empty()).map_err(fail)?;
    for part in parents {
        let child = match rfs::openat(&fd, *part, dir_flags(), Mode::empty()) {
            Ok(child) => child,
            Err(Errno::NOENT) => {
                match rfs::mkdirat(&fd, *part, Mode::from_raw_mode(0o700)) {
                    Ok(()) | Err(Errno::EXIST) => {}
                    Err(e) => return Err(fail(e)),
                }
                rfs::openat(&fd, *part, dir_flags(), Mode::empty()).map_err(fail)?
            }
            Err(e) => return Err(fail(e)),
        };
        fd = child;
    }
    match rfs::renameat_with(stage_fd, name, &fd, leaf, RenameFlags::NOREPLACE) {
        Ok(()) => Ok(Some(true)),
        Err(Errno::EXIST) => Ok(Some(false)),
        Err(Errno::INVAL | Errno::NOTSUP | Errno::NOSYS | Errno::XDEV) => Ok(None),
        Err(e) => Err(fail(e)),
    }
}

/// Remove only unchanged bytes this restore created; never remove modified or
/// replaced user files during rollback. Empty created directories may remain.
fn rollback_files(ctx: &ServerCtx, files: &[(String, String)]) {
    for (relative, hash) in files.iter().rev() {
        let _ = files::remove_matching(&ctx.data_dir, relative, hash);
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "state_archive/restore_tests.rs"]
mod restore_publish_tests;
