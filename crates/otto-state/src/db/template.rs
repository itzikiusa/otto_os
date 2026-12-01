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
use std::sync::atomic::{AtomicU64, Ordering};

use sqlx::sqlite::{
    SqliteConnectOptions, SqliteConnection, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous,
};

use otto_core::{Error, Result};

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

/// Directory configured via `OTTO_DB_TEMPLATE_DIR`, if non-empty.
pub(super) fn configured_dir() -> Option<PathBuf> {
    let val = std::env::var_os("OTTO_DB_TEMPLATE_DIR")?;
    if val.is_empty() {
        return None;
    }
    Some(PathBuf::from(val))
}

/// Template directory for in-memory test DB restore: honours
/// `OTTO_DB_TEMPLATE_DIR` when set and falls back to a per-tempdir folder for
/// local `cargo test` / `cargo nextest`.
fn memory_template_dir() -> PathBuf {
    configured_dir().unwrap_or_else(|| std::env::temp_dir().join("otto-state-test-tpl"))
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

    std::fs::create_dir_all(dir)
        .map_err(|e| Error::Internal(format!("create db template dir: {e}")))?;

    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = dir.join(format!(
        "schema-{}.{}.{seq}.tmp",
        crate::migrations::fingerprint(),
        std::process::id(),
    ));

    let opts = SqliteConnectOptions::new()
        .filename(&tmp_path)
        .create_if_missing(true)
        .journal_mode(SqliteJournalMode::Delete)
        .synchronous(SqliteSynchronous::Off)
        .foreign_keys(true);

    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .test_before_acquire(false)
        .connect_with(opts)
        .await
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp_path);
            Error::Internal(format!("open db template: {e}"))
        })?;

    if let Err(e) = crate::migrations::raw_migrator().run(&pool).await {
        pool.close().await;
        let _ = std::fs::remove_file(&tmp_path);
        return Err(Error::Internal(format!("migrate db template: {e}")));
    }
    pool.close().await;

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

/// Seed a fresh (non-existent or 0-byte) database at `path` from the shared
/// template when `OTTO_DB_TEMPLATE_DIR` is configured.
pub(super) async fn seed_fresh_if_configured(path: &Path) {
    let Some(dir) = configured_dir() else {
        return;
    };
    let is_fresh = match std::fs::metadata(path) {
        Ok(meta) => meta.len() == 0,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => true,
        Err(_) => false,
    };
    if !is_fresh {
        return;
    }
    if let Ok(tpl) = ensure_template(&dir).await {
        let _ = std::fs::copy(&tpl, path);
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
