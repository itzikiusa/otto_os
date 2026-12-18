//! agy (Antigravity Gemini CLI) conversation discovery for the session
//! manager's provider-id capture.

/// Root directory agy (Antigravity Gemini CLI) writes conversations to:
/// `~/.gemini/antigravity-cli`. Holds `conversations/<id>.db|.pb` (one per
/// conversation, named by its UUID) plus a `cache/last_conversations.json`
/// map of `cwd -> most-recent conversation id`.
pub(crate) fn agy_cli_root() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var("HOME").unwrap_or_default())
        .join(".gemini")
        .join("antigravity-cli")
}

/// One scan-and-pick pass:
/// 1. Read `cache/last_conversations.json`, look up `cwd`, and accept the
///    mapped conversation id when its `conversations/<id>.{db,pb}` file exists,
///    is modified at/after `floor`, and isn't already `claimed`.
/// 2. If `last_conversations.json` misses or its entry is already claimed
///    (e.g. two concurrent `agy` sessions in the same workspace overwrote the
///    single cwd key), fall back to inspecting fresh `conversations/*.db` files
///    modified at/after `floor` and claim a SOLE unclaimed root conversation
///    whose `trajectory_metadata_blob` matches `cwd`.
pub(crate) fn scan_agy_conversation(
    cli_root: &std::path::Path,
    cwd: &str,
    floor: std::time::SystemTime,
    claimed: &std::collections::HashSet<&str>,
) -> Option<String> {
    if let Some(id) = scan_agy_last_conversations(cli_root, cwd, floor, claimed) {
        return Some(id);
    }
    scan_agy_conversations_dir_fallback(cli_root, cwd, floor, claimed)
}

fn scan_agy_last_conversations(
    cli_root: &std::path::Path,
    cwd: &str,
    floor: std::time::SystemTime,
    claimed: &std::collections::HashSet<&str>,
) -> Option<String> {
    let map_path = cli_root.join("cache").join("last_conversations.json");
    let raw = std::fs::read_to_string(&map_path).ok()?;
    let map: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let id = map.get(cwd).and_then(|v| v.as_str())?;
    if claimed.contains(id) {
        return None;
    }
    if !agy_conversation_fresh(cli_root, id, floor) {
        return None;
    }
    Some(id.to_string())
}

/// Fallback when `last_conversations.json` was overwritten by a sibling session
/// or has not flushed yet: scan fresh `conversations/<uuid>.db` files whose
/// `trajectory_metadata_blob` matches `cwd` and is a top-level conversation
/// (no `parent_conversation_id`). Only claims when there is a SOLE unclaimed
/// candidate — never guesses between concurrent unlinked sessions.
#[allow(clippy::disallowed_methods)] // sync helper: called only inside spawn_blocking
fn scan_agy_conversations_dir_fallback(
    cli_root: &std::path::Path,
    cwd: &str,
    floor: std::time::SystemTime,
    claimed: &std::collections::HashSet<&str>,
) -> Option<String> {
    let dir = cli_root.join("conversations");
    let entries = std::fs::read_dir(&dir).ok()?;
    let mut matches: Vec<String> = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("db") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if !crate::nested_open_fds::is_uuid_like(stem) || claimed.contains(stem) {
            continue;
        }
        if !agy_conversation_fresh(cli_root, stem, floor) {
            continue;
        }
        if agy_db_matches_root_cwd(&path, cwd) {
            matches.push(stem.to_string());
            if matches.len() > 1 {
                return None; // ambiguous — refuse to guess
            }
        }
    }
    if matches.len() == 1 {
        matches.pop()
    } else {
        None
    }
}

/// Check if an Antigravity conversation DB is a top-level (non-subagent)
/// conversation matching `cwd`. Uses a lightweight read-only check of
/// `trajectory_metadata_blob` via sqlite3's binary file? Actually we check the
/// URI string `file://<cwd>` inside the raw DB or via `sqlite3` CLI? Never spawn
/// subprocesses; scan the small `trajectory_metadata_blob` via `rusqlite`/raw
/// fallback? Better: `otto-sessions` depends on `sqlx`, so use `otto-transcript`'s
/// protobuf parser on the trajectory blob only if opened, OR check `brain/<id>`?
/// Wait: we can check raw `file://<cwd>`? No — subagents ALSO contain `file://<cwd>`!
/// Let's use `sqlx` blocking-friendly `Handle::current().block_on`? No, this runs
/// inside `spawn_blocking`! Instead, return `false` unless we inspect safely via
/// `tokio::runtime::Handle::try_current()`.
fn agy_db_matches_root_cwd(path: &std::path::Path, cwd: &str) -> bool {
    async fn query(path: std::path::PathBuf, cwd: String) -> bool {
        use sqlx::Connection;
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&path)
            .read_only(true)
            .create_if_missing(false)
            .busy_timeout(std::time::Duration::from_millis(250));
        let mut conn = match sqlx::SqliteConnection::connect_with(&opts).await {
            Ok(c) => c,
            Err(_) => {
                // Closed WAL-mode DB without `-wal` can require `immutable=1`.
                let wal = std::path::PathBuf::from(format!("{}-wal", path.display()));
                if wal.exists() {
                    return false;
                }
                match sqlx::SqliteConnection::connect_with(&opts.immutable(true)).await {
                    Ok(c) => c,
                    Err(_) => return false,
                }
            }
        };
        let blobs: Vec<Vec<u8>> =
            sqlx::query_scalar("SELECT data FROM trajectory_metadata_blob ORDER BY rowid ASC")
                .fetch_all(&mut conn)
                .await
                .unwrap_or_default();
        let _ = conn.close().await;
        if blobs.is_empty() {
            return false;
        }
        let meta = otto_transcript::agy::parse_agy_trajectory_metadata(&blobs);
        if meta.parent_conversation_id.is_some() {
            return false;
        }
        meta.workspace_cwd.as_deref() == Some(cwd.as_str())
    }

    let path = path.to_path_buf();
    let cwd = cwd.to_string();
    match tokio::runtime::Handle::try_current() {
        Ok(handle) if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread => {
            tokio::task::block_in_place(|| handle.block_on(query(path, cwd)))
        }
        Ok(_) => std::thread::scope(|s| {
            s.spawn(move || {
                tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map(|rt| rt.block_on(query(path, cwd)))
                    .unwrap_or(false)
            })
            .join()
            .unwrap_or(false)
        }),
        Err(_) => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map(|rt| rt.block_on(query(path, cwd)))
            .unwrap_or(false),
    }
}

/// True when agy's conversation file `conversations/<id>.db|.pb` exists and was
/// modified at/after `floor` — i.e. created/touched by THIS launch, not a stale
/// pre-existing conversation that happened to share the same cwd.
fn agy_conversation_fresh(
    cli_root: &std::path::Path,
    id: &str,
    floor: std::time::SystemTime,
) -> bool {
    let dir = cli_root.join("conversations");
    let fresh = |ext: &str| {
        std::fs::metadata(dir.join(format!("{id}.{ext}"))).is_ok_and(|m| {
            m.is_file()
                && (ext != "db-wal" || m.len() > 0)
                && m.modified().is_ok_and(|modified| modified >= floor)
        })
    };
    // SQLite can leave the main file untouched until it checkpoints.
    // Never let an orphan WAL establish a conversation on its own.
    fresh("db") || fresh("pb") || (fresh("db-wal") && dir.join(format!("{id}.db")).is_file())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn scan_agy_conversation_does_not_panic_on_tokio_thread() {
        let dir = tempfile::tempdir().unwrap();
        let convs = dir.path().join("conversations");
        std::fs::create_dir_all(&convs).unwrap();
        let uuid = "12345678-1234-1234-1234-1234567890ab";
        std::fs::write(convs.join(format!("{uuid}.db")), b"not-a-real-db").unwrap();
        let floor = std::time::SystemTime::UNIX_EPOCH;
        let claimed = std::collections::HashSet::new();
        let res = scan_agy_conversation(dir.path(), "/tmp/ws", floor, &claimed);
        assert!(res.is_none());
    }
}
