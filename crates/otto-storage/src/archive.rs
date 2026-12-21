//! Complete saved-state archives and additive, previewed restore. Database rows
//! remain in one transaction; filesystem publication exclusively creates files.
pub mod files;
pub mod recovery;
use otto_core::Error;
use otto_core::Result as ApiResult;
use otto_state::archive_schema as schema;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{Row, SqliteConnection};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Path, PathBuf},
};

pub use otto_state::archive_schema::{ArchiveRow, MAX_ARCHIVE_BYTES};
pub const MAX_FILE_BYTES: usize = 64 * 1024 * 1024;
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SnapshotOptions {
    #[serde(default)]
    pub portable: bool,
    #[serde(default = "yes")]
    pub include_files: bool,
}
impl Default for SnapshotOptions {
    fn default() -> Self {
        Self {
            portable: false,
            include_files: true,
        }
    }
}
fn yes() -> bool {
    true
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ArchiveRoot {
    pub id: String,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub owner_id: Option<String>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct ArchiveFile {
    pub root: String,
    pub path: String,
    pub sha256: String,
    pub content_base64: String,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct StateArchive {
    pub archive_format: u32,
    pub schema_version: i64,
    pub daemon_version: String,
    pub snapshot_at: String,
    pub records: BTreeMap<String, Vec<ArchiveRow>>,
    pub roots: Vec<ArchiveRoot>,
    pub files: Vec<ArchiveFile>,
    pub excluded: Vec<String>,
    pub reconnect: Vec<String>,
}
#[derive(Clone, Copy, Debug, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ConflictPolicy {
    #[default]
    Abort,
    SkipExisting,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RestoreOptions {
    pub conflicts: ConflictPolicy,
    pub preview_token: String,
    pub confirm: bool,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RestoreConflict {
    pub kind: String,
    pub location: String,
    pub reason: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub differences: Vec<recovery::Difference>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RestorePreview {
    pub preview_token: String,
    pub can_restore: bool,
    pub record_count: usize,
    pub file_count: usize,
    pub table_counts: BTreeMap<String, usize>,
    #[serde(default)]
    pub dependencies: Vec<recovery::Dependency>,
    pub conflicts: Vec<RestoreConflict>,
    pub excluded: Vec<String>,
    pub reconnect: Vec<String>,
    pub warnings: Vec<String>,
}
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct RestoreResult {
    pub records_inserted: usize,
    pub records_skipped: usize,
    pub files_restored: usize,
    pub files_skipped: usize,
    pub restore_root: String,
    pub reconnect: Vec<String>,
}
fn invalid(message: &str) -> Error {
    Error::Invalid(message.into())
}
fn internal(message: &str) -> Error {
    Error::Internal(message.into())
}
fn db_error(error: sqlx::Error) -> Error {
    Error::Internal(format!("Archive database: {error}"))
}
pub fn digest(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}
/// Serialized JSON size of `value`, counted without buffering the bytes.
fn json_len(value: &impl Serialize) -> ApiResult<usize> {
    struct Count(usize);
    impl std::io::Write for Count {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 += buf.len();
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut count = Count(0);
    serde_json::to_writer(&mut count, value).map_err(|e| invalid(&e.to_string()))?;
    Ok(count.0)
}
/// Feed the canonical wire representation into the preview signature in
/// bounded buffers, without retaining a second full encoded archive.
pub fn hash_archive(archive: &StateArchive, hasher: &mut Sha256) -> ApiResult<()> {
    struct HashWriter<'a>(&'a mut Sha256, usize);
    impl std::io::Write for HashWriter<'_> {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.1 += bytes.len();
            if self.1 > MAX_ARCHIVE_BYTES {
                return Err(std::io::Error::other("Archive exceeds 256 MiB"));
            }
            self.0.update(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    use std::io::Write;
    let mut output = std::io::BufWriter::new(HashWriter(hasher, 0));
    serde_json::to_writer(&mut output, archive).map_err(|e| invalid(&e.to_string()))?;
    output.flush().map_err(|e| invalid(&e.to_string()))
}
pub async fn version(conn: &mut SqliteConnection) -> ApiResult<i64> {
    sqlx::query_scalar("SELECT COALESCE(MAX(version),0) FROM _sqlx_migrations WHERE success=1")
        .fetch_one(conn)
        .await
        .map_err(db_error)
}
pub fn restore_id(archive: &StateArchive) -> ApiResult<String> {
    let mut hash = Sha256::new();
    hash_archive(archive, &mut hash)?;
    Ok(hex::encode(hash.finalize())[..24].to_string())
}

async fn snapshot_records(
    pool: &otto_state::DbPool,
    daemon_version: &str,
    options: &SnapshotOptions,
) -> ApiResult<(StateArchive, usize)> {
    // A read-only snapshot: the export never writes, so it must not hold the
    // write lock (or a writer connection) for the whole table walk.
    let mut tx = pool.begin_read().await.map_err(db_error)?;
    let tables = schema::schema(&mut tx).await?;
    let mut excluded=vec![".otto-sync Git snapshot output directories".into(),"Authentication sessions, password hashes, Keychain contents, secret references and active permission bindings/allowlists".into(),"Live processes, sockets, PTY state, external repository working trees and database-engine data".into(),"Derived FTS/Vault indexes, provider catalogs and disposable caches".into(),"External provider transcript directories and workflow/agent worktrees (references retained)".into()];
    if options.portable {
        excluded.push("Canvas session attachments (session histories are not portable)".into());
    }
    let mut reconnect = BTreeSet::new();
    let mut records = BTreeMap::new();
    let mut total = 0;
    for (name, spec) in &tables {
        if schema::excluded_table(name, options.portable) {
            excluded.push(format!("table {name}"));
            continue;
        }
        let mut rows = schema::read_rows(&mut tx, name).await?;
        if name == "settings" {
            rows.retain(|row| {
                !row.get("key")
                    .and_then(Value::as_str)
                    .is_some_and(schema::secret_key)
            });
        }
        for row in &mut rows {
            schema::sanitize_with(
                name,
                spec,
                row,
                &mut reconnect,
                otto_agent_protocol::settle_archived_entity_json,
            );
        }
        total += json_len(&rows)?;
        if total > MAX_ARCHIVE_BYTES {
            return Err(invalid(
                "Saved records exceed 256 MiB; no partial archive was exported",
            ));
        }
        records.insert(name.clone(), rows);
    }
    let schema_version = version(&mut tx).await?;
    tx.commit().await.map_err(db_error)?;
    let archive = StateArchive {
        archive_format: 2,
        schema_version,
        daemon_version: daemon_version.into(),
        snapshot_at: chrono::Utc::now().to_rfc3339(),
        records,
        roots: vec![],
        files: vec![],
        excluded,
        reconnect: reconnect.into_iter().collect(),
    };
    Ok((archive, total))
}

pub async fn build_snapshot_parts(
    pool: &otto_state::DbPool,
    data_dir: &std::path::Path,
    daemon_version: &str,
    options: SnapshotOptions,
) -> ApiResult<StateArchive> {
    let (mut archive, total) = snapshot_records(pool, daemon_version, &options).await?;
    let data_dir = data_dir.to_path_buf();
    crate::blocking(move || {
        let mut assets = vec![];
        assemble(&mut archive, &data_dir, &options, total, &mut assets)?;
        archive.files = assets;
        check_size(json_len(&archive)?)?;
        Ok(archive)
    })
    .await?
}

fn check_size(bytes: usize) -> ApiResult<()> {
    if bytes > MAX_ARCHIVE_BYTES {
        return Err(invalid(
            "Archive exceeds 256 MiB. Try the records-only export.",
        ));
    }
    Ok(())
}

/// An unnamed file keeps partial exports private and lets us fail cleanly
/// before returning headers. Only one encoded asset lives in memory at once.
pub async fn download_snapshot(
    pool: &otto_state::DbPool,
    data_dir: &Path,
    daemon_version: &str,
    include_files: bool,
) -> ApiResult<(std::fs::File, u64)> {
    use std::io::{BufWriter, Seek, Write};
    use std::sync::{Arc, Weak};

    struct Download {
        writer: BufWriter<std::fs::File>,
        active: Weak<()>,
        started: bool,
    }
    fn failure(error: impl std::fmt::Display) -> Error {
        internal(&format!("Temporary archive download: {error}"))
    }
    impl files::FileSink for Download {
        fn emit(&mut self, file: ArchiveFile) -> ApiResult<()> {
            if self.active.upgrade().is_none() {
                return Err(invalid("Canceled archive download"));
            }
            if self.started {
                self.writer.write_all(b",").map_err(failure)?;
            }
            self.started = true;
            serde_json::to_writer(&mut self.writer, &file).map_err(failure)
        }
    }
    let options = SnapshotOptions {
        include_files,
        portable: false,
    };
    let (mut archive, total) = snapshot_records(pool, daemon_version, &options).await?;
    let data_dir = data_dir.to_path_buf();
    let guard = Arc::new(());
    let active = Arc::downgrade(&guard);
    crate::blocking(move || {
        let writer = BufWriter::with_capacity(128 * 1024, tempfile::tempfile().map_err(failure)?);
        let mut download = Download {
            writer,
            active,
            started: false,
        };
        download
            .writer
            .write_all(br#"{"files":["#)
            .map_err(failure)?;
        assemble(&mut archive, &data_dir, &options, total, &mut download)?;
        let mut writer = download.writer;
        writer.write_all(b"]").map_err(failure)?;
        // Named fields follow the array, whose walk also determined roots
        // and exclusions. A new required field must be included here too.
        macro_rules! field {
            ($key:ident) => {{
                writer
                    .write_all(concat!(",\"", stringify!($key), "\":").as_bytes())
                    .map_err(failure)?;
                serde_json::to_writer(&mut writer, &archive.$key).map_err(failure)?;
            }};
        }
        field!(archive_format);
        field!(schema_version);
        field!(daemon_version);
        field!(snapshot_at);
        field!(records);
        field!(roots);
        field!(excluded);
        field!(reconnect);
        writer.write_all(b"}").map_err(failure)?;
        let mut file = writer.into_inner().map_err(failure)?;
        let bytes = file.stream_position().map_err(failure)?;
        check_size(bytes as usize)?;
        file.rewind().map_err(failure)?;
        Ok((file, bytes))
    })
    .await?
}

fn sources(
    archive: &StateArchive,
    data_dir: &Path,
    options: &SnapshotOptions,
) -> ApiResult<Vec<(ArchiveRoot, PathBuf)>> {
    let mut sources = Vec::new();
    for directory in files::DATA_ROOTS {
        if options.portable
            && !matches!(*directory, "library" | "canvas" | "product" | "ide-plugins")
        {
            continue;
        }
        let path = data_dir.join(directory);
        if path.exists() {
            sources.push((
                ArchiveRoot {
                    id: format!("data-{directory}"),
                    kind: "data".into(),
                    owner_id: Some((*directory).into()),
                },
                path,
            ));
        }
    }
    for row in archive.records.get("vaults").into_iter().flatten() {
        let id = row
            .get("id")
            .and_then(Value::as_i64)
            .ok_or_else(|| invalid("Invalid saved vault id"))?;
        let path = row
            .get("root_path")
            .and_then(Value::as_str)
            .ok_or_else(|| invalid("Invalid saved vault path"))?;
        // Missing registered roots are an explicit error, never a silently partial backup.
        sources.push((
            ArchiveRoot {
                id: format!("vault-{id}"),
                kind: "vault".into(),
                owner_id: Some(id.to_string()),
            },
            PathBuf::from(path),
        ));
    }
    Ok(sources)
}

/// Attach the file roots to the table snapshot and size-check the result.
/// Blocking (filesystem walk + serialization); callers run it on the
/// blocking pool.
fn assemble(
    archive: &mut StateArchive,
    data_dir: &std::path::Path,
    options: &SnapshotOptions,
    mut total: usize,
    output: &mut impl files::FileSink,
) -> ApiResult<()> {
    if options.include_files {
        for (root, path) in sources(archive, data_dir, options)? {
            files::source_files(&root, &path, output, &mut archive.excluded, &mut total)?;
            archive.roots.push(root);
        }
        // Design Hall blobs the saved design rows reference go LAST and
        // best-effort: what doesn't fit the remaining budget is skipped with a
        // note (never a failed export, never at another root's expense).
        let design_blobs = files::design_blob_refs(&archive.records);
        if files::design_blob_files(
            data_dir,
            &design_blobs,
            output,
            &mut archive.excluded,
            &mut total,
        )? > 0
        {
            archive.roots.push(files::design_blobs_root());
        }
    } else {
        archive
            .excluded
            .push("File assets excluded by export selection".into());
    }
    if options.portable {
        archive
            .excluded
            .push("Portable selection excludes runtime history asset directories".into());
    }
    archive.excluded.sort();
    archive.excluded.dedup();
    Ok(())
}

pub async fn validate_archive(
    conn: &mut SqliteConnection,
    archive: &StateArchive,
) -> ApiResult<BTreeMap<String, schema::TableSpec>> {
    if json_len(archive)? > MAX_ARCHIVE_BYTES {
        return Err(invalid("Archive exceeds 256 MiB"));
    }
    if archive.archive_format != 2 {
        return Err(invalid("Expected archive_format 2"));
    }
    let target = version(conn).await?;
    if archive.schema_version > target
        || (archive.schema_version < target
            && !otto_state::migrator()
                .iter()
                .any(|m| m.version == archive.schema_version))
    {
        return Err(invalid("Archive schema version differs from this daemon; restore using the matching Otto version"));
    }
    let tables = schema::schema(conn).await?;
    for (name, rows) in &archive.records {
        let spec = tables
            .get(name)
            .ok_or_else(|| invalid(&format!("Unknown archive table {name}")))?;
        if schema::excluded_table(name, false) {
            return Err(invalid(&format!(
                "Excluded runtime/credential table {name} cannot be imported"
            )));
        }
        if rows.iter().any(|row| {
            row.is_empty()
                || spec
                    .columns
                    .iter()
                    .filter(|c| c.pk > 0)
                    .any(|c| row.get(&c.name).is_none_or(Value::is_null))
                || row
                    .keys()
                    .any(|k| !spec.columns.iter().any(|c| &c.name == k))
        }) {
            return Err(invalid(&format!("Invalid columns for table {name}")));
        }
    }
    files::validate_files(archive)?;
    for root in &archive.roots {
        if root.kind == "vault"
            && !archive
                .records
                .get("vaults")
                .into_iter()
                .flatten()
                .any(|r| {
                    r.get("id").and_then(Value::as_i64).map(|id| id.to_string()) == root.owner_id
                })
        {
            return Err(invalid("Vault asset root has no owning saved vault record"));
        }
    }
    Ok(tables)
}
fn row_key(row: &ArchiveRow, spec: &schema::TableSpec) -> String {
    let mut keys: Vec<_> = spec.columns.iter().filter(|c| c.pk > 0).collect();
    keys.sort_by_key(|c| c.pk);
    if keys.is_empty() {
        digest(serde_json::to_string(row).unwrap_or_default().as_bytes())
    } else {
        keys.iter()
            .map(|c| format!("{}={}", c.name, row.get(&c.name).unwrap_or(&Value::Null)))
            .collect::<Vec<_>>()
            .join(",")
    }
}
fn remap_value(value: &mut Value, users: &BTreeMap<String, String>) {
    match value {
        Value::String(s) => {
            if let Some(id) = users.get(s) {
                *s = id.clone();
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|v| remap_value(v, users)),
        Value::Object(m) => m.values_mut().for_each(|v| remap_value(v, users)),
        _ => {}
    }
}

pub struct Applied {
    pub inserted: usize,
    pub skipped: usize,
    pub conflicts: Vec<RestoreConflict>,
    pub skipped_vaults: BTreeSet<String>,
    pub skipped_owners: BTreeSet<(String, String)>,
    pub target_signature: String,
    pub warnings: Vec<String>,
}
pub async fn apply_rows(
    conn: &mut SqliteConnection,
    data_dir: &std::path::Path,
    archive: &StateArchive,
    tables: &BTreeMap<String, schema::TableSpec>,
    restore_id: &str,
) -> ApiResult<Applied> {
    let mut signature = Sha256::new();
    let mut mapped_users = BTreeMap::new();
    let mut warnings = vec![];
    let users = schema::read_rows(conn, "users").await?;
    for imported in archive.records.get("users").into_iter().flatten() {
        if let Some(existing) = users
            .iter()
            .find(|u| u.get("username") == imported.get("username"))
        {
            if let (Some(from), Some(to)) = (
                imported.get("id").and_then(Value::as_str),
                existing.get("id").and_then(Value::as_str),
            ) {
                if from != to {
                    mapped_users.insert(from.into(), to.into());
                    warnings.push(format!("User {} maps to the existing local identity; existing credentials and permissions remain unchanged",imported.get("username").unwrap_or(&Value::Null)));
                }
            }
        }
    }
    signature.update(version(conn).await?.to_le_bytes());
    signature.update(serde_json::to_vec(&mapped_users).map_err(|e| invalid(&e.to_string()))?);
    let mut result = Applied {
        inserted: 0,
        skipped: 0,
        conflicts: vec![],
        skipped_vaults: BTreeSet::new(),
        skipped_owners: BTreeSet::new(),
        target_signature: String::new(),
        warnings,
    };
    sqlx::query("PRAGMA defer_foreign_keys=ON")
        .execute(&mut *conn)
        .await
        .map_err(db_error)?;
    // The archive's default MCP profile, applied once every row is in.
    let mut default_profile: Option<&str> = None;
    // FK constraints are deferred, so cycles and table ordering do not force a partial restore.
    for (table, rows) in &archive.records {
        let spec = &tables[table];
        for original in rows {
            let mut row = original.clone();
            // An older or edited export can omit enabled. Include that column
            // before sanitization so a DEFAULT 1 never starts imported jobs.
            if matches!(
                table.as_str(),
                "scheduled_tasks"
                    | "personal_agent_schedules"
                    | "workflow_triggers"
                    | "swarm_channel_triggers"
                    | "mcp_auto_approve_rules"
            ) && spec.columns.iter().any(|column| column.name == "enabled")
            {
                row.insert("enabled".into(), json!(0));
            }
            if table == "users"
                && row
                    .get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| mapped_users.contains_key(id))
            {
                result.skipped += 1;
                continue;
            }
            if table == "settings"
                && row
                    .get("key")
                    .and_then(Value::as_str)
                    .is_some_and(schema::secret_key)
            {
                result.skipped += 1;
                continue;
            }
            if table == "mcp_profiles" && schema::truthy(original, "is_default") {
                default_profile = original.get("id").and_then(Value::as_str);
            }
            if let schema::ProfileRestore::MergedBuiltin =
                schema::restore_seeded_builtin(conn, table, &mut row).await?
            {
                signature.update(table.as_bytes());
                signature.update(row_key(&row, spec).as_bytes());
                continue;
            }
            let mut reconnect = BTreeSet::new();
            schema::sanitize_with(
                table,
                spec,
                &mut row,
                &mut reconnect,
                otto_agent_protocol::settle_archived_entity_json,
            );
            for (column, value) in &mut row {
                if spec.user_columns.contains(column)
                    || matches!(
                        column.as_str(),
                        "user_id"
                            | "created_by"
                            | "author_id"
                            | "actor_id"
                            | "actor_user_id"
                            | "effective_user_id"
                            | "real_author_id"
                            | "owner_id"
                            | "owner_user_id"
                            | "approved_by"
                            | "decided_by"
                            | "requested_by"
                            | "executor_id"
                            | "human_rater"
                            | "promoted_by"
                            | "waived_by"
                            | "started_by_id"
                            | "caller_user_id"
                            | "real_actor_id"
                            | "imported_by"
                    )
                {
                    remap_value(value, &mapped_users);
                }
                if let Value::String(text) = value {
                    if text.starts_with('/') {
                        for root in archive.roots.iter().filter(|r| r.kind == "data") {
                            if let Some(directory) = root.owner_id.as_deref() {
                                let marker = format!("/{directory}/");
                                if let Some((_, path)) = text.rsplit_once(&marker) {
                                    if archive
                                        .files
                                        .iter()
                                        .any(|f| f.root == root.id && f.path == path)
                                    {
                                        *text = data_dir
                                            .join(directory)
                                            .join(path)
                                            .to_string_lossy()
                                            .into_owned();
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
                // Rewrite absolute references to the old managed root only when
                // an exported root supplies the actual file. External repos stay references.
                if column == "root_path" && table == "vaults" {
                    let id = original
                        .get("id")
                        .and_then(Value::as_i64)
                        .ok_or_else(|| invalid("Invalid vault id"))?;
                    let root = archive.roots.iter().find(|r| r.id == format!("vault-{id}"));
                    if let Some(root) = root {
                        *value = json!(data_dir
                            .join(files::root_relative(root, restore_id)?)
                            .to_string_lossy());
                    }
                }
            }
            let inserted = schema::insert_row(conn, table, spec, &row).await?;
            signature.update(table.as_bytes());
            signature.update(row_key(&row, spec).as_bytes());
            signature.update([u8::from(inserted)]);
            if inserted {
                result.inserted += 1;
            } else {
                if let Some(id) = original.get("id").and_then(Value::as_str) {
                    result.skipped_owners.insert((table.clone(), id.into()));
                }
                result.skipped += 1;
                let differences = if result.conflicts.len() < 100 {
                    recovery::compare(conn, table, &row, spec).await?
                } else {
                    vec![]
                };
                // Invalidate the reviewed plan if the local display values
                // changed, even when the key still conflicts.
                signature
                    .update(serde_json::to_vec(&differences).map_err(|e| invalid(&e.to_string()))?);
                result.conflicts.push(RestoreConflict {
                    differences,
                    kind: "record".into(),
                    location: format!("{table}/{}", row_key(&row, spec)),
                    reason: "Existing primary or unique key; existing record will be kept".into(),
                });
                if table == "vaults" {
                    if let Some(id) = original.get("id").and_then(Value::as_i64) {
                        result.skipped_vaults.insert(id.to_string());
                    }
                }
            }
        }
    }
    if let Some(id) = default_profile {
        schema::restore_default_profile(conn, id).await?;
    }
    let broken = sqlx::query("PRAGMA foreign_key_check")
        .fetch_all(&mut *conn)
        .await
        .map_err(db_error)?;
    if !broken.is_empty() {
        let mut names = BTreeSet::new();
        for failure in broken.iter().take(30) {
            names.insert(recovery::missing_parent(conn, failure, tables).await?);
        }
        return Err(invalid(&format!("Restore would leave missing references in: {}. Include the related saved records or restore into a compatible profile.",names.into_iter().collect::<Vec<_>>().join(", "))));
    }
    result.target_signature = hex::encode(signature.finalize());
    Ok(result)
}
