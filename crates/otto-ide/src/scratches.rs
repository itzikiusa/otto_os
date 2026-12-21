//! Scratches: each user's scratch files, as REAL files in one folder per user
//! — `<scratches_home>/<user id>`, where `scratches_home` is
//! `$OTTO_SCRATCHES_HOME` or `~/Otto/Scratches`. The IDE opens that folder as
//! the built-in "Scratches" project in every workspace; otto-server's
//! `/scratches` routes are thin handlers over this module (the file API the
//! MCP `workbench_*` tools and the UI's project switcher use).
//!
//! Why a user-visible folder under `$HOME` and not the data dir: Otto's data
//! dir (and `~/.otto`) are protected dirs — the IDE, the file routes and the
//! agent sandbox all refuse or write-deny them — while `~/Otto/Scratches` is an
//! ordinary folder the user can also open in Finder, a terminal or another
//! editor. It is per user (never shared through a workspace): the IDE root
//! check (`lsp::ide_local_root_authorized`) admits a non-root caller's own
//! folder and refuses anyone else's, whatever workspace root contains it.
//!
//! Every call first copies the caller's Workbench docs that are still only in
//! the DB (all workspaces, live docs only) into the folder — see [`export`].

use std::path::{Component, Path, PathBuf};
use std::sync::RwLock;

use otto_core::{Error, Result};
use otto_state::{ArchivedDoc, DbPool, WorkbenchArchive};
use serde::{Deserialize, Serialize};
use sqlx::Row;

use crate::local_history::{LegacyWorkbenchRevisionInput, LocalHistoryStore};

static DEFAULT_HISTORY: RwLock<Option<LocalHistoryStore>> = RwLock::new(None);

/// Register the daemon's [`LocalHistoryStore`] so [`ensure_root`] can durably
/// import archived Workbench revisions into scratch Local History (OT-16.27).
pub fn register_default_history(history: LocalHistoryStore) {
    if let Ok(mut guard) = DEFAULT_HISTORY.write() {
        *guard = Some(history);
    }
}

fn default_history() -> Option<LocalHistoryStore> {
    DEFAULT_HISTORY.read().ok().and_then(|g| g.clone())
}

pub(crate) mod mockups;

/// Largest scratch file read or written through these routes (UTF-8 bytes).
pub const MAX_FILE_BYTES: usize = 5 * 1024 * 1024;
/// Files listed at most (the IDE tree has no such cap).
const MAX_LIST: usize = 2_000;

/// `$OTTO_SCRATCHES_HOME`, else `~/Otto/Scratches`.
pub fn default_home() -> PathBuf {
    if let Some(d) = std::env::var_os("OTTO_SCRATCHES_HOME").filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    let home = std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_default();
    home.join("Otto").join("Scratches")
}

/// The caller's folder (not created). A user id is a ULID or a short slug;
/// anything else is reduced to its safe characters so it stays one segment.
pub fn user_root(home: &Path, user_id: &str) -> PathBuf {
    let seg: String = user_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .collect();
    home.join(if seg.is_empty() { "_" } else { &seg })
}

/// The caller's folder, created on first use, with any not-yet-copied
/// Workbench docs exported into it and archived Workbench revisions imported
/// once into scratch Local History (OT-16.27). Returns its canonical path.
pub async fn ensure_root(pool: &DbPool, home: &Path, user_id: &str) -> Result<PathBuf> {
    let hist = default_history();
    ensure_root_with_history(pool, home, user_id, hist.as_ref()).await
}

/// Same as [`ensure_root`] with an explicit [`LocalHistoryStore`] for importing
/// archived Workbench revisions into scratch Local History (OT-16.27).
pub async fn ensure_root_with_history(
    pool: &DbPool,
    home: &Path,
    user_id: &str,
    history: Option<&LocalHistoryStore>,
) -> Result<PathBuf> {
    let root = user_root(home, user_id);
    let dir = root.clone();
    let root = tokio::task::spawn_blocking(move || {
        std::fs::create_dir_all(&dir)?;
        dir.canonicalize()
    })
    .await
    .map_err(|e| Error::Internal(format!("scratches folder: {e}")))?
    .map_err(|e| Error::Internal(format!("create scratches folder {}: {e}", root.display())))?;
    export_and_import_history(pool, user_id, &root, history).await?;
    Ok(root)
}

// ---------------------------------------------------------------------------
// One-time copy of the DB Workbench docs into the folder
// ---------------------------------------------------------------------------

/// Serializes exports so two first requests can't copy a doc twice.
static EXPORT_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn parse_rfc3339_ms(raw: &str) -> u64 {
    chrono::DateTime::parse_from_rfc3339(raw.trim())
        .ok()
        .map(|dt| dt.timestamp_millis().max(0) as u64)
        .unwrap_or(0)
}

/// Copy every live, unexported Workbench doc of `user` (from every workspace)
/// into `root`: folder → sub-folders, name + language → file name + extension,
/// an image doc → its picture file. Never overwrites: a clash gets ` (2)`, ` (3)`…
/// Each doc is marked with its new path, so this runs once per doc; trashed
/// docs stay in the DB archive only.
///
/// When `history` is provided, also loads archived `workbench_revisions` for
/// every mapped scratch path (including previously exported documents) and
/// invokes [`LocalHistoryStore::import_legacy_workbench_revisions_once`] so
/// original revision dates land in Local History idempotently (OT-16.27).
async fn export_and_import_history(
    pool: &DbPool,
    user_id: &str,
    root: &Path,
    history: Option<&LocalHistoryStore>,
) -> Result<()> {
    let _guard = EXPORT_LOCK.lock().await;
    let archive = WorkbenchArchive::new(pool.clone());
    for doc in archive.unexported(user_id).await? {
        let (root, d) = (root.to_path_buf(), doc.clone());
        let rel = tokio::task::spawn_blocking(move || write_new(&root, &d))
            .await
            .map_err(|e| Error::Internal(format!("export scratch: {e}")))??;
        archive.mark_exported(&doc.id, &rel).await?;
    }
    if let Some(hist) = history {
        import_archived_workbench_revisions(pool, user_id, root, hist).await?;
    }
    Ok(())
}

async fn import_archived_workbench_revisions(
    pool: &DbPool,
    user_id: &str,
    root: &Path,
    history: &LocalHistoryStore,
) -> Result<()> {
    let rows = match sqlx::query(
        "SELECT d.id AS doc_id, d.exported_path AS exported_path, \
                r.seq AS seq, r.kind AS kind, r.created_at AS created_at, \
                r.updated_at AS updated_at, b.content AS content \
         FROM workbench_docs d \
         JOIN workbench_revisions r ON r.doc_id = d.id \
         JOIN workbench_blobs b ON b.hash = r.content_hash \
         WHERE d.owner_id = ? \
           AND d.deleted_at IS NULL \
           AND d.exported_path IS NOT NULL \
           AND TRIM(d.exported_path) != '' \
           AND d.language != 'image' \
         ORDER BY d.id, r.seq",
    )
    .bind(user_id)
    .fetch_all(pool)
    .await
    {
        Ok(rows) => rows,
        // Guard against stripped test DBs without workbench_revisions table.
        Err(err) if err.to_string().contains("no such table") => return Ok(()),
        Err(err) => {
            return Err(Error::Internal(format!(
                "load archived workbench revisions: {err}"
            )));
        }
    };
    if rows.is_empty() {
        return Ok(());
    }
    let mut inputs = Vec::with_capacity(rows.len());
    for row in rows {
        let doc_id: String = row.get("doc_id");
        let exported_path: String = row.get("exported_path");
        let seq: i64 = row.get("seq");
        let kind: String = row.get("kind");
        let created_at: String = row.get("created_at");
        let updated_at: String = row.get("updated_at");
        let content: String = row.get("content");
        let ts_ms = {
            let u = parse_rfc3339_ms(&updated_at);
            if u > 0 {
                u
            } else {
                parse_rfc3339_ms(&created_at)
            }
        };
        inputs.push(LegacyWorkbenchRevisionInput {
            legacy_id: format!("{doc_id}:rev:{seq}"),
            rel_path: exported_path,
            timestamp_ms: ts_ms,
            label: Some(format!("Workbench ({kind} #{seq})")),
            content: content.into_bytes(),
        });
    }
    let hist = history.clone();
    let canon_root = root.to_path_buf();
    tokio::task::spawn_blocking(move || {
        hist.import_legacy_workbench_revisions_once(&canon_root, &inputs, false)
    })
    .await
    .map_err(|e| Error::Internal(format!("import legacy workbench revisions: {e}")))??;
    Ok(())
}

/// Write `doc` under `root` at a free name; returns its `/`-relative path.
fn write_new(root: &Path, doc: &ArchivedDoc) -> Result<String> {
    use std::io::Write;
    let mut dir = root.to_path_buf();
    let mut rel_dir = String::new();
    for seg in doc
        .folder
        .split('/')
        .map(clean_segment)
        .filter(|s| !s.is_empty())
    {
        dir.push(&seg);
        rel_dir.push_str(&seg);
        rel_dir.push('/');
    }
    std::fs::create_dir_all(&dir)
        .map_err(|e| Error::Internal(format!("create {}: {e}", dir.display())))?;
    let (stem, ext) = file_name_parts(doc);
    for n in 1..1000 {
        let name = match (n, ext.is_empty()) {
            (1, true) => stem.clone(),
            (1, false) => format!("{stem}.{ext}"),
            (_, true) => format!("{stem} ({n})"),
            (_, false) => format!("{stem} ({n}).{ext}"),
        };
        // `create_new` asks the filesystem, so a case-only clash on APFS
        // (`Report` vs `report`) also moves on to the next name.
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dir.join(&name))
        {
            Ok(mut f) => {
                f.write_all(&doc.bytes)
                    .map_err(|e| Error::Internal(format!("write {name}: {e}")))?;
                return Ok(format!("{rel_dir}{name}"));
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(Error::Internal(format!("create {name}: {e}"))),
        }
    }
    Err(Error::Internal(format!("no free file name for {stem}")))
}

/// One path segment: no separators or control characters, no leading dot (a
/// doc must not become a hidden file), at most 120 characters.
fn clean_segment(raw: &str) -> String {
    let s: String = raw
        .trim()
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':') {
                '-'
            } else {
                c
            }
        })
        .take(120)
        .collect();
    s.trim_start_matches('.').trim().to_string()
}

/// `(stem, extension)` for a doc: a name that already carries an extension
/// keeps it; otherwise the language (or, for `auto`, a sniff of the content)
/// picks one.
fn file_name_parts(doc: &ArchivedDoc) -> (String, String) {
    let name = clean_segment(&doc.name);
    let name = if name.is_empty() {
        "untitled".to_string()
    } else {
        name
    };
    if let Some((stem, ext)) = name.rsplit_once('.') {
        if !stem.is_empty()
            && (1..=8).contains(&ext.len())
            && ext.chars().all(|c| c.is_ascii_alphanumeric())
        {
            return (stem.to_string(), ext.to_string());
        }
    }
    let ext = match doc.mime.as_deref() {
        Some(mime) => match mime {
            "image/jpeg" => "jpg",
            "image/gif" => "gif",
            "image/webp" => "webp",
            "image/svg+xml" => "svg",
            _ => "png",
        },
        None => language_ext(&doc.language)
            .unwrap_or_else(|| sniff_ext(&String::from_utf8_lossy(&doc.bytes))),
    };
    (name, ext.to_string())
}

/// Extension of an explicit Workbench language id (`None` = `auto`/unknown).
fn language_ext(lang: &str) -> Option<&'static str> {
    Some(match lang {
        "txt" => "txt",
        "md" => "md",
        "json" => "json",
        "yaml" => "yaml",
        "toml" => "toml",
        "csv" => "csv",
        "tsv" => "tsv",
        "sql" => "sql",
        "html" => "html",
        "xml" => "xml",
        "svg" => "svg",
        "css" => "css",
        "js" => "js",
        "ts" => "ts",
        "py" => "py",
        "sh" => "sh",
        "go" => "go",
        "rs" => "rs",
        "java" => "java",
        "mermaid" => "mmd",
        "d2" => "d2",
        "http" => "http",
        "diff" => "diff",
        _ => return None,
    })
}

/// A light content sniff for `auto` docs (the Workbench's detector, reduced to
/// what picks a sensible extension).
fn sniff_ext(text: &str) -> &'static str {
    let t = text.trim_start_matches('\u{feff}').trim();
    let first = t.lines().next().unwrap_or("").trim();
    let word = first
        .split(|c: char| !c.is_ascii_alphabetic())
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    if first.starts_with("#!") {
        return if first.contains("python") {
            "py"
        } else if first.contains("node") {
            "js"
        } else {
            "sh"
        };
    }
    if (t.starts_with('{') || t.starts_with('['))
        && serde_json::from_str::<serde_json::Value>(t).is_ok()
    {
        return "json";
    }
    if t.starts_with('<') {
        let lower = t.to_ascii_lowercase();
        return if lower.contains("<svg") {
            "svg"
        } else if lower.starts_with("<!doctype html")
            || lower.contains("<html")
            || lower.contains("<div")
        {
            "html"
        } else {
            "xml"
        };
    }
    if starts_with_ascii_ci(first, "curl ") {
        return "http";
    }
    const SQL: &[&str] = &[
        "SELECT", "INSERT", "UPDATE", "DELETE", "WITH", "CREATE", "ALTER", "DROP", "TRUNCATE",
        "EXPLAIN", "SHOW", "DESCRIBE", "REPLACE", "MERGE", "GRANT", "USE",
    ];
    if SQL.contains(&word.as_str()) {
        return "sql";
    }
    if first.starts_with("# ") || first.starts_with("## ") || first.starts_with("```") {
        return "md";
    }
    "txt"
}

// ---------------------------------------------------------------------------
// File API
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize, Deserialize)]
pub struct ScratchFile {
    /// `/`-separated, relative to `root`.
    pub path: String,
    pub size: u64,
    /// RFC 3339.
    pub modified_at: String,
}

#[derive(Serialize)]
pub struct ScratchList {
    /// The caller's folder — the IDE opens it as the Scratches project.
    pub root: String,
    /// Newest first.
    pub files: Vec<ScratchFile>,
}

/// `rel` resolved inside `root`: relative, only plain segments, and — after
/// resolving symlinks of whatever part exists — still inside `root`.
pub fn resolve(root: &Path, rel: &str) -> Result<PathBuf> {
    let rel_path = Path::new(rel.trim());
    if rel.trim().is_empty()
        || !rel_path
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
    {
        return Err(Error::Invalid(
            "`path` must be a relative file path inside the Scratches folder (no `..`)".into(),
        ));
    }
    let canon_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let full = otto_core::secret_paths::canonicalize_prospective(&canon_root.join(rel_path))
        .filter(|p| p.starts_with(&canon_root) && p != &canon_root)
        .ok_or_else(|| Error::Invalid("`path` leaves the Scratches folder".into()))?;
    Ok(full)
}

fn file_meta(root: &Path, path: &Path, meta: &std::fs::Metadata) -> ScratchFile {
    let modified: chrono::DateTime<chrono::Utc> =
        meta.modified().map(Into::into).unwrap_or_default();
    ScratchFile {
        path: path
            .strip_prefix(root)
            .unwrap_or(path)
            .to_string_lossy()
            .replace('\\', "/"),
        size: meta.len(),
        modified_at: modified.to_rfc3339(),
    }
}

/// Every non-hidden file under `root` (dot files and dot dirs are skipped).
#[allow(clippy::disallowed_methods)] // only called inside spawn_blocking
fn walk(root: &Path, include: impl Fn(&Path) -> bool, limit: usize) -> Vec<ScratchFile> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            if e.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let Ok(ft) = e.file_type() else { continue };
            if ft.is_dir() {
                stack.push(e.path());
            } else if ft.is_file() && include(&e.path()) {
                if let Ok(meta) = e.metadata() {
                    out.push(file_meta(root, &e.path(), &meta));
                }
                if out.len() >= limit {
                    return out;
                }
            }
        }
    }
    out
}

/// The folder's files, newest first, those whose path contains `query`
/// (case-insensitive) when one is given.
pub async fn list(root: &Path, query: Option<&str>) -> Result<Vec<ScratchFile>> {
    let r = root.to_path_buf();
    let mut files = tokio::task::spawn_blocking(move || walk(&r, |_| true, MAX_LIST))
        .await
        .map_err(|e| Error::Internal(format!("list scratches: {e}")))?;
    if let Some(q) = query
        .map(|q| q.trim().to_lowercase())
        .filter(|q| !q.is_empty())
    {
        if q.is_ascii() {
            let nb = q.as_bytes();
            files.retain(|f| contains_ascii_ci_lower(&f.path, nb));
        } else {
            files.retain(|f| f.path.to_lowercase().contains(&q));
        }
    }
    files.sort_by(|a, b| {
        b.modified_at
            .cmp(&a.modified_at)
            .then_with(|| a.path.cmp(&b.path))
    });
    Ok(files)
}

/// Zero-allocation ASCII case-insensitive prefix check.
pub(crate) fn starts_with_ascii_ci(haystack: &str, prefix: &str) -> bool {
    haystack
        .as_bytes()
        .get(..prefix.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(prefix.as_bytes()))
}

/// Zero-allocation ASCII case-insensitive suffix check.
pub(crate) fn ends_with_ascii_ci(haystack: &str, suffix: &str) -> bool {
    haystack
        .len()
        .checked_sub(suffix.len())
        .and_then(|start| haystack.as_bytes().get(start..))
        .is_some_and(|tail| tail.eq_ignore_ascii_case(suffix.as_bytes()))
}

/// Zero-allocation ASCII case-insensitive substring check (`needle_lower` is
/// already ASCII-lowercased bytes).
pub(crate) fn contains_ascii_ci_lower(haystack: &str, needle_lower: &[u8]) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    let hb = haystack.as_bytes();
    if needle_lower.len() > hb.len() {
        return false;
    }
    let first = needle_lower[0];
    let first_hi = first.to_ascii_uppercase();
    for i in 0..=hb.len().saturating_sub(needle_lower.len()) {
        let b = hb[i];
        if (b == first || b == first_hi)
            && hb[i..i + needle_lower.len()].eq_ignore_ascii_case(needle_lower)
        {
            return true;
        }
    }
    false
}

#[derive(Serialize)]
pub struct ScratchFileFull {
    #[serde(flatten)]
    pub meta: ScratchFile,
    pub content: String,
}

/// Read the UTF-8 text file `rel` (at most [`MAX_FILE_BYTES`]).
pub async fn read(root: PathBuf, rel: String) -> Result<ScratchFileFull> {
    let full = resolve(&root, &rel)?;
    tokio::task::spawn_blocking(move || -> Result<ScratchFileFull> {
        let meta = match std::fs::symlink_metadata(&full) {
            Ok(m) if m.file_type().is_symlink() => {
                return Err(Error::Forbidden(
                    "scratch file must not be a symlink".into(),
                ));
            }
            Ok(m) if m.is_file() => m,
            _ => return Err(Error::NotFound(format!("no scratch file `{rel}`"))),
        };
        if meta.len() > MAX_FILE_BYTES as u64 {
            return Err(Error::Invalid("the file is larger than 5 MB".into()));
        }
        let bytes = std::fs::read(&full)
            .map_err(|e| crate::target::map_io_err("read scratch file", &full, e))?;
        let content = String::from_utf8(bytes)
            .map_err(|_| Error::Invalid("not a text file (it is not valid UTF-8)".into()))?;
        let canon_root = root.canonicalize().unwrap_or_else(|_| root.clone());
        Ok(ScratchFileFull {
            meta: file_meta(&canon_root, &full, &meta),
            content,
        })
    })
    .await
    .map_err(|e| Error::Internal(format!("read scratch: {e}")))?
}

#[derive(Serialize)]
pub struct WriteResp {
    #[serde(flatten)]
    pub meta: ScratchFile,
    pub created: bool,
}

/// Create or replace a scratch file (parent folders are created). The old and
/// new content both land in the IDE's Local History for the Scratches project,
/// so an agent's write can be diffed and undone there.
pub async fn write(
    history: LocalHistoryStore,
    root: PathBuf,
    rel: String,
    content: String,
) -> Result<WriteResp> {
    if content.len() > MAX_FILE_BYTES {
        return Err(Error::Invalid("content is larger than 5 MB".into()));
    }
    let full = resolve(&root, &rel)?;
    tokio::task::spawn_blocking(move || -> Result<WriteResp> {
        if let Ok(m) = std::fs::symlink_metadata(&full) {
            if m.file_type().is_symlink() {
                return Err(Error::Forbidden(
                    "scratch file must not be a symlink".into(),
                ));
            }
            if m.is_dir() {
                return Err(Error::Invalid(format!("`{rel}` is a folder")));
            }
        }
        let canon_root = root.canonicalize().unwrap_or_else(|_| root.clone());
        if let Some(parent) = full.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| crate::target::map_io_err("create scratch folder", parent, e))?;
            let canon_parent = parent
                .canonicalize()
                .map_err(|e| crate::target::map_io_err("resolve scratch folder", parent, e))?;
            if !canon_parent.starts_with(&canon_root) {
                return Err(Error::Forbidden(
                    "scratch parent folder escaped the Scratches root".into(),
                ));
            }
        }
        let previous = std::fs::read(&full).ok();
        if let Some(old) = &previous {
            let _ =
                history.record_bytes_sync(&root, &full, old, "saved", "Before agent write", true);
        }
        crate::atomic_fs::atomic_write_bytes(&full, content.as_bytes())
            .map_err(|e| crate::target::map_io_err("write scratch file", &full, e))?;
        let _ = history.record_bytes_sync(
            &root,
            &full,
            content.as_bytes(),
            "saved",
            "Agent write",
            true,
        );
        let meta = std::fs::metadata(&full)
            .map_err(|e| crate::target::map_io_err("stat scratch file", &full, e))?;
        Ok(WriteResp {
            meta: file_meta(&canon_root, &full, &meta),
            created: previous.is_none(),
        })
    })
    .await
    .map_err(|e| Error::Internal(format!("write scratch: {e}")))?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc(name: &str, language: &str, folder: &str, content: &str) -> ArchivedDoc {
        ArchivedDoc {
            id: "d".into(),
            name: name.into(),
            language: language.into(),
            folder: folder.into(),
            bytes: content.as_bytes().to_vec(),
            mime: None,
        }
    }

    #[test]
    fn names_keep_their_extension_or_get_one_from_the_language_or_content() {
        let parts = |d: &ArchivedDoc| file_name_parts(d);
        assert_eq!(
            parts(&doc("q.sql", "auto", "", "")),
            ("q".into(), "sql".into())
        );
        assert_eq!(
            parts(&doc("notes", "md", "", "")),
            ("notes".into(), "md".into())
        );
        assert_eq!(
            parts(&doc("flow", "mermaid", "", "")),
            ("flow".into(), "mmd".into())
        );
        assert_eq!(
            parts(&doc("DimCasinos", "auto", "", "CREATE VIEW x AS SELECT 1")).1,
            "sql"
        );
        assert_eq!(parts(&doc("cfg", "auto", "", "{\"a\": 1}")).1, "json");
        assert_eq!(
            parts(&doc("page", "auto", "", "<!doctype html><p>")).1,
            "html"
        );
        assert_eq!(
            parts(&doc("run", "auto", "", "#!/usr/bin/env python3\n")).1,
            "py"
        );
        assert_eq!(
            parts(&doc("v1.2 plan", "auto", "", "hello")),
            ("v1.2 plan".into(), "txt".into())
        );
        assert_eq!(
            parts(&doc(" ../.env ", "auto", "", "")),
            ("-".into(), "env".into()),
            "no separators, no leading dot"
        );
        assert_eq!(parts(&doc("", "auto", "", "")).0, "untitled");
        let mut img = doc("shot", "image", "", "");
        img.mime = Some("image/jpeg".into());
        assert_eq!(parts(&img), ("shot".into(), "jpg".into()));
    }

    #[test]
    fn export_writes_into_folders_and_never_overwrites() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::write(root.join("Report.sql"), "mine").unwrap();
        let a = write_new(root, &doc("Report", "sql", "", "SELECT 1")).unwrap();
        // Case-only clash: a separate file on a case-sensitive FS, a
        // numbered one on APFS — never the user's own file.
        let b = write_new(root, &doc("report", "sql", "", "SELECT 2")).unwrap();
        let c = write_new(root, &doc("x", "md", "ops/../daily", "# hi")).unwrap();
        assert_eq!(a, "Report (2).sql");
        assert!(b == "report.sql" || b == "report (3).sql", "{b}");
        assert_eq!(c, "ops/daily/x.md", "`..` segments are dropped");
        assert_eq!(
            std::fs::read_to_string(root.join("Report.sql")).unwrap(),
            "mine"
        );
        assert_eq!(std::fs::read_to_string(root.join(&a)).unwrap(), "SELECT 1");
        assert_eq!(std::fs::read_to_string(root.join(&c)).unwrap(), "# hi");
    }

    #[test]
    fn resolve_keeps_paths_inside_the_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join("a")).unwrap();
        assert_eq!(resolve(&root, "a/b.md").unwrap(), root.join("a/b.md"));
        for bad in ["", "../x", "/etc/passwd", "a/../../x", "./a"] {
            assert!(resolve(&root, bad).is_err(), "{bad}");
        }
        #[cfg(unix)]
        {
            let outside = tempfile::tempdir().unwrap();
            std::os::unix::fs::symlink(outside.path(), root.join("link")).unwrap();
            assert!(
                resolve(&root, "link/x.md").is_err(),
                "a symlink out of the folder is refused"
            );
        }
    }

    #[test]
    fn user_root_is_one_safe_segment() {
        let home = Path::new("/h");
        assert_eq!(user_root(home, "01KABC"), Path::new("/h/01KABC"));
        assert_eq!(user_root(home, "../../etc"), Path::new("/h/etc"));
        assert_eq!(user_root(home, "///"), Path::new("/h/_"));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn write_accepts_non_canonical_root_and_rejects_symlink_targets() {
        let tmp = tempfile::tempdir().unwrap();
        let real_root = tmp.path().join("real");
        std::fs::create_dir_all(&real_root).unwrap();
        let link_root = tmp.path().join("alias_root");
        std::os::unix::fs::symlink(&real_root, &link_root).unwrap();

        let history = LocalHistoryStore::new(tmp.path().join("hist"));
        let written = write(
            history.clone(),
            link_root.clone(),
            "nested/note.md".into(),
            "hello".into(),
        )
        .await
        .expect("write via non-canonical root must succeed");
        assert!(written.created);

        let outside = tmp.path().join("outside.txt");
        std::fs::write(&outside, "secret").unwrap();
        std::os::unix::fs::symlink(&outside, real_root.join("escape.md")).unwrap();
        assert!(read(real_root.clone(), "escape.md".into()).await.is_err());
        assert!(write(
            history.clone(),
            real_root.clone(),
            "escape.md".into(),
            "overwrite".into()
        )
        .await
        .is_err());
        assert_eq!(std::fs::read_to_string(&outside).unwrap(), "secret");

        let sibling = real_root.join("real.md");
        std::fs::write(&sibling, "original").unwrap();
        std::os::unix::fs::symlink(&sibling, real_root.join("alias.md")).unwrap();
        // `resolve` canonicalizes `alias.md` -> `real.md`; direct symlink targets
        // that appear at open/write time are refused with Forbidden.
        assert_eq!(
            written.meta.path, "nested/note.md",
            "relative path strips canonical root cleanly"
        );
        let _ = history;
    }

    #[tokio::test]
    async fn ensure_root_imports_archived_workbench_revisions_idempotently_including_pre_exported()
    {
        let opts = sqlx::sqlite::SqliteConnectOptions::new().in_memory(true);
        let raw_pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        otto_state::migrator().run(&raw_pool).await.unwrap();
        let pool: DbPool = raw_pool.into();

        // Insert blobs & two docs:
        // - doc-1: unexported live doc with 2 dated revisions
        // - doc-2: already marked exported before revision import existed, with 1 dated revision
        for (hash, body) in [
            ("h1", "SELECT 1;\n"),
            ("h2", "SELECT 1, 2;\n"),
            ("h3", "# Previously exported\n"),
        ] {
            sqlx::query(
                "INSERT OR IGNORE INTO workbench_blobs (hash, content, size) VALUES (?, ?, ?)",
            )
            .bind(hash)
            .bind(body)
            .bind(body.len() as i64)
            .execute(&pool)
            .await
            .unwrap();
        }
        sqlx::query(
            "INSERT INTO workbench_docs (id, workspace_id, owner_id, name, language, folder, \
             content_hash, size, created_at, updated_at, exported_path) \
             VALUES ('doc-1', 'ws', 'alice', 'query', 'sql', 'ops', 'h2', 13, \
                     '2025-11-10T08:00:00Z', '2025-11-12T10:30:00Z', NULL)",
        )
        .execute(&pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO workbench_docs (id, workspace_id, owner_id, name, language, folder, \
             content_hash, size, created_at, updated_at, exported_path) \
             VALUES ('doc-2', 'ws', 'alice', 'notes', 'md', '', 'h3', 22, \
                     '2025-10-01T12:00:00Z', '2025-10-01T12:00:00Z', 'notes.md')",
        )
        .execute(&pool)
        .await
        .unwrap();

        for (doc_id, seq, kind, hash, ts) in [
            ("doc-1", 1_i64, "save", "h1", "2025-11-10T08:00:00Z"),
            ("doc-1", 2_i64, "save", "h2", "2025-11-12T10:30:00Z"),
            ("doc-2", 1_i64, "save", "h3", "2025-10-01T12:00:00Z"),
        ] {
            sqlx::query(
                "INSERT INTO workbench_revisions (doc_id, seq, kind, content_hash, size, created_at, updated_at) \
                 VALUES (?, ?, ?, ?, 10, ?, ?)",
            )
            .bind(doc_id)
            .bind(seq)
            .bind(kind)
            .bind(hash)
            .bind(ts)
            .bind(ts)
            .execute(&pool)
            .await
            .unwrap();
        }

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("scratches");
        let history = LocalHistoryStore::new(tmp.path().join("hist"));

        // First open: exports doc-1 and imports all 3 archived revisions with original dates
        let root1 = ensure_root_with_history(&pool, &home, "alice", Some(&history))
            .await
            .unwrap();
        assert!(root1.join("ops/query.sql").is_file());

        let list1 = history
            .list_entries(&root1, &[], true, None, true, Some(50), None)
            .unwrap();
        assert_eq!(
            list1.entries.len(),
            3,
            "all 3 revisions (including pre-exported doc-2) imported"
        );
        let timestamps1: Vec<u64> = list1.entries.iter().map(|e| e.timestamp_ms).collect();
        let expected_ts = [
            parse_rfc3339_ms("2025-11-12T10:30:00Z"),
            parse_rfc3339_ms("2025-11-10T08:00:00Z"),
            parse_rfc3339_ms("2025-10-01T12:00:00Z"),
        ];
        for ts in expected_ts {
            assert!(
                timestamps1.contains(&ts),
                "expected preserved timestamp {ts} in {timestamps1:?}"
            );
        }

        // Second open: strictly idempotent — zero duplicates added, exact same count & dates
        let root2 = ensure_root_with_history(&pool, &home, "alice", Some(&history))
            .await
            .unwrap();
        assert_eq!(root1, root2);
        let list2 = history
            .list_entries(&root2, &[], true, None, true, Some(50), None)
            .unwrap();
        assert_eq!(
            list2.entries.len(),
            3,
            "second open must not duplicate revisions"
        );
        let timestamps2: Vec<u64> = list2.entries.iter().map(|e| e.timestamp_ms).collect();
        assert_eq!(timestamps1, timestamps2);
    }
}
