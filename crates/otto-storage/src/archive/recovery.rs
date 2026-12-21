//! Offline archive checks. No ServerCtx is constructed for the rehearsal:
//! only schema migrations, inert row inserts and a private temporary tree.
use super::*;
use base64::{engine::general_purpose::STANDARD, Engine};
use sqlx::Connection;

#[derive(Default, Serialize)]
pub struct Estimate {
    files: usize,
    estimated_bytes: usize,
    oversized: Vec<(String, usize)>,
    sensitive_documents: Vec<String>,
    sensitive_count: usize,
    referenced_design_blobs: usize,
}

impl Estimate {
    pub(super) fn add(&mut self, root: &str, path: &str, size: usize) {
        self.files += 1;
        self.estimated_bytes = self
            .estimated_bytes
            .saturating_add(size.div_ceil(3) * 4 + root.len() + path.len() + 128);
        if size > MAX_FILE_BYTES {
            self.oversized.push((format!("{root}/{path}"), size));
        }
        if root.starts_with("vault-")
            || matches!(
                root,
                "data-transcripts"
                    | "data-scheduled"
                    | "data-personal"
                    | "data-workflow-context"
                    | "data-insights"
                    | "data-product"
            )
            || matches!(
                path.rsplit('.')
                    .next()
                    .map(str::to_ascii_lowercase)
                    .as_deref(),
                Some("md" | "txt" | "json" | "jsonl" | "log")
            )
        {
            self.sensitive_count += 1;
            if self.sensitive_documents.len() < 100 {
                self.sensitive_documents.push(format!("{root}/{path}"));
            }
        }
    }
}

pub async fn estimate(
    pool: &otto_state::DbPool,
    dir: PathBuf,
    version: &str,
) -> ApiResult<Estimate> {
    let archive = build_snapshot_parts(
        pool,
        &dir,
        version,
        SnapshotOptions {
            include_files: false,
            portable: false,
        },
    )
    .await?;
    crate::blocking(move || {
        let mut est = Estimate {
            estimated_bytes: json_len(&archive)?,
            referenced_design_blobs: files::design_blob_refs(&archive.records).len(),
            ..Default::default()
        };
        for (root, path) in sources(&archive, &dir, &SnapshotOptions::default())? {
            files::inspect(&root, &path, &mut est)?;
        }
        Ok(est)
    })
    .await?
}

#[derive(Serialize)]
pub struct Rehearsal {
    source_schema: i64,
    target_schema: i64,
    inserted: usize,
    skipped: usize,
    verified_files: usize,
    disabled_schedules: i64,
    reconnect: Vec<String>,
    missing_blobs: usize,
}

pub async fn rehearse(archive: StateArchive) -> ApiResult<Rehearsal> {
    check_rehearsal(&archive).await
}

pub async fn check_rehearsal(archive: &StateArchive) -> ApiResult<Rehearsal> {
    let mut db = SqliteConnection::connect("sqlite::memory:")
        .await
        .map_err(db_error)?;
    otto_state::migrator()
        .run_direct(None, &mut db, false)
        .await
        .map_err(|e| internal(&format!("Rehearsal schema: {e}")))?;
    let mut tx = db.begin().await.map_err(db_error)?;
    let tables = validate_archive(&mut tx, archive).await?;
    let target_schema = version(&mut tx).await?;
    let temp = tempfile::Builder::new()
        .prefix("otto-rehearsal-")
        .tempdir()
        .map_err(|e| internal(&e.to_string()))?;
    let id = restore_id(archive)?;
    let rows = apply_rows(&mut tx, temp.path(), archive, &tables, &id).await?;
    let (disabled_schedules, enabled): (i64, i64) =
        sqlx::query_as("SELECT count(*),COALESCE(sum(enabled<>0),0) FROM scheduled_tasks")
            .fetch_one(&mut *tx)
            .await
            .map_err(db_error)?;
    if enabled != 0 {
        return Err(invalid(
            "A scheduled task is still active. Restore stopped.",
        ));
    }
    tx.commit().await.map_err(db_error)?;
    let mut missing = files::design_blob_refs(&archive.records);
    for file in &archive.files {
        let root = archive
            .roots
            .iter()
            .find(|r| r.id == file.root)
            .ok_or_else(|| invalid("Missing rehearsal root"))?;
        let rel = format!("{}/{}", files::root_relative(root, &id)?, file.path);
        if file.root == files::DESIGN_BLOBS_ROOT_ID {
            missing.remove(&file.path);
        }
        // Only a single file crosses the blocking boundary at once. The temp
        // tree is never handed to the daemon or an indexer.
        let (base, file) = (temp.path().to_owned(), file.clone());
        crate::blocking(move || {
            let bytes = STANDARD
                .decode(&file.content_base64)
                .map_err(|_| invalid("Invalid asset encoding"))?;
            if !files::publish(&base, &rel, &bytes)? {
                return Err(invalid("A rehearsal destination already exists"));
            }
            drop(bytes);
            let data = std::fs::read(base.join(&rel)).map_err(|e| internal(&e.to_string()))?;
            if digest(&data) != file.sha256 {
                return Err(invalid("Rehearsal file read-back failed"));
            }
            Ok(())
        })
        .await??;
    }
    Ok(Rehearsal {
        source_schema: archive.schema_version,
        target_schema,
        inserted: rows.inserted,
        skipped: rows.skipped,
        verified_files: archive.files.len(),
        disabled_schedules,
        reconnect: archive.reconnect.clone(),
        missing_blobs: missing.len(),
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Difference {
    field: String,
    local: String,
    incoming: String,
}

/// Only compare a short allow-list of display fields. Never fetch keys,
/// bodies, scripts, environment variables or arbitrary settings for a diff.
pub(super) async fn compare(
    conn: &mut SqliteConnection,
    table: &str,
    row: &ArchiveRow,
    spec: &schema::TableSpec,
) -> ApiResult<Vec<Difference>> {
    if !spec.columns.iter().any(|c| c.name == "id" && c.pk == 1)
        || spec.columns.iter().any(|c| c.pk > 1)
    {
        return Ok(vec![]);
    }
    let Some(id) = row.get("id").and_then(Value::as_str) else {
        return Ok(vec![]);
    };
    let fields: Vec<_> = [
        "name",
        "title",
        "status",
        "kind",
        "provider",
        "updated_at",
        "created_at",
        "enabled",
    ]
    .into_iter()
    .filter(|key| row.contains_key(*key))
    .collect();
    if fields.is_empty() {
        return Ok(vec![]);
    }
    let select = fields
        .iter()
        .map(|key| format!("substr(CAST({} AS TEXT),1,160)", schema::quoted(key)))
        .collect::<Vec<_>>()
        .join(",");
    let sql = format!("SELECT {select} FROM {} WHERE id=?", schema::quoted(table));
    let Some(local) = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_optional(conn)
        .await
        .map_err(db_error)?
    else {
        return Ok(vec![]);
    };
    let mut diff = vec![];
    for (i, key) in fields.iter().enumerate() {
        let local = local.get::<Option<String>, _>(i).unwrap_or_default();
        let incoming = match &row[*key] {
            Value::Null => String::new(),
            Value::String(s) => s.chars().take(160).collect(),
            v => v.to_string().chars().take(160).collect(),
        };
        if local != incoming {
            let scrub = |s: String| {
                otto_core::redact::redact_json(&json!(s))
                    .value
                    .as_str()
                    .unwrap_or_default()
                    .to_owned()
            };
            diff.push(Difference {
                field: key.to_string(),
                local: scrub(local),
                incoming: scrub(incoming),
            });
        }
    }
    Ok(diff)
}

/// Derive links from the installed migration set. Composite references are
/// one edge and an archive cannot inject its own relationships.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Dependency {
    child: String,
    parent: String,
    keys: Vec<(String, String)>,
}

pub async fn dependencies(
    conn: &mut SqliteConnection,
    archive: &StateArchive,
) -> ApiResult<Vec<Dependency>> {
    let mut links = BTreeMap::new();
    let rows = sqlx::query(
        r#"SELECT s.name, f.id, f."table", f."from", COALESCE(f."to",'id')
         FROM sqlite_schema AS s JOIN pragma_foreign_key_list(s.name) AS f
         WHERE s.type='table' ORDER BY s.name,f.id,f.seq"#,
    )
    .fetch_all(conn)
    .await
    .map_err(db_error)?;
    for row in rows {
        let child: String = row.get(0);
        let parent: String = row.get(2);
        let from: String = row.get(3);
        let to: String = row.get(4);
        if archive.records.get(&child).is_none_or(Vec::is_empty)
            || archive.records.get(&parent).is_none_or(Vec::is_empty)
        {
            continue;
        }
        links
            .entry((child.clone(), row.get::<i64, _>(1)))
            .or_insert_with(|| Dependency {
                child,
                parent,
                keys: vec![],
            })
            .keys
            .push((from, to));
    }
    Ok(links.into_values().collect())
}

/// PRAGMA foreign_key_check reports internal rowids. Resolve ordinary
/// identifier references to a readable key, never arbitrary data columns.
pub(super) async fn missing_parent(
    conn: &mut SqliteConnection,
    failure: &sqlx::sqlite::SqliteRow,
    tables: &BTreeMap<String, schema::TableSpec>,
) -> ApiResult<String> {
    let child: String = failure.get("table");
    let parent: String = failure.get("parent");
    let row: Option<i64> = failure.get("rowid");
    let fallback = format!(
        "{child} row {} needs {parent}",
        row.map_or_else(|| "—".into(), |n| n.to_string())
    );
    let Some(row) = row else { return Ok(fallback) };
    let Some(table) = tables.get(&child) else {
        return Ok(fallback);
    };
    // Some user references (created_by, owner, ...) lack the usual
    // _id suffix. Trust the declared parent identifier in those cases.
    let column: Option<String> = sqlx::query_scalar(
        r#"SELECT "from" FROM pragma_foreign_key_list(?)
            WHERE id=? AND seq=0 AND ("to"='id' OR substr("from",-3)='_id')"#,
    )
    .bind(&child)
    .bind(failure.get::<i64, _>("fkid"))
    .fetch_optional(&mut *conn)
    .await
    .map_err(db_error)?;
    let Some(column) = column.filter(|c| !schema::secret_key(c)) else {
        return Ok(fallback);
    };
    let id = if table.columns.iter().any(|c| c.name == "id" && c.pk == 1) {
        "id"
    } else {
        "rowid"
    };
    let query=format!("SELECT substr(CAST({id} AS TEXT),1,80),substr(CAST({} AS TEXT),1,80) FROM {} WHERE rowid=?",schema::quoted(&column),schema::quoted(&child));
    let keys: Option<(String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(query))
        .bind(row)
        .fetch_optional(conn)
        .await
        .map_err(db_error)?;
    Ok(keys.map_or(fallback, |(key, value)| {
        format!("{child}/{key} needs {parent}/{value} ({column})")
    }))
}

/// Look up references from the local database only. A supplied archive
/// cannot choose a Keychain item or obtain the value or reference.
pub async fn verify_bindings(
    pool: &otto_state::DbPool,
    secrets: &std::sync::Arc<dyn otto_core::secrets::SecretStore>,
    ids: &[String],
) -> ApiResult<Vec<String>> {
    if ids.len() > 100 {
        return Err(invalid("Check at most 100 credentials at a time"));
    }
    let mut verified = vec![];
    for key in ids {
        let Some((kind, id)) = key.split_once('/') else {
            continue;
        };
        let query = match kind {
            "connections" => "SELECT secret_ref FROM connections WHERE id=?",
            "git_accounts" => "SELECT token_ref FROM git_accounts WHERE id=?",
            "issue_accounts" => "SELECT token_ref FROM issue_accounts WHERE id=?",
            "aws_accounts" => "SELECT secret_ref FROM aws_accounts WHERE id=?",
            "web_logins" => "SELECT secret_ref FROM web_logins WHERE id=?",
            "jenkins_controllers" => "SELECT secret_ref FROM jenkins_controllers WHERE id=?",
            "argocd_connections" => "SELECT secret_ref FROM argocd_connections WHERE id=?",
            "security_auth_profiles" => "SELECT secret_ref FROM security_auth_profiles WHERE id=?",
            "mcp_servers" => "SELECT secret_ref FROM mcp_servers WHERE id=?",
            _ => continue,
        };
        let reference: Option<String> = sqlx::query_scalar::<_, Option<String>>(query)
            .bind(id)
            .fetch_optional(pool)
            .await
            .map_err(db_error)?
            .flatten();
        if let Some(reference) = reference.filter(|s| !s.is_empty()) {
            if otto_core::secrets::get_async(secrets, &reference)
                .await?
                .is_some_and(|s| !s.trim().is_empty())
            {
                verified.push(key.clone());
            }
        }
    }
    Ok(verified)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn missing_parent_resolves_created_by_and_keeps_secret_columns_private() {
        let mut db = SqliteConnection::connect("sqlite::memory:").await.unwrap();
        sqlx::query("CREATE TABLE users (id TEXT PRIMARY KEY)")
            .execute(&mut db)
            .await
            .unwrap();
        sqlx::query("CREATE TABLE notes (id TEXT PRIMARY KEY, created_by TEXT REFERENCES users(id), token_ref TEXT REFERENCES users(id))")
            .execute(&mut db).await.unwrap();
        let tables = schema::schema(&mut db).await.unwrap();
        let mut tx = db.begin().await.unwrap();
        sqlx::query("PRAGMA defer_foreign_keys=ON")
            .execute(&mut *tx)
            .await
            .unwrap();
        sqlx::query("INSERT INTO notes VALUES ('draft','absent','private-reference')")
            .execute(&mut *tx)
            .await
            .unwrap();
        let rows = sqlx::query("PRAGMA foreign_key_check")
            .fetch_all(&mut *tx)
            .await
            .unwrap();
        let mut messages = Vec::new();
        for row in &rows {
            messages.push(missing_parent(&mut tx, row, &tables).await.unwrap());
        }
        assert_eq!(messages.len(), 2);
        assert!(messages
            .iter()
            .any(|m| m == "notes/draft needs users/absent (created_by)"));
        assert!(messages.iter().all(|m| !m.contains("private-reference")));
        tx.rollback().await.unwrap();
    }

    #[tokio::test]
    async fn rehearse_v084_without_publishing_or_starting_a_schedule() {
        let live = tempfile::tempdir().unwrap();
        let pool = otto_state::db::test_pool().await;
        // v0.8.4 shipped through migration 310. Use all actual columns and
        // defaults from its schema rather than guessing the older row shape.
        let mut old = SqliteConnection::connect("sqlite::memory:").await.unwrap();
        otto_state::migrator()
            .run_direct(Some(310), &mut old, false)
            .await
            .unwrap();
        assert_eq!(version(&mut old).await.unwrap(), 310);
        sqlx::query("INSERT INTO workspaces(id,root_path,name,created_at) VALUES('test','/Users/alex/example','example','now')")
            .execute(&mut old).await.unwrap();
        sqlx::query("INSERT INTO scheduled_tasks(id,workspace_id,enabled,name,created_at,updated_at) VALUES('task','test',1,'disabled after restore','now','now')")
            .execute(&mut old).await.unwrap();
        let bytes = b"# Only in the temporary restore";
        let archive = StateArchive {
            archive_format: 2,
            schema_version: 310,
            daemon_version: "0.8.4".into(),
            snapshot_at: "2026-01-01T00:00:00Z".into(),
            records: BTreeMap::from([
                (
                    "workspaces".into(),
                    schema::read_rows(&mut old, "workspaces").await.unwrap(),
                ),
                (
                    "scheduled_tasks".into(),
                    schema::read_rows(&mut old, "scheduled_tasks")
                        .await
                        .unwrap(),
                ),
            ]),
            roots: vec![ArchiveRoot {
                id: "data-library".into(),
                kind: "data".into(),
                owner_id: Some("library".into()),
            }],
            files: vec![ArchiveFile {
                root: "data-library".into(),
                path: "note.md".into(),
                sha256: digest(bytes),
                content_base64: STANDARD.encode(bytes),
            }],
            excluded: vec![],
            reconnect: vec!["connections/\"db\": reconnect credentials".into()],
        };
        let result = check_rehearsal(&archive).await.unwrap();
        assert_eq!(result.inserted, 2);
        assert_eq!(result.verified_files, 1);
        assert_eq!(result.disabled_schedules, 1);
        assert_eq!(result.reconnect.len(), 1);
        assert!(result.target_schema > result.source_schema);
        let mut broken = archive.clone();
        broken.files[0].sha256 = digest(b"damaged");
        assert!(check_rehearsal(&broken).await.is_err());
        let mut missing = archive.clone();
        missing.records.remove("workspaces");
        let error = check_rehearsal(&missing).await.err().unwrap().to_string();
        assert!(
            error.contains("scheduled_tasks/task") && error.contains("workspaces/test"),
            "{error}"
        );
        // A preview into a second database must still be explicitly accepted.
        let mut tx = pool.begin().await.unwrap();
        let tables = validate_archive(&mut tx, &archive).await.unwrap();
        let links = dependencies(&mut tx, &archive).await.unwrap();
        assert!(links.iter().any(|link| link.child == "scheduled_tasks"
            && link.parent == "workspaces"
            && link.keys[0].0 == "workspace_id"));
        let plan = apply_rows(&mut tx, live.path(), &archive, &tables, "preview")
            .await
            .unwrap();
        assert_eq!(plan.inserted, 2);
        tx.rollback().await.unwrap();
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM workspaces WHERE id='test'")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(count, 0);
        assert!(!live.path().join("library/note.md").exists());
    }

    #[tokio::test]
    async fn inventory_finds_sparse_oversized_documents_before_export() {
        let live = tempfile::tempdir().unwrap();
        let library = live.path().join("library");
        std::fs::create_dir(&library).unwrap();
        let too_large = library.join("history.MD");
        std::fs::File::create(&too_large)
            .unwrap()
            .set_len(MAX_FILE_BYTES as u64 + 1)
            .unwrap();
        std::fs::write(library.join(".env"), b"omitted").unwrap();
        let pool = otto_state::db::test_pool().await;
        let result = estimate(&pool, live.path().into(), "test").await.unwrap();
        assert_eq!(result.files, 1);
        assert_eq!(
            result.oversized,
            vec![("data-library/history.MD".to_owned(), MAX_FILE_BYTES + 1)]
        );
        assert_eq!(result.sensitive_count, 1);
        assert!(
            build_snapshot_parts(&pool, live.path(), "test", SnapshotOptions::default())
                .await
                .is_err()
        );
        assert_eq!(
            std::fs::metadata(too_large).unwrap().len(),
            MAX_FILE_BYTES as u64 + 1
        );
        assert_eq!(std::fs::read(library.join(".env")).unwrap(), b"omitted");
    }

    #[tokio::test]
    async fn streamed_files_roundtrip_and_records_only_omits_all_files() {
        let live = tempfile::tempdir().unwrap();
        let library = live.path().join("library");
        std::fs::create_dir(&library).unwrap();
        std::fs::write(library.join("report.md"), b"report").unwrap();
        std::fs::write(library.join("draft.md"), b"draft").unwrap();
        std::fs::write(library.join(".env"), b"untouched").unwrap();
        let pool = otto_state::db::test_pool().await;
        for include in [true, false] {
            let (file, size) = download_snapshot(&pool, live.path(), "test", include)
                .await
                .unwrap();
            assert_eq!(file.metadata().unwrap().len(), size);
            let archive: StateArchive =
                serde_json::from_reader(std::io::BufReader::new(file)).unwrap();
            files::validate_files(&archive).unwrap();
            assert_eq!(archive.files.len(), if include { 2 } else { 0 });
            if include {
                assert_eq!(archive.files[0].sha256, digest(b"draft"));
                assert_eq!(archive.files[1].sha256, digest(b"report"));
            }
        }
        assert_eq!(std::fs::read(library.join(".env")).unwrap(), b"untouched");
    }

    #[tokio::test]
    async fn local_binding_check_never_accepts_an_archive_supplied_secret_reference() {
        struct TestSecrets;
        impl otto_core::secrets::SecretStore for TestSecrets {
            fn put(&self, _: &str, _: &str) -> ApiResult<()> {
                unreachable!()
            }
            fn delete(&self, _: &str) -> ApiResult<()> {
                unreachable!()
            }
            fn get(&self, key: &str) -> ApiResult<Option<String>> {
                assert_eq!(key, "locally-rebound");
                Ok(Some("fixture".into()))
            }
        }
        let store: std::sync::Arc<dyn otto_core::secrets::SecretStore> =
            std::sync::Arc::new(TestSecrets);
        let pool = otto_state::db::test_pool().await;
        sqlx::query("INSERT INTO aws_accounts(id,name,auth_mode,created_at,updated_at) VALUES('a','local','access_keys','now','now')")
            .execute(&pool).await.unwrap();
        let over_limit = vec!["aws_accounts/a".to_string(); 101];
        assert!(matches!(
            verify_bindings(&pool, &store, &over_limit).await,
            Err(Error::Invalid(_))
        ));
        let ids = vec![
            "aws_accounts/a".into(),
            "aws_accounts/locally-rebound".into(),
            "unknown/locally-rebound".into(),
        ];
        assert!(verify_bindings(&pool, &store, &ids)
            .await
            .unwrap()
            .is_empty());
        sqlx::query("UPDATE aws_accounts SET secret_ref='locally-rebound' WHERE id='a'")
            .execute(&pool)
            .await
            .unwrap();
        assert_eq!(
            verify_bindings(&pool, &store, &ids).await.unwrap(),
            ["aws_accounts/a"]
        );
    }

    #[tokio::test]
    async fn conflict_compare_redacts_names_skips_private_fields_and_composite_keys() {
        let pool = otto_state::db::test_pool().await;
        let mut conn = pool.acquire().await.unwrap();
        sqlx::query("INSERT INTO workspaces (id,name,root_path,created_at) VALUES('ws','alice@example.com','/private/live','now')")
            .execute(&mut *conn).await.unwrap();
        let schema = schema::schema(&mut conn).await.unwrap();
        let incoming: ArchiveRow = serde_json::from_value(json!({
            "id":"ws", "name":"bob@example.com", "root_path":"/private/archive", "settings_json":"private content"
        })).unwrap();
        let differences = compare(&mut conn, "workspaces", &incoming, &schema["workspaces"])
            .await
            .unwrap();
        assert_eq!(differences.len(), 1);
        assert_eq!(differences[0].field, "name");
        assert_eq!(differences[0].local, "[redacted]");
        assert_eq!(differences[0].incoming, "[redacted]");
        let mut composite = schema["workspaces"].clone();
        composite
            .columns
            .iter_mut()
            .find(|c| c.name == "name")
            .unwrap()
            .pk = 2;
        assert!(compare(&mut conn, "workspaces", &incoming, &composite)
            .await
            .unwrap()
            .is_empty());
    }
}
