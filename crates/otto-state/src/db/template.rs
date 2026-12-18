//! Pre-migrated SQLite template cache shared across test processes.
//!
//! `cargo nextest` spawns a separate OS process per test, and this workspace
//! has >240 embedded SQLite migrations. Without a shared template image every
//! DB-backed test re-executes all >240 DDL migrations from scratch
//! (~400-1500 ms per test, adding tens of minutes of redundant CPU work across
//! CI).
//!
//! Building the migrated schema once into a content-addressed file
//! (`schema-<fingerprint>.sqlite`) cuts per-test database setup to:
//! - In-memory DBs (`OttoMigrator::run` on an empty `:memory:` connection,
//!   including `test_pool()`, `DbPool::connect("sqlite::memory:")`, and every
//!   `otto_state::migrator().run(&pool)` test helper across the workspace):
//!   `sqlite3_backup_init` restores the schema directly into the connection's
//!   `main` database (~1 ms, preserves `SQLITE_OPEN_SHAREDCACHE` across multi-
//!   connection pools, zero temp files).
//! - File-backed fresh DBs (`db::open(path)`): ONLY when `OTTO_DB_TEMPLATE_DIR`
//!   is explicitly set in the environment and `path` does not exist yet (or is
//!   0 bytes), copies the template file (~1 ms). Production `ottod` never sets
//!   that env var and always runs the unmodified migration path.

use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection, SqliteJournalMode, SqliteSynchronous};
use sqlx::{ConnectOptions, Connection};

use otto_core::{Error, Result};

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);
static WARM_STARTED: AtomicBool = AtomicBool::new(false);

/// Effective Unix UID for scoping the per-user schema template cache.
#[cfg(unix)]
fn effective_uid() -> u32 {
    unsafe extern "C" {
        fn geteuid() -> u32;
    }
    // SAFETY: `geteuid(2)` is an infallible POSIX syscall with no preconditions.
    unsafe { geteuid() }
}

/// Directory configured via `OTTO_DB_TEMPLATE_DIR`, if non-empty.
pub(super) fn configured_dir() -> Option<PathBuf> {
    let val = std::env::var_os("OTTO_DB_TEMPLATE_DIR")?;
    if val.is_empty() {
        return None;
    }
    Some(PathBuf::from(val))
}

/// Private per-user schema template directory (mode `0700`, owned by the
/// current effective UID) shared across test processes and fresh daemon boots.
fn default_template_dir() -> PathBuf {
    #[cfg(unix)]
    let name = format!("otto-state-tpl-{}", effective_uid());
    #[cfg(not(unix))]
    let name = "otto-state-tpl".to_string();
    std::env::temp_dir().join(name)
}

/// Template directory for in-memory test DB restore: honours
/// `OTTO_DB_TEMPLATE_DIR` when set and falls back to the private per-user
/// template cache.
fn memory_template_dir() -> PathBuf {
    configured_dir().unwrap_or_else(default_template_dir)
}

fn ensure_private_dir(dir: &Path) -> Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .create(dir)
        .map_err(|e| Error::Internal(format!("create db template dir: {e}")))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let meta = std::fs::symlink_metadata(dir)
            .map_err(|e| Error::Internal(format!("stat db template dir: {e}")))?;
        if meta.file_type().is_symlink() || !meta.is_dir() || meta.uid() != effective_uid() {
            return Err(Error::Internal(
                "db template dir failed ownership/type check".into(),
            ));
        }
        if meta.permissions().mode() & 0o077 != 0 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| Error::Internal(format!("chmod 0700 db template dir: {e}")))?;
        }
    }
    Ok(())
}

fn is_trusted_template_dir(dir: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(dir) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        meta.uid() == effective_uid() && meta.permissions().mode() & 0o077 == 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn is_trusted_template_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() == 0 {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        meta.uid() == effective_uid() && meta.permissions().mode() & 0o077 == 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

fn restrict_file_0600(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = path;
}

/// Copy `src` to a new sibling `dst`, preferring an O(1) APFS CoW
/// `clonefile(2)` on macOS and falling back to `std::fs::copy`.
fn clonefile_or_copy(src: &Path, dst: &Path) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        if super::clonefile_path(src, dst).is_ok() {
            return Ok(());
        }
        let _ = std::fs::remove_file(dst);
    }
    let mut src_f = std::fs::File::open(src)?;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut dst_f = opts.open(dst)?;
    std::io::copy(&mut src_f, &mut dst_f)?;
    Ok(())
}

fn copy_template_atomic(tpl: &Path, dest: &Path) -> bool {
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut tmp = dest.as_os_str().to_owned();
    tmp.push(format!(".seed.{}.{seq}.tmp", std::process::id()));
    let tmp = PathBuf::from(tmp);
    if clonefile_or_copy(tpl, &tmp).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    restrict_file_0600(&tmp);
    if std::fs::rename(&tmp, dest).is_err() {
        let _ = std::fs::remove_file(&tmp);
        return false;
    }
    true
}

/// Ensure a cleanly migrated, self-contained (DELETE-journal, no `-wal`/`-shm`)
/// template database exists for the current embedded migrations and return its
/// path. Safe under concurrent multi-process nextest startup.
pub(super) async fn ensure_template(dir: &Path) -> Result<PathBuf> {
    let tpl_path = dir.join(format!(
        "schema-{}.sqlite",
        crate::migrations::fingerprint()
    ));
    if tpl_path.is_file() {
        return Ok(tpl_path);
    }

    if configured_dir().as_deref() == Some(dir) {
        std::fs::create_dir_all(dir)
            .map_err(|e| Error::Internal(format!("create db template dir: {e}")))?;
    } else {
        ensure_private_dir(dir)?;
    }

    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = dir.join(format!(
        "schema-{}.{}.{seq}.tmp",
        crate::migrations::fingerprint(),
        std::process::id(),
    ));

    let mut conn = SqliteConnectOptions::new()
        .filename(&tmp_path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Delete)
        .synchronous(SqliteSynchronous::Off)
        .foreign_keys(true)
        .pragma("temp_store", "MEMORY")
        .connect()
        .await
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp_path);
            Error::Internal(format!("open db template: {e}"))
        })?;

    if let Err(e) =
        super::apply_virgin_migrations_on_conn(&mut conn, crate::migrations::raw_migrator()).await
    {
        let _ = conn.close().await;
        let _ = std::fs::remove_file(&tmp_path);
        return Err(Error::Internal(format!("migrate db template: {e}")));
    }
    let _ = conn.close().await;
    restrict_file_0600(&tmp_path);

    publish_atomic(&tmp_path, &tpl_path)?;
    Ok(tpl_path)
}

/// Atomically publish `tmp_path` to `tpl_path` without ever overwriting an
/// already-published inode that concurrent processes may be reading.
fn publish_atomic(tmp_path: &Path, tpl_path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        match std::fs::hard_link(tmp_path, tpl_path) {
            Ok(()) => {
                let _ = std::fs::remove_file(tmp_path);
                return Ok(());
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let _ = std::fs::remove_file(tmp_path);
                return Ok(());
            }
            Err(_) => {
                // Filesystem without hardlink support: fall through to rename.
            }
        }
    }

    match std::fs::rename(tmp_path, tpl_path) {
        Ok(()) => Ok(()),
        Err(e) => {
            let _ = std::fs::remove_file(tmp_path);
            if tpl_path.is_file() {
                Ok(())
            } else {
                Err(Error::Internal(format!("publish db template: {e}")))
            }
        }
    }
}

/// Seed a fresh (non-existent or 0-byte) database at `path` from a verified,
/// fingerprint-keyed schema template when available (either an explicit
/// `OTTO_DB_TEMPLATE_DIR` or an already-warm private per-user template cache).
/// Returns `true` when `path` was populated from a template; the caller still
/// verifies every `_sqlx_migrations` version and SHA-384 checksum on open.
pub(super) async fn seed_fresh(path: &Path) -> bool {
    let is_fresh = match std::fs::metadata(path) {
        Ok(meta) => meta.len() == 0,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
        Err(_) => false,
    };
    if !is_fresh {
        return false;
    }
    if let Some(dir) = configured_dir() {
        if let Ok(tpl) = ensure_template(&dir).await {
            return copy_template_atomic(&tpl, path);
        }
        return false;
    }
    let dir = default_template_dir();
    if !is_trusted_template_dir(&dir) {
        return false;
    }
    let tpl = dir.join(format!(
        "schema-{}.sqlite",
        crate::migrations::fingerprint()
    ));
    if !is_trusted_template_file(&tpl) {
        return false;
    }
    copy_template_atomic(&tpl, path)
}

/// Populate the private per-user template cache in the background after a
/// cold virgin DB open so subsequent fresh opens on this machine hit the
/// instant CoW clone path.
pub(super) fn spawn_warm_default_template() {
    if configured_dir().is_some()
        || WARM_STARTED
            .compare_exchange(false, true, Ordering::Relaxed, Ordering::Relaxed)
            .is_err()
    {
        return;
    }
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        handle.spawn(async {
            let dir = default_template_dir();
            let _ = ensure_template(&dir).await;
        });
    }
}

/// Restore `tpl_path` into `dest` (`main` schema) via SQLite's online backup
/// API. Preserves `SQLITE_OPEN_SHAREDCACHE` and connection-level PRAGMAs
/// (unlike `sqlite3_deserialize`, which detaches a connection from shared
/// cache).
fn backup_from_file(dest: *mut libsqlite3_sys::sqlite3, tpl_path: &Path) -> bool {
    let Ok(c_path) = CString::new(tpl_path.as_os_str().as_encoded_bytes()) else {
        return false;
    };
    let mut src: *mut libsqlite3_sys::sqlite3 = std::ptr::null_mut();
    // SAFETY: `dest` is a live sqlite3 handle locked exclusively by
    // `LockedSqliteHandle`; `src` is opened read-only and always closed before
    // returning; `backup` is always finished if non-null.
    unsafe {
        let open_rc = libsqlite3_sys::sqlite3_open_v2(
            c_path.as_ptr(),
            &mut src,
            libsqlite3_sys::SQLITE_OPEN_READONLY | libsqlite3_sys::SQLITE_OPEN_NOMUTEX,
            std::ptr::null(),
        );
        if open_rc != libsqlite3_sys::SQLITE_OK || src.is_null() {
            if !src.is_null() {
                libsqlite3_sys::sqlite3_close(src);
            }
            return false;
        }
        let backup =
            libsqlite3_sys::sqlite3_backup_init(dest, c"main".as_ptr(), src, c"main".as_ptr());
        if backup.is_null() {
            libsqlite3_sys::sqlite3_close(src);
            return false;
        }
        let step_rc = libsqlite3_sys::sqlite3_backup_step(backup, -1);
        let fin_rc = libsqlite3_sys::sqlite3_backup_finish(backup);
        libsqlite3_sys::sqlite3_close(src);
        step_rc == libsqlite3_sys::SQLITE_DONE && fin_rc == libsqlite3_sys::SQLITE_OK
    }
}

/// Fast path for [`crate::OttoMigrator::run`]: if `conn` points at a brand-new,
/// empty database (`sqlite_master` has 0 rows) and either it is an in-memory
/// database OR `OTTO_DB_TEMPLATE_DIR` is explicitly configured in the
/// environment, restore the pre-migrated schema image directly into `main` via
/// `sqlite3_backup_init` and return `true`.
///
/// Returns `false` for non-empty DBs, unconfigured file-backed DBs, or any
/// error (so the caller falls back cleanly to running the real sqlx migrator).
pub(crate) async fn try_restore_empty_db(conn: &mut SqliteConnection) -> bool {
    let dbs: Vec<(i64, String, String)> = match sqlx::query_as("PRAGMA database_list")
        .persistent(false)
        .fetch_all(&mut *conn)
        .await
    {
        Ok(rows) => rows,
        Err(_) => return false,
    };
    let is_memory = dbs
        .iter()
        .find(|(_, name, _)| name == "main")
        .is_some_and(|(_, _, file)| file.is_empty());
    let dir = if is_memory {
        memory_template_dir()
    } else if let Some(dir) = configured_dir() {
        dir
    } else {
        return false;
    };

    let existing: i64 = match sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master")
        .persistent(false)
        .fetch_one(&mut *conn)
        .await
    {
        Ok(n) => n,
        Err(_) => return false,
    };
    if existing != 0 {
        return false;
    }

    let Ok(tpl_path) = ensure_template(&dir).await else {
        return false;
    };

    let Ok(mut handle) = conn.lock_handle().await else {
        return false;
    };
    backup_from_file(handle.as_raw_handle().as_ptr(), &tpl_path)
}
