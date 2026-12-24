//! `GET /api/v1/fs/browse` — daemon-side filesystem browser for folder pickers.
//! `GET /api/v1/fs/read`   — read a file's contents (read-only, ~400KB cap).
//! `GET /api/v1/fs/raw`    — serve allowlisted inline image/PDF media (16 MiB cap).
//! `GET /api/v1/fs/stat`   — does a path exist, and is it a folder (no listing).
//!
//! All four require root or Agents/Edit (see `policy.rs`) and use the
//! filesystem permissions of the OS account running ottod. Paths are
//! canonicalized; non-root callers are additionally refused Otto's data dir and
//! the credential locations in [`sandbox`] (see `non_root_fs_denied`). Existing token
//! endpoint scopes remain enforced by the server middleware. Browsing returns
//! metadata; reading returns bounded regular-file content, never device/FIFO data.

use axum::body::Body;
use axum::extract::{Query, State};
use axum::http::{header, StatusCode};
use axum::response::Response;
use axum::Json;
use serde::{Deserialize, Serialize};

use crate::auth::CurrentUser;
use crate::error::{ApiError, ApiResult};
use crate::state::ServerCtx;
use otto_core::Error;

pub(crate) mod sandbox {
    //! Secret-store checks for the session artifact endpoint, also applied to
    //! NON-root callers of `/fs/browse` and `/fs/read` (`non_root_fs_denied`).
    //! Input paths have already been canonicalized (symlinks + `..` resolved).

    //! The lists themselves live in [`otto_core::secret_paths`] so the vault
    //! root/asset guard refuses exactly the same set.

    pub(crate) use otto_core::secret_paths::{is_denied_dir, is_denied_file};
}

fn is_missing_err(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    )
}

/// Keep OS errors actionable, rather than turning denied access into "not found".
fn filesystem_error(action: &str, path: &std::path::Path, error: std::io::Error) -> ApiError {
    let message = format!("cannot {action} {}: {error}", path.display());
    ApiError(match error.kind() {
        std::io::ErrorKind::PermissionDenied => {
            Error::Forbidden(format!("OS permission denied: {message}"))
        }
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => {
            Error::NotFound(message)
        }
        _ => Error::Invalid(message),
    })
}

#[derive(Deserialize)]
pub struct BrowseParams {
    /// Absolute path or one starting with `~`. Empty/absent → home dir.
    path: Option<String>,
    /// When `true` (or `1`), include regular files in addition to directories.
    /// Defaults to false so existing callers (GraphView/FolderPicker) are unaffected.
    #[serde(default)]
    files: bool,
    /// Case-insensitive substring of the entry name, before applying the cap.
    name_filter: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct FsEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub is_git_repo: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct FsBrowse {
    /// The canonical path that was browsed.
    pub path: String,
    /// Parent directory path, or null at the filesystem root.
    pub parent: Option<String>,
    /// True when the browsed directory is ITSELF a git repo. Lets a `gitOnly`
    /// folder-picker offer "use this folder" once you've descended into a repo
    /// (otherwise you could only pick a repo from its parent listing).
    pub is_git_repo: bool,
    /// Directory entries (sorted: dirs first, then files, case-insensitively).
    pub entries: Vec<FsEntry>,
    /// A further eligible entry exists. Exactly one full page can be complete.
    pub truncated: bool,
}

/// `GET /api/v1/fs/stat` — one path's existence and kind, WITHOUT listing it.
/// The typed-folder pre-checks (New Session, first-run coach, onboarding) only
/// need "is this an existing folder?": `/fs/browse` read every entry and probed
/// `<entry>/.git` per child for that, seconds on `~` or a monorepo root, and
/// held one of the four picker listing permits meanwhile (S14-306).
#[derive(Debug, Clone, Serialize)]
pub struct FsStat {
    /// Whether the path exists on disk (always `true` unless `allow_missing=true`).
    pub exists: bool,
    /// The canonical path (symlinks and `..` resolved, `~` expanded), or the expanded path when missing.
    pub path: String,
    /// True for a directory (a symlink to one counts, as on open).
    pub is_dir: bool,
    /// True when the directory is itself a git repo (has a `.git` directory).
    pub is_git_repo: bool,
    /// Opaque: another value once the file was written ([`file_version`]).
    /// Files only.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

#[derive(Deserialize)]
pub struct StatParams {
    path: String,
    #[serde(default)]
    allow_missing: Option<String>,
}

#[derive(Deserialize)]
pub struct ReadParams {
    /// Absolute path or one starting with `~`.
    path: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct FsRead {
    /// The canonical path that was read.
    pub path: String,
    /// File contents (UTF-8). Empty string when `truncated` is true and binary
    /// check triggered.
    pub content: String,
    /// Language hint derived from file extension (e.g. "rust", "typescript").
    pub language: String,
    /// True when the file was larger than ~400 KB or appeared binary.
    pub truncated: bool,
    /// `/fs/read`: the [`FsStat::version`] taken before the content was read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

/// Tells one content of a file from the next without reading it: its
/// modification time and size. `None` for anything but a regular file.
fn file_version(metadata: &std::fs::Metadata) -> Option<String> {
    if !metadata.is_file() {
        return None;
    }
    let modified = metadata.modified().ok()?;
    let at = modified
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    Some(format!("{at:x}-{:x}", metadata.len()))
}

/// [`otto_core::paths::expand_home_strict`] (`~`, `~/…`; `~user/…` refused)
/// as a 400.
fn expand_home(path: &str) -> ApiResult<std::path::PathBuf> {
    otto_core::paths::expand_home_strict(path).map_err(|e| ApiError(Error::Invalid(e)))
}

/// Simple extension → language hint used by the front-end syntax highlighter.
pub(crate) fn lang_from_path(path: &std::path::Path) -> String {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();
    match ext.as_str() {
        "rs" => "rust",
        "ts" | "tsx" => "typescript",
        "js" | "jsx" => "javascript",
        "svelte" | "html" | "vue" | "xml" => "xml",
        "css" => "css",
        "scss" => "scss",
        "json" => "json",
        "md" => "markdown",
        "py" => "python",
        "go" => "go",
        "java" => "java",
        "kt" => "kotlin",
        "swift" => "swift",
        "c" | "h" => "c",
        "cpp" | "hpp" => "cpp",
        "cs" => "csharp",
        "rb" => "ruby",
        "php" => "php",
        "sh" | "bash" | "zsh" => "bash",
        "yml" | "yaml" => "yaml",
        "toml" => "ini",
        "sql" => "sql",
        _ => "",
    }
    .to_string()
}

/// Request lifetime is separate from the lifetime of an in-flight OS syscall.
struct BrowseCancel(std::sync::Arc<std::sync::atomic::AtomicBool>);
impl Drop for BrowseCancel {
    fn drop(&mut self) {
        self.0.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Run blocking filesystem work under `admission` (busy → 409), a `deadline`
/// (→ 504) and a cancel flag the request's drop sets. Shared with the
/// session-scoped Files routes (`session_files`).
pub(crate) async fn filesystem_work<T, F>(
    admission: std::sync::Arc<tokio::sync::Semaphore>,
    deadline: std::time::Duration,
    work: F,
) -> ApiResult<T>
where
    T: Send + 'static,
    F: FnOnce(std::sync::Arc<std::sync::atomic::AtomicBool>) -> ApiResult<T> + Send + 'static,
{
    let permit = admission.try_acquire_owned().map_err(|_| {
        ApiError(Error::Conflict(
            "Filesystem access is busy. Retry shortly.".into(),
        ))
    })?;
    let cancel = BrowseCancel(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(
        false,
    )));
    let flag = cancel.0.clone();
    let task = tokio::task::spawn_blocking(move || {
        // A canceled/timed-out request cannot release capacity while its actual
        // blocking operation is still running. There is no unbounded task queue.
        let _permit = permit;
        work(flag)
    });
    match tokio::time::timeout(deadline, task).await {
        Ok(Ok(result)) => result,
        Ok(Err(error)) => Err(ApiError(Error::Internal(format!(
            "Filesystem task failed: {error}"
        )))),
        Err(_) => Err(ApiError(Error::Upstream(
            "Filesystem access timed out. Retry or choose another path.".into(),
        ))),
    }
}

pub(crate) fn browse_canceled(flag: &std::sync::atomic::AtomicBool) -> ApiResult<()> {
    if flag.load(std::sync::atomic::Ordering::Relaxed) {
        Err(ApiError(Error::Conflict("Folder browsing canceled".into())))
    } else {
        Ok(())
    }
}

/// Resolve `raw` once and enforce the non-root protected-dir / denied-file
/// policy on that exact canonical path, returning `Ok(Some(canonical))` so
/// `/fs/browse` and `/fs/stat` operate directly on the verified `PathBuf` with
/// zero double-`canonicalize` TOCTOU window (matching `/fs/read`).
fn non_root_fs_denied(raw: &str) -> ApiResult<Option<std::path::PathBuf>> {
    use std::path::Path;
    let expanded = expand_home(if raw.is_empty() { "~" } else { raw })?;
    // A path that doesn't resolve is left to the handler's own error.
    let Ok(canonical) = Path::new(&expanded).canonicalize() else {
        return Ok(None);
    };
    non_root_canonical_denied(&canonical)?;
    Ok(Some(canonical))
}

/// [`non_root_canonical_denied`] checks an ALREADY-canonicalized path so
/// `/fs/browse`, `/fs/stat`, and `/fs/read` validate the exact path they open
/// with zero double-`canonicalize` TOCTOU window.
fn non_root_canonical_denied(canonical: &std::path::Path) -> ApiResult<()> {
    use otto_core::secret_paths as sp;
    if sp::in_protected_dir(canonical) || sp::is_denied_file(canonical) {
        return Err(ApiError(Error::Forbidden(format!(
            "{} holds credentials or Otto's own state; only the root user can open it",
            canonical.display()
        ))));
    }
    Ok(())
}

pub(crate) const MAX_BROWSE_ENTRIES: usize = 5_000;

/// `GET /api/v1/fs/browse?path=<abs-or-~-path>[&files=true][&name_filter=...]`
pub async fn browse(
    CurrentUser(user): CurrentUser,
    Query(params): Query<BrowseParams>,
) -> ApiResult<Json<FsBrowse>> {
    let restricted = !user.is_root;
    static ADMISSION: std::sync::OnceLock<std::sync::Arc<tokio::sync::Semaphore>> =
        std::sync::OnceLock::new();
    let admission = ADMISSION
        .get_or_init(|| std::sync::Arc::new(tokio::sync::Semaphore::new(4)))
        .clone();
    filesystem_work(
        admission,
        std::time::Duration::from_secs(10),
        move |cancel| {
            let verified = if restricted {
                non_root_fs_denied(params.path.as_deref().unwrap_or(""))?
            } else {
                None
            };
            browse_sync_with(params, verified, &cancel)
        },
    )
    .await
    .map(Json)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)] // sync helper: browse runs it via filesystem_work (blocking pool)
fn browse_sync(
    params: BrowseParams,
    cancel: &std::sync::atomic::AtomicBool,
) -> ApiResult<FsBrowse> {
    browse_sync_with(params, None, cancel)
}

#[allow(clippy::disallowed_methods)] // sync helper: browse runs it via filesystem_work (blocking pool)
fn browse_sync_with(
    params: BrowseParams,
    verified_canonical: Option<std::path::PathBuf>,
    cancel: &std::sync::atomic::AtomicBool,
) -> ApiResult<FsBrowse> {
    browse_canceled(cancel)?;
    let canonical = match verified_canonical {
        Some(c) => c,
        None => {
            let raw = params
                .path
                .as_deref()
                .filter(|p| !p.is_empty())
                .unwrap_or("~");
            let expanded = expand_home(raw)?;
            let target = std::path::Path::new(&expanded);
            target
                .canonicalize()
                .map_err(|e| filesystem_error("access directory", target, e))?
        }
    };
    let metadata = std::fs::metadata(&canonical)
        .map_err(|e| filesystem_error("access directory", &canonical, e))?;
    if !metadata.is_dir() {
        return Err(ApiError(Error::Invalid(format!(
            "not a directory: {}",
            canonical.display()
        ))));
    }
    browse_canceled(cancel)?;

    let path_str = canonical.to_string_lossy().into_owned();

    // Parent: None at filesystem root ("/").
    let parent = canonical.parent().map(|p| p.to_string_lossy().into_owned());

    let filter = params.name_filter.unwrap_or_default().trim().to_lowercase();
    let mut truncated = false;
    let mut dirs: Vec<FsEntry> = Vec::new();
    let mut files: Vec<FsEntry> = Vec::new();
    let read_dir = std::fs::read_dir(&canonical)
        .map_err(|e| filesystem_error("list directory", &canonical, e))?;

    for entry_res in read_dir {
        browse_canceled(cancel)?;
        let Ok(entry) = entry_res else { continue };
        let name = entry.file_name().to_string_lossy().into_owned();
        if !filter.is_empty() && !name.to_lowercase().contains(&filter) {
            continue;
        }
        let entry_path = entry.path();
        let file_type = match entry.file_type() {
            Ok(ft) if ft.is_symlink() => match std::fs::metadata(&entry_path) {
                Ok(metadata) => metadata.file_type(),
                Err(_) => continue,
            },
            Ok(ft) => ft,
            Err(_) => continue,
        };
        if !(file_type.is_dir() || (file_type.is_file() && params.files)) {
            continue;
        }
        if dirs.len() + files.len() >= MAX_BROWSE_ENTRIES {
            truncated = true;
            break;
        }
        let entry_path_str = entry_path.to_string_lossy().into_owned();
        if file_type.is_dir() {
            let skip_git = matches!(
                name.as_str(),
                "node_modules"
                    | "target"
                    | ".git"
                    | ".hg"
                    | ".svn"
                    | "dist"
                    | "build"
                    | "__pycache__"
            );
            let is_git_repo = !skip_git && entry_path.join(".git").is_dir();
            dirs.push(FsEntry {
                name,
                path: entry_path_str,
                is_dir: true,
                is_git_repo,
            });
        } else {
            files.push(FsEntry {
                name,
                path: entry_path_str,
                is_dir: false,
                is_git_repo: false,
            });
        }
    }

    // Sort each group case-insensitively, then concatenate dirs before files.
    dirs.sort_by_cached_key(|a| a.name.to_lowercase());
    files.sort_by_cached_key(|a| a.name.to_lowercase());
    dirs.extend(files);

    // Whether the browsed directory is itself a git repo (so the picker can let
    // you select it once you've navigated inside).
    let is_git_repo = canonical.join(".git").is_dir();

    browse_canceled(cancel)?;
    Ok(FsBrowse {
        path: path_str,
        parent,
        is_git_repo,
        entries: dirs,
        truncated,
    })
}

fn stat_admission() -> std::sync::Arc<tokio::sync::Semaphore> {
    static ADMISSION: std::sync::OnceLock<std::sync::Arc<tokio::sync::Semaphore>> =
        std::sync::OnceLock::new();
    ADMISSION
        .get_or_init(|| std::sync::Arc::new(tokio::sync::Semaphore::new(8)))
        .clone()
}

/// `GET /api/v1/fs/stat?path=<abs-or-~-path>[&allow_missing=1]` — see [`FsStat`].
/// A missing path (or `ENOTDIR` when traversing through a file) is 404 unless
/// `allow_missing=true|1`, which returns `200 OK` with `{ exists: false, ... }`.
pub async fn stat(
    CurrentUser(user): CurrentUser,
    Query(params): Query<StatParams>,
) -> ApiResult<Json<FsStat>> {
    let restricted = !user.is_root;
    let allow_missing = matches!(params.allow_missing.as_deref(), Some("1" | "true"));
    filesystem_work(
        stat_admission(),
        std::time::Duration::from_secs(5),
        move |_| {
            let verified = if restricted {
                non_root_fs_denied(&params.path)?
            } else {
                None
            };
            stat_sync_with(&params.path, verified, allow_missing)
        },
    )
    .await
    .map(Json)
}

pub use otto_core::path_resolve::{FsResolveRequest, FsResolveResponse, FsResolveResult};

/// `POST /api/v1/fs/resolve` — batched path verification for terminal/chat links.
pub async fn resolve(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Json(req): Json<FsResolveRequest>,
) -> ApiResult<Json<FsResolveResponse>> {
    if req.candidates.len() > otto_core::path_resolve::MAX_RESOLVE_CANDIDATES {
        return Err(ApiError(Error::Invalid(
            "at most 128 candidates per request".into(),
        )));
    }
    let restricted = !user.is_root;
    let transcript = match req.session_id.as_ref().filter(|_| req.search) {
        Some(id) => crate::transcript::places::transcript_for(&ctx, &user, id).await,
        None => None,
    };
    filesystem_work(
        stat_admission(),
        std::time::Duration::from_secs(5),
        move |_| {
            let places = transcript
                .as_deref()
                .and_then(crate::transcript::places::read_places);
            let context = otto_core::path_resolve::ResolveContext {
                work_dirs: places.as_ref().map_or_else(Vec::new, |p| p.repos.clone()),
                recent: places.as_ref().map(|p| p.recent.clone()),
                repo_files: Some(&otto_ide::target::complete::repo_files),
            };
            Ok(otto_core::path_resolve::resolve_candidates_with(
                req, restricted, &context,
            ))
        },
    )
    .await
    .map(Json)
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)] // sync helper: stat runs it via filesystem_work (blocking pool)
fn stat_sync(raw: &str) -> ApiResult<FsStat> {
    stat_sync_with(raw, None, false)
}

#[allow(clippy::disallowed_methods)] // sync helper: stat runs it via filesystem_work (blocking pool)
fn stat_sync_with(
    raw: &str,
    verified_canonical: Option<std::path::PathBuf>,
    allow_missing: bool,
) -> ApiResult<FsStat> {
    if raw.trim().is_empty() {
        return Err(ApiError(Error::Invalid("path is required".into())));
    }
    let missing_stat = |p: &std::path::Path| FsStat {
        exists: false,
        path: p.to_string_lossy().into_owned(),
        is_dir: false,
        is_git_repo: false,
        version: None,
    };
    let canonical = match verified_canonical {
        Some(c) => c,
        None => {
            let expanded = expand_home(raw.trim())?;
            let target = std::path::Path::new(&expanded);
            match target.canonicalize() {
                Ok(c) => c,
                Err(e) if allow_missing && is_missing_err(&e) => {
                    return Ok(missing_stat(target));
                }
                Err(e) => return Err(filesystem_error("access", target, e)),
            }
        }
    };
    let metadata = match std::fs::metadata(&canonical) {
        Ok(m) => m,
        Err(e) if allow_missing && is_missing_err(&e) => {
            return Ok(missing_stat(&canonical));
        }
        Err(e) => return Err(filesystem_error("access", &canonical, e)),
    };
    let is_dir = metadata.is_dir();
    Ok(FsStat {
        exists: true,
        path: canonical.to_string_lossy().into_owned(),
        is_dir,
        is_git_repo: is_dir && canonical.join(".git").is_dir(),
        version: file_version(&metadata),
    })
}

/// Max file size we'll serve in full (~400 KB).
pub(crate) const MAX_READ_BYTES: u64 = 400 * 1024;
/// Number of bytes to probe for binary detection (NUL character check).
pub(crate) const BINARY_PROBE_BYTES: usize = 8 * 1024;

/// `GET /api/v1/fs/read?path=<abs-or-~-path>`
pub async fn read_file(
    CurrentUser(user): CurrentUser,
    Query(params): Query<ReadParams>,
) -> ApiResult<Json<FsRead>> {
    let restricted = !user.is_root;
    static ADMISSION: std::sync::OnceLock<std::sync::Arc<tokio::sync::Semaphore>> =
        std::sync::OnceLock::new();
    let admission = ADMISSION
        .get_or_init(|| std::sync::Arc::new(tokio::sync::Semaphore::new(4)))
        .clone();
    filesystem_work(
        admission,
        std::time::Duration::from_secs(10),
        move |cancel| {
            browse_canceled(&cancel)?;
            // The deny check runs inside `read_file_sync`, on the canonical
            // path it opens (one resolution — S8-09).
            let result = read_file_sync(&params.path, restricted);
            browse_canceled(&cancel)?;
            result
        },
    )
    .await
    .map(Json)
}

fn read_file_sync(path: &str, restricted: bool) -> ApiResult<FsRead> {
    let expanded = expand_home(path)?;
    let target = std::path::Path::new(&expanded);
    let canonical = target
        .canonicalize()
        .map_err(|e| filesystem_error("resolve file", target, e))?;
    if restricted {
        non_root_canonical_denied(&canonical)?;
    }
    let metadata = std::fs::metadata(&canonical)
        .map_err(|e| filesystem_error("inspect file", &canonical, e))?;
    if !metadata.is_file() {
        return Err(ApiError(Error::Invalid(format!(
            "not a regular file: {}",
            canonical.display()
        ))));
    }
    let version = file_version(&metadata);
    let path_str = canonical.to_string_lossy().into_owned();
    let language = lang_from_path(&canonical);
    let raw_bytes = read_at_most(&canonical, (MAX_READ_BYTES + 1) as usize)
        .map_err(|e| filesystem_error("read file", &canonical, e))?;
    let truncated_by_size = raw_bytes.len() > MAX_READ_BYTES as usize;

    // Binary detection: NUL byte in first BINARY_PROBE_BYTES.
    let probe_len = raw_bytes.len().min(BINARY_PROBE_BYTES);
    if raw_bytes[..probe_len].contains(&0u8) {
        return Ok(FsRead {
            path: path_str,
            content: String::new(),
            language,
            truncated: true,
            version,
        });
    }

    // Convert to UTF-8 (lossy so we never 500 on weird encodings).
    let content_full = String::from_utf8_lossy(&raw_bytes).into_owned();

    // If we read more than the cap, trim to MAX_READ_BYTES worth.
    let truncated_by_size = truncated_by_size || content_full.len() > MAX_READ_BYTES as usize;
    let content = if truncated_by_size {
        // Trim to MAX_READ_BYTES at a char boundary.
        let max = MAX_READ_BYTES as usize;
        if content_full.len() > max {
            let mut end = max;
            while end > 0 && !content_full.is_char_boundary(end) {
                end -= 1;
            }
            content_full[..end].to_string()
        } else {
            content_full
        }
    } else {
        content_full
    };

    Ok(FsRead {
        path: path_str,
        content,
        language,
        truncated: truncated_by_size,
        version,
    })
}

/// Read at most `limit` bytes from a file.
pub(crate) fn read_at_most(path: &std::path::Path, limit: usize) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    // A path can change between metadata and open. Nonblocking open avoids a
    // replaced FIFO hanging a worker; verify the actual open handle as well.
    // `path` is canonical, so its last component is never a symlink: refuse
    // one that appeared since (a swap after the deny check, S8-09).
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(
            (rustix::fs::OFlags::NONBLOCK | rustix::fs::OFlags::NOFOLLOW).bits() as i32,
        );
    }
    let file = options.open(path)?;
    if !file.metadata()?.is_file() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "not a regular file",
        ));
    }
    let mut buf = Vec::with_capacity(limit.min(64 * 1024));
    file.take(limit as u64).read_to_end(&mut buf)?;
    Ok(buf)
}

/// Hard cap for `GET /api/v1/fs/raw` (16 MiB).
pub(crate) const MAX_RAW_BYTES: u64 = 16 * 1024 * 1024;

/// Strict sandbox CSP applied to all `/fs/raw` responses (prevents script
/// execution in inline SVG/PDF previews).
const RAW_CSP: &str =
    "sandbox; default-src 'none'; img-src 'self' data:; style-src 'unsafe-inline'";

/// Allowlisted MIME types for `GET /api/v1/fs/raw`, matched strictly by
/// lowercase file extension. Everything else returns `415 Unsupported Media Type`.
pub(crate) fn raw_mime_for_path(path: &std::path::Path) -> Option<&'static str> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())?
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        "avif" => Some("image/avif"),
        "bmp" => Some("image/bmp"),
        "ico" => Some("image/x-icon"),
        "svg" => Some("image/svg+xml"),
        "pdf" => Some("application/pdf"),
        _ => None,
    }
}

/// Files that `/fs/raw` refuses unconditionally — even for the root user:
/// Otto's SQLite DB, secret sidecars, private keys/certs, and everything in
/// [`otto_core::secret_paths::is_denied_file`].
fn is_raw_denied_file(canonical: &std::path::Path) -> bool {
    let name = canonical
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    name.starts_with("otto.db")
        || name.starts_with("secrets")
        || name.ends_with(".key")
        || name.ends_with(".pem")
        || otto_core::secret_paths::is_denied_file(canonical)
}

/// Canonicalizes `p` when present and folds away macOS `/System/Volumes/Data`
/// firmlinks so prefix comparisons agree across spellings.
#[allow(clippy::disallowed_methods)] // sync helper: runs on the blocking pool
fn canon_folded(p: &std::path::Path) -> std::path::PathBuf {
    let resolved = p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
    otto_core::secret_paths::strip_firmlink(&resolved)
}

/// Media subtrees inside otherwise-protected directories (`data_dir`,
/// `~/.gemini`, `~/.config`) that `/fs/raw` explicitly permits for inline
/// conversation/artifact previews:
/// - `<data_dir>/snips/<file...>`
/// - `<data_dir>/sessions/<safe_sid>/inbox/<file...>` (never session logs/tokens)
/// - `<data_dir>/e2e-transcripts/<file...>`
/// - `~/.gemini/antigravity*/brain/<file...>`
/// - `~/.config/antigravity/brain/<file...>`
#[allow(clippy::disallowed_methods)] // sync helper: runs on the blocking pool
fn is_in_safe_media_subtree(canonical: &std::path::Path, data_dirs: &[std::path::PathBuf]) -> bool {
    use std::path::Component;
    let folded = otto_core::secret_paths::strip_firmlink(canonical);
    for base in data_dirs {
        let snips = base.join("snips");
        if folded.starts_with(&snips) && folded != snips {
            return true;
        }
        let e2e = base.join("e2e-transcripts");
        if folded.starts_with(&e2e) && folded != e2e {
            return true;
        }
        if let Ok(rel) = folded.strip_prefix(base.join("sessions")) {
            let mut comps = rel.components();
            if let (
                Some(Component::Normal(sid)),
                Some(Component::Normal(inbox)),
                Some(Component::Normal(_)),
            ) = (comps.next(), comps.next(), comps.next())
            {
                if inbox == "inbox"
                    && otto_core::paths::safe_component(&sid.to_string_lossy()).is_some()
                {
                    return true;
                }
            }
        }
    }
    if let Some(home) = otto_core::secret_paths::home_dir() {
        if let Ok(rel) = folded.strip_prefix(home.join(".gemini")) {
            let mut comps = rel.components();
            if let (
                Some(Component::Normal(app_dir)),
                Some(Component::Normal(brain)),
                Some(Component::Normal(_)),
            ) = (comps.next(), comps.next(), comps.next())
            {
                if app_dir.to_string_lossy().starts_with("antigravity") && brain == "brain" {
                    return true;
                }
            }
        }
        if let Ok(rel) = folded.strip_prefix(home.join(".config/antigravity/brain")) {
            if matches!(rel.components().next(), Some(Component::Normal(_))) {
                return true;
            }
        }
    }
    false
}

fn build_raw_response(mime: &'static str, bytes: Vec<u8>) -> ApiResult<Response> {
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, mime)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CONTENT_SECURITY_POLICY, RAW_CSP)
        .header(header::CACHE_CONTROL, "private, max-age=300")
        .body(Body::from(bytes))
        .map_err(|e| ApiError(Error::Internal(format!("response build: {e}"))))
}

/// `GET /api/v1/fs/raw?path=<abs-or-~-path>` — inline image/PDF preview with
/// strict extension MIME allowlist, secret/state refusal, workspace/media-dir
/// confinement, `nosniff`, and `CSP: sandbox`.
pub async fn raw_file(
    State(ctx): State<ServerCtx>,
    CurrentUser(user): CurrentUser,
    Query(params): Query<ReadParams>,
) -> ApiResult<Response> {
    if params.path.trim().is_empty() {
        return Err(ApiError(Error::Invalid("path is required".into())));
    }
    let restricted = !user.is_root;
    let mut raw_allowed_roots: Vec<String> = Vec::new();
    if restricted {
        let ws_rows = ctx
            .workspaces
            .list_for_user(&user.id)
            .await
            .map_err(ApiError)?;
        let member_ws_ids: std::collections::HashSet<_> =
            ws_rows.iter().map(|(w, _)| w.id.clone()).collect();
        for (w, _) in &ws_rows {
            if !w.root_path.trim().is_empty() {
                raw_allowed_roots.push(w.root_path.clone());
            }
        }
        if let Ok(repos) = ctx.git_store.list_all_repos().await {
            for r in repos {
                if member_ws_ids.contains(&r.workspace_id) && !r.path.trim().is_empty() {
                    raw_allowed_roots.push(r.path);
                }
            }
        }
        let scopes: Vec<_> = member_ws_ids
            .iter()
            .map(|wid| otto_state::SessionScope {
                workspace_id: wid.clone(),
                owner: None,
            })
            .collect();
        if !scopes.is_empty() {
            if let Ok(sessions) = ctx
                .manager
                .list_filtered(&scopes, &otto_state::SessionListFilter::default())
                .await
            {
                for s in sessions {
                    if !s.cwd.trim().is_empty() {
                        raw_allowed_roots.push(s.cwd);
                    }
                }
            }
        }
    }
    let data_dir = ctx.data_dir.clone();
    static ADMISSION: std::sync::OnceLock<std::sync::Arc<tokio::sync::Semaphore>> =
        std::sync::OnceLock::new();
    let admission = ADMISSION
        .get_or_init(|| std::sync::Arc::new(tokio::sync::Semaphore::new(8)))
        .clone();
    let (mime, bytes) = filesystem_work(
        admission,
        std::time::Duration::from_secs(10),
        move |cancel| {
            browse_canceled(&cancel)?;
            let out = raw_file_sync(&params.path, restricted, &data_dir, &raw_allowed_roots);
            browse_canceled(&cancel)?;
            out
        },
    )
    .await?;
    build_raw_response(mime, bytes)
}

#[allow(clippy::disallowed_methods)] // sync helper: raw_file runs it via filesystem_work (blocking pool)
fn raw_file_sync(
    raw_path: &str,
    restricted: bool,
    data_dir: &std::path::Path,
    allowed_roots: &[String],
) -> ApiResult<(&'static str, Vec<u8>)> {
    if raw_path.trim().is_empty() {
        return Err(ApiError(Error::Invalid("path is required".into())));
    }
    let expanded = expand_home(raw_path.trim())?;
    let target = std::path::Path::new(&expanded);
    let canonical = target
        .canonicalize()
        .map_err(|e| filesystem_error("resolve file", target, e))?;

    if is_raw_denied_file(&canonical) {
        return Err(ApiError(Error::Forbidden(format!(
            "{} holds credentials or Otto's own state and cannot be served",
            canonical.display()
        ))));
    }

    let mut data_dirs = vec![canon_folded(data_dir)];
    for d in otto_core::secret_paths::otto_data_dirs() {
        if !data_dirs.contains(&d) {
            data_dirs.push(d);
        }
    }
    let folded_canonical = otto_core::secret_paths::strip_firmlink(&canonical);
    let in_safe_subtree = is_in_safe_media_subtree(&canonical, &data_dirs);

    if restricted {
        if !in_safe_subtree {
            non_root_canonical_denied(&canonical)?;
            let in_workspace_or_repo = allowed_roots.iter().any(|r| {
                let Ok(exp) = expand_home(r.trim()) else {
                    return false;
                };
                let Ok(canon_root) = exp.canonicalize() else {
                    return false;
                };
                let folded_root = otto_core::secret_paths::strip_firmlink(&canon_root);
                folded_canonical.starts_with(&folded_root)
            });
            if !in_workspace_or_repo {
                return Err(ApiError(Error::Forbidden(format!(
                    "{} is outside registered workspaces and allowed media directories",
                    canonical.display()
                ))));
            }
        }
    } else {
        // Root may read any non-secret file on disk (like `/fs/read`), except
        // inside Otto's own state directory where only `snips/`,
        // `sessions/*/inbox/`, `e2e-transcripts/`, and agent work areas are served.
        let in_data_dir = data_dirs.iter().any(|d| folded_canonical.starts_with(d));
        if in_data_dir && !in_safe_subtree {
            let in_agent_work_area = data_dirs.iter().any(|d| {
                otto_sandbox::AGENT_DATA_SUBDIRS
                    .iter()
                    .any(|sub| folded_canonical.starts_with(d.join(sub)))
            });
            if !in_agent_work_area {
                return Err(ApiError(Error::Forbidden(format!(
                    "{} is inside Otto's state directory outside allowed media folders",
                    canonical.display()
                ))));
            }
        }
    }

    let metadata = std::fs::metadata(&canonical)
        .map_err(|e| filesystem_error("inspect file", &canonical, e))?;
    if !metadata.is_file() {
        return Err(ApiError(Error::Invalid(format!(
            "not a regular file: {}",
            canonical.display()
        ))));
    }

    let mime = raw_mime_for_path(&canonical).ok_or_else(|| {
        ApiError(Error::UnsupportedMedia(format!(
            "unsupported file extension for /fs/raw: {}",
            canonical.display()
        )))
    })?;

    if metadata.len() > MAX_RAW_BYTES {
        return Err(ApiError(Error::PayloadTooLarge(format!(
            "file exceeds 16 MiB cap: {}",
            canonical.display()
        ))));
    }

    let bytes = read_at_most(&canonical, (MAX_RAW_BYTES + 1) as usize)
        .map_err(|e| filesystem_error("read file", &canonical, e))?;
    if bytes.len() as u64 > MAX_RAW_BYTES {
        return Err(ApiError(Error::PayloadTooLarge(format!(
            "file exceeds 16 MiB cap: {}",
            canonical.display()
        ))));
    }

    Ok((mime, bytes))
}

#[cfg(test)]
mod tests {
    /// `~` and `~/x` expand to the home directory; `~user/x` is refused
    /// instead of becoming `$HOMEuser/x`; anything else passes through.
    fn fixture_user() -> otto_core::domain::User {
        otto_core::domain::User {
            id: "fixture".into(),
            username: "fixture".into(),
            display_name: "Fixture".into(),
            is_root: false,
            disabled: false,
            created_at: chrono::Utc::now(),
        }
    }

    #[test]
    fn os_permissions_allow_listing_outside_configured_roots() {
        let outside = tempfile::tempdir().unwrap();
        let folder = outside.path().join(".ssh");
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("id_ed25519"), "synthetic fixture, not a key").unwrap();
        let result = super::browse_sync(
            super::BrowseParams {
                path: Some(folder.to_string_lossy().into()),
                files: true,
                name_filter: None,
            },
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(result.entries[0].name, "id_ed25519");
    }

    #[test]
    fn os_permissions_allow_reading_synthetic_key_filename() {
        let outside = tempfile::tempdir().unwrap();
        let path = outside.path().join("id_ed25519");
        std::fs::write(&path, "synthetic fixture, not a key").unwrap();
        assert_eq!(
            super::read_file_sync(path.to_str().unwrap(), false)
                .unwrap()
                .content,
            "synthetic fixture, not a key"
        );
    }
    #[test]
    fn browse_sync_keeps_complete_sorted_listing_and_canonical_paths() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        for name in ["zeta", "Alpha", ".hidden", ".git"] {
            std::fs::create_dir(root.join(name)).unwrap();
        }
        std::fs::write(root.join("Bravo.txt"), "fixture").unwrap();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let result = super::browse_sync(
            super::BrowseParams {
                path: Some(root.to_string_lossy().into_owned()),
                files: true,
                name_filter: None,
            },
            &cancel,
        )
        .unwrap();
        assert_eq!(
            result
                .entries
                .iter()
                .map(|e| e.name.as_str())
                .collect::<Vec<_>>(),
            vec![".git", ".hidden", "Alpha", "zeta", "Bravo.txt"]
        );
        assert!(result.is_git_repo);
        assert_eq!(result.path, root.to_string_lossy());
    }

    #[test]
    fn browse_reports_only_real_overflow_and_searches_beyond_the_initial_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        let cancel = std::sync::atomic::AtomicBool::new(false);
        let list = |files, name_filter: Option<String>| {
            super::browse_sync(
                super::BrowseParams {
                    path: Some(root.to_string_lossy().into_owned()),
                    files,
                    name_filter,
                },
                &cancel,
            )
            .unwrap()
        };
        for i in 0..super::MAX_BROWSE_ENTRIES {
            std::fs::write(root.join(format!("Entry{i:05}")), b"").unwrap();
        }
        let complete = list(true, None);
        assert_eq!(complete.entries.len(), super::MAX_BROWSE_ENTRIES);
        assert!(!complete.truncated);
        std::fs::write(root.join("EntryExtra"), b"").unwrap();
        let page = list(true, None);
        assert_eq!(page.entries.len(), super::MAX_BROWSE_ENTRIES);
        assert!(page.truncated);
        // read_dir ordering is filesystem-dependent. Search for exactly
        // the name that was absent from this machine's first listing.
        let shown: std::collections::HashSet<_> = page.entries.iter().map(|e| &e.name).collect();
        let missing = complete
            .entries
            .into_iter()
            .map(|e| e.name)
            .chain(std::iter::once("EntryExtra".to_owned()))
            .find(|name| !shown.contains(name))
            .unwrap();
        let found = list(true, Some(format!(" {} ", missing.to_lowercase())));
        assert_eq!(found.entries.len(), 1);
        assert_eq!(found.entries[0].name, missing);
        assert!(!found.truncated);
        let directories = list(false, None);
        assert!(directories.entries.is_empty());
        assert!(!directories.truncated);
    }

    #[cfg(unix)]
    #[test]
    fn browse_sync_lists_accessible_symlinks_and_skips_broken_or_special_targets() {
        let root = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        let content = target.path().join("synthetic.key");
        std::fs::write(&content, "synthetic fixture").unwrap();
        std::os::unix::fs::symlink(target.path(), root.path().join("directory-link")).unwrap();
        std::os::unix::fs::symlink(&content, root.path().join("file-link")).unwrap();
        std::os::unix::fs::symlink(target.path().join("missing"), root.path().join("broken"))
            .unwrap();
        let _socket = std::os::unix::net::UnixListener::bind(target.path().join("socket")).unwrap();
        std::os::unix::fs::symlink(target.path().join("socket"), root.path().join("special"))
            .unwrap();
        let result = super::browse_sync(
            super::BrowseParams {
                path: Some(root.path().to_string_lossy().into()),
                files: true,
                name_filter: None,
            },
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(
            result
                .entries
                .iter()
                .map(|entry| (entry.name.as_str(), entry.is_dir))
                .collect::<Vec<_>>(),
            vec![("directory-link", true), ("file-link", false)]
        );
        let entered = super::browse_sync(
            super::BrowseParams {
                path: Some(result.entries[0].path.clone()),
                files: false,
                name_filter: None,
            },
            &std::sync::atomic::AtomicBool::new(false),
        )
        .unwrap();
        assert_eq!(
            entered.path,
            target.path().canonicalize().unwrap().to_string_lossy()
        );
    }

    #[tokio::test]
    async fn filesystem_work_keeps_capacity_until_canceled_blocking_job_exits() {
        use std::sync::{Arc, Condvar, Mutex};
        use std::time::Duration;
        let admission = Arc::new(tokio::sync::Semaphore::new(1));
        let gate = Arc::new((Mutex::new(false), Condvar::new()));
        let (started_tx, started) = tokio::sync::oneshot::channel();
        let worker_gate = gate.clone();
        let worker_admission = admission.clone();
        let caller = tokio::spawn(async move {
            super::filesystem_work(worker_admission, Duration::from_secs(10), move |cancel| {
                let _ = started_tx.send(cancel.clone());
                let (lock, wake) = &*worker_gate;
                let mut ready = lock.lock().unwrap();
                while !*ready {
                    ready = wake.wait(ready).unwrap();
                }
                Ok(())
            })
            .await
        });
        let cancel = started.await.unwrap();
        caller.abort();
        let _ = caller.await;
        assert!(cancel.load(std::sync::atomic::Ordering::Relaxed));
        assert_eq!(admission.available_permits(), 0);
        let busy = super::filesystem_work(admission.clone(), Duration::from_secs(1), |_| Ok(()))
            .await
            .unwrap_err();
        assert!(matches!(busy.0, otto_core::Error::Conflict(_)));
        let (lock, wake) = &*gate;
        *lock.lock().unwrap() = true;
        wake.notify_one();
        tokio::time::timeout(Duration::from_secs(3), async {
            while admission.available_permits() != 1 {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
    }

    #[tokio::test]
    async fn filesystem_work_timeout_leaves_async_runtime_responsive() {
        use std::sync::Arc;
        use std::time::Duration;
        let admission = Arc::new(tokio::sync::Semaphore::new(1));
        let result = super::filesystem_work(admission, Duration::from_millis(10), |_| {
            std::thread::sleep(Duration::from_millis(100));
            Ok(())
        })
        .await;
        assert!(matches!(
            result.unwrap_err().0,
            otto_core::Error::Upstream(_)
        ));
    }

    #[tokio::test]
    async fn os_permissions_http_requires_auth_and_preserves_regular_file_access() {
        use axum::{
            body::{to_bytes, Body},
            http::{Request, StatusCode},
            routing::get,
            Extension, Router,
        };
        use otto_core::auth::{AuthContext, AuthUser};
        use tower::ServiceExt;
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join(".env");
        std::fs::write(&path, "synthetic fixture").unwrap();
        let read_uri = format!("/fs/read?path={}", path.display());
        let browse_uri = format!("/fs/browse?files=true&path={}", temp.path().display());
        let app = Router::new()
            .route("/fs/read", get(super::read_file))
            .route("/fs/browse", get(super::browse));
        for uri in [&read_uri, &browse_uri] {
            let response = app
                .clone()
                .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
        }
        for (root, managed) in [(false, false), (true, false), (true, true)] {
            let mut user = fixture_user();
            user.is_root = root;
            let context = AuthContext {
                real_user: user.clone(),
                effective_user: user.clone(),
                scope: None,
                mcp_only: false,
                mcp_scope: None,
                mcp_internal: false,
                mcp_session_id: None,
                managed_session_id: managed.then(|| "fixture-session".into()),
                device_id: None,
            };
            let authenticated = app
                .clone()
                .layer(Extension(AuthUser(user)))
                .layer(Extension(context));
            for uri in [&read_uri, &browse_uri] {
                let response = authenticated
                    .clone()
                    .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                    .await
                    .unwrap();
                // A non-root caller is refused the secret-named `.env` itself
                // (non_root_fs_denied) but may still list its directory.
                if !root && uri == &read_uri {
                    assert_eq!(response.status(), StatusCode::FORBIDDEN);
                    continue;
                }
                assert_eq!(
                    response.status(),
                    StatusCode::OK,
                    "root={root}, managed={managed}"
                );
                let body: serde_json::Value = serde_json::from_slice(
                    &to_bytes(response.into_body(), 1024 * 1024).await.unwrap(),
                )
                .unwrap();
                if uri == &read_uri {
                    assert_eq!(body["content"], "synthetic fixture");
                } else {
                    assert_eq!(body["entries"][0]["name"], ".env");
                }
            }
        }
    }

    #[test]
    fn stat_sync_answers_existence_and_kind_without_listing() {
        let temp = tempfile::tempdir().unwrap();
        let repo = temp.path().join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        let file = temp.path().join("note.txt");
        std::fs::write(&file, "x").unwrap();

        let dir = super::stat_sync(&repo.display().to_string()).unwrap();
        assert!(dir.is_dir);
        assert!(dir.is_git_repo);
        assert_eq!(dir.path, repo.canonicalize().unwrap().to_string_lossy());

        let plain = super::stat_sync(&temp.path().display().to_string()).unwrap();
        assert!(plain.is_dir && !plain.is_git_repo);

        let f = super::stat_sync(&file.display().to_string()).unwrap();
        assert!(!f.is_dir && !f.is_git_repo);

        let missing = super::stat_sync(&temp.path().join("nope").display().to_string());
        assert!(matches!(
            missing,
            Err(crate::error::ApiError(otto_core::Error::NotFound(_)))
        ));
        let allowed =
            super::stat_sync_with(&temp.path().join("nope").display().to_string(), None, true)
                .unwrap();
        assert!(!allowed.exists && !allowed.is_dir && !allowed.is_git_repo);
        assert!(dir.exists && plain.exists && f.exists);
        assert!(matches!(
            super::stat_sync("  "),
            Err(crate::error::ApiError(otto_core::Error::Invalid(_)))
        ));
    }

    /// An open file is followed by its version: it moves with the content and
    /// stays put otherwise. A folder or a missing path has none.
    #[test]
    fn stat_names_the_version_of_a_file() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("note.txt");
        std::fs::write(&file, "one").unwrap();
        let version = |p: &std::path::Path| {
            let s = super::stat_sync_with(&p.display().to_string(), None, true).unwrap();
            serde_json::to_value(s).unwrap()["version"].clone()
        };
        let first = version(&file);
        assert!(first.is_string(), "{first}");
        assert_eq!(version(&file), first);
        std::fs::write(&file, "one two").unwrap();
        assert_ne!(version(&file), first);
        // The same length again: the time tells them apart.
        let second = version(&file);
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5))
            .unwrap();
        assert_ne!(version(&file), second);
        assert!(version(temp.path()).is_null());
        assert!(version(&temp.path().join("nope")).is_null());
    }

    #[tokio::test]
    async fn filesystem_routes_retain_share_and_mcp_endpoint_scopes() {
        use axum::{
            body::Body,
            http::{Request, StatusCode},
            middleware,
            routing::get,
            Extension, Router,
        };
        use otto_core::auth::{AuthContext, AuthUser, SessionScope};
        use tower::ServiceExt;
        #[derive(Clone)]
        struct ScopeState;
        impl crate::feature_guard::HasGrants for ScopeState {
            fn grants(&self) -> otto_state::GrantsRepo {
                panic!("scoped credentials must be denied before feature grants");
            }
        }
        for mcp_only in [false, true] {
            let user = fixture_user();
            let context = AuthContext {
                real_user: user.clone(),
                effective_user: user.clone(),
                scope: (!mcp_only).then(|| SessionScope {
                    session_id: "shared-session".into(),
                    role: otto_core::domain::WorkspaceRole::Editor,
                    otp_pending: false,
                }),
                mcp_only,
                mcp_scope: None,
                mcp_internal: false,
                mcp_session_id: None,
                managed_session_id: None,
                device_id: None,
            };
            let app = Router::new()
                .nest(
                    "/api/v1",
                    Router::new()
                        .route("/fs/read", get(super::read_file))
                        .route("/fs/browse", get(super::browse))
                        .route("/fs/stat", get(super::stat)),
                )
                .route_layer(middleware::from_fn_with_state(
                    ScopeState,
                    crate::feature_guard::feature_guard::<ScopeState>,
                ))
                .layer(Extension(AuthUser(user)))
                .layer(Extension(context));
            for uri in [
                "/api/v1/fs/read?path=/synthetic/not-opened",
                "/api/v1/fs/browse?path=/synthetic/not-opened",
                "/api/v1/fs/stat?path=/synthetic/not-opened",
            ] {
                let response = app
                    .clone()
                    .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
                    .await
                    .unwrap();
                assert_eq!(response.status(), StatusCode::FORBIDDEN);
            }
        }
    }

    #[test]
    fn regular_file_reads_keep_caps_binary_detection_and_canonical_paths() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("synthetic.key");
        let cap = super::MAX_READ_BYTES as usize;
        for bytes in [vec![b'x'; cap + 9], vec![0xff; cap]] {
            std::fs::write(&path, bytes).unwrap();
            let read = super::read_file_sync(path.to_str().unwrap(), false).unwrap();
            assert!(read.truncated);
            assert!(read.content.len() <= cap);
        }
        std::fs::write(&path, b"binary\0fixture").unwrap();
        let read = super::read_file_sync(path.to_str().unwrap(), false).unwrap();
        assert!(read.truncated);
        assert!(read.content.is_empty());
        std::fs::write(&path, b"synthetic fixture").unwrap();
        #[cfg(unix)]
        {
            let link = temp.path().join("symlink");
            std::os::unix::fs::symlink(&path, &link).unwrap();
            let read = super::read_file_sync(link.to_str().unwrap(), false).unwrap();
            assert_eq!(read.path, path.canonicalize().unwrap().to_string_lossy());
            assert_eq!(read.content, "synthetic fixture");
            let socket = temp.path().join("socket");
            let _socket = std::os::unix::net::UnixListener::bind(&socket).unwrap();
            assert!(matches!(
                super::read_file_sync(socket.to_str().unwrap(), false)
                    .unwrap_err()
                    .0,
                otto_core::Error::Invalid(_)
            ));
        }
        assert!(matches!(
            super::read_file_sync(temp.path().to_str().unwrap(), false)
                .unwrap_err()
                .0,
            otto_core::Error::Invalid(_)
        ));
        assert!(matches!(
            super::read_file_sync(temp.path().join("missing").to_str().unwrap(), false)
                .unwrap_err()
                .0,
            otto_core::Error::NotFound(_)
        ));
    }

    #[test]
    fn os_permission_errors_keep_the_attempted_path() {
        let path = std::path::Path::new("/synthetic/denied");
        let error = super::filesystem_error(
            "list directory",
            path,
            std::io::Error::from(std::io::ErrorKind::PermissionDenied),
        );
        assert!(
            matches!(error.0, otto_core::Error::Forbidden(ref message) if message.contains("OS permission denied") && message.contains("/synthetic/denied"))
        );
    }

    #[cfg(unix)]
    #[test]
    fn os_denied_temporary_files_and_directories_are_not_bypassed() {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let folder = temp.path().join("denied");
        std::fs::create_dir(&folder).unwrap();
        let path = temp.path().join("denied.key");
        std::fs::write(&path, "synthetic fixture").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o0)).unwrap();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o0)).unwrap();
        let read = super::read_file_sync(path.to_str().unwrap(), false);
        let browse = super::browse_sync(
            super::BrowseParams {
                path: Some(folder.to_string_lossy().into()),
                files: true,
                name_filter: None,
            },
            &std::sync::atomic::AtomicBool::new(false),
        );
        // Restore modes before assertions so failed tests never strand temp paths.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o700)).unwrap();
        if !rustix::process::geteuid().is_root() {
            assert!(matches!(
                read.unwrap_err().0,
                otto_core::Error::Forbidden(_)
            ));
            assert!(matches!(
                browse.unwrap_err().0,
                otto_core::Error::Forbidden(_)
            ));
        }
    }

    #[test]
    fn non_root_deny_covers_otto_data_dir_and_its_secrets() {
        // The default data dir is refused even when `$OTTO_DATA_DIR` points
        // elsewhere (the shared list in `otto_core::secret_paths`).
        let Some(home) = otto_core::secret_paths::home_dir() else {
            return;
        };
        let data = home.join("Library/Application Support/Otto");
        for rel in [
            "",
            "secrets.json",
            "otto.db",
            "tls/key.pem",
            "logs/ottod.log",
        ] {
            assert!(
                super::non_root_canonical_denied(&data.join(rel)).is_err(),
                "{rel} must be denied"
            );
        }
        let other = tempfile::tempdir().unwrap();
        assert!(super::non_root_canonical_denied(&other.path().canonicalize().unwrap()).is_ok());
    }

    /// S7-301: the `/System/Volumes/Data` firmlink spelling of the data dir,
    /// `~/.ssh` or `/private/etc` is refused like the short one.
    #[test]
    fn non_root_deny_covers_firmlink_spellings() {
        let Some(home) = otto_core::secret_paths::home_dir() else {
            return;
        };
        let fl = std::path::Path::new("/System/Volumes/Data").join(home.strip_prefix("/").unwrap());
        for p in [
            fl.join("Library/Application Support/Otto/otto.db"),
            fl.join(".ssh/config"),
            fl.join(".codex/auth.json"),
            std::path::PathBuf::from("/System/Volumes/Data/private/etc/hosts"),
        ] {
            assert!(
                super::non_root_canonical_denied(&p).is_err(),
                "{} must be denied",
                p.display()
            );
        }
    }

    #[test]
    fn non_root_deny_covers_ssh_and_key_files_through_dotdot() {
        let home = std::env::var("HOME").unwrap_or_default();
        if home.is_empty() || !std::path::Path::new(&home).join(".ssh").is_dir() {
            return; // no ~/.ssh on this host — the prefix check is covered below
        }
        let sneaky = format!("{home}/Desktop/../.ssh");
        assert!(matches!(
            super::non_root_fs_denied(&sneaky).unwrap_err().0,
            otto_core::Error::Forbidden(_)
        ));
    }

    #[test]
    fn non_root_deny_refuses_key_like_files_anywhere() {
        let dir = tempfile::tempdir().unwrap();
        let key = dir.path().join("server.pem");
        std::fs::write(&key, "synthetic fixture, not a key").unwrap();
        let ok = dir.path().join("notes.txt");
        std::fs::write(&ok, "hello").unwrap();
        assert!(super::non_root_fs_denied(key.to_str().unwrap()).is_err());
        assert!(super::non_root_fs_denied(ok.to_str().unwrap()).is_ok());
        assert!(super::non_root_fs_denied(dir.path().to_str().unwrap()).is_ok());
    }

    /// S8-09 / S11-08: a restricted read is checked on the canonical path it
    /// opens — histories and git credentials are refused, also through a
    /// symlink with an innocent name; a plain file still reads.
    #[test]
    fn restricted_read_refuses_credential_files_and_links_to_them() {
        let dir = tempfile::tempdir().unwrap();
        for name in [".zsh_history", ".git-credentials", ".bash_history"] {
            let secret = dir.path().join(name);
            std::fs::write(&secret, "token=hunter2").unwrap();
            let err = super::read_file_sync(secret.to_str().unwrap(), true).unwrap_err();
            assert!(
                matches!(err.0, otto_core::Error::Forbidden(_)),
                "{name} must be refused"
            );
            #[cfg(unix)]
            {
                let link = dir
                    .path()
                    .join(format!("notes-{}.txt", name.trim_start_matches('.')));
                std::os::unix::fs::symlink(&secret, &link).unwrap();
                let err = super::read_file_sync(link.to_str().unwrap(), true).unwrap_err();
                assert!(
                    matches!(err.0, otto_core::Error::Forbidden(_)),
                    "a link to {name} must be refused"
                );
            }
        }
        let ok = dir.path().join("readme.md");
        std::fs::write(&ok, "hi").unwrap();
        assert_eq!(
            super::read_file_sync(ok.to_str().unwrap(), true)
                .unwrap()
                .content,
            "hi"
        );
    }

    #[test]
    fn artifact_secret_checks_remain_separate() {
        assert!(super::sandbox::is_denied_dir(std::path::Path::new(
            "/etc/ssh"
        )));
        assert!(super::sandbox::is_denied_file(std::path::Path::new(
            "/fixture/id_ed25519"
        )));
    }

    #[test]
    fn raw_file_serves_png_with_nosniff_and_sandbox_csp_and_rejects_disallowed_paths() {
        use axum::http::{header, StatusCode};

        let data_dir = tempfile::tempdir().unwrap();
        let ws_dir = tempfile::tempdir().unwrap();
        let outside_dir = tempfile::tempdir().unwrap();

        // 1x1 valid PNG fixture inside workspace root.
        let png_bytes: &[u8] = &[
            0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, b'I', b'H',
            b'D', b'R',
        ];
        let png_path = ws_dir.path().join("diagram.png");
        std::fs::write(&png_path, png_bytes).unwrap();

        let roots = vec![ws_dir.path().to_string_lossy().into_owned()];
        let (mime, body) =
            super::raw_file_sync(png_path.to_str().unwrap(), true, data_dir.path(), &roots)
                .expect("valid workspace png should succeed");
        assert_eq!(mime, "image/png");
        assert_eq!(body, png_bytes);

        let resp = super::build_raw_response(mime, body).unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert_eq!(
            resp.headers()
                .get(header::CONTENT_TYPE)
                .unwrap()
                .to_str()
                .unwrap(),
            "image/png"
        );
        assert_eq!(
            resp.headers()
                .get(header::X_CONTENT_TYPE_OPTIONS)
                .unwrap()
                .to_str()
                .unwrap(),
            "nosniff"
        );
        let csp = resp
            .headers()
            .get(header::CONTENT_SECURITY_POLICY)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(csp.starts_with("sandbox;"), "unexpected CSP: {csp}");
        assert_eq!(
            resp.headers()
                .get(header::CACHE_CONTROL)
                .unwrap()
                .to_str()
                .unwrap(),
            "private, max-age=300"
        );

        // Unsupported extension (.rs) -> 415 Unsupported Media Type.
        let rs_path = ws_dir.path().join("main.rs");
        std::fs::write(&rs_path, "fn main() {}").unwrap();
        assert!(matches!(
            super::raw_file_sync(rs_path.to_str().unwrap(), false, data_dir.path(), &[])
                .unwrap_err()
                .0,
            otto_core::Error::UnsupportedMedia(_)
        ));

        // Secret / DB files (.env, .pem, otto.db) -> 403 Forbidden even for root.
        for secret_name in [".env", "server.pem", "otto.db", "secrets.json"] {
            let p = ws_dir.path().join(secret_name);
            std::fs::write(&p, "secret").unwrap();
            assert!(
                matches!(
                    super::raw_file_sync(p.to_str().unwrap(), false, data_dir.path(), &[])
                        .unwrap_err()
                        .0,
                    otto_core::Error::Forbidden(_)
                ),
                "{secret_name} must be 403 Forbidden"
            );
        }

        // Missing file -> 404 NotFound.
        let missing = ws_dir.path().join("missing.png");
        assert!(matches!(
            super::raw_file_sync(missing.to_str().unwrap(), true, data_dir.path(), &roots)
                .unwrap_err()
                .0,
            otto_core::Error::NotFound(_)
        ));

        // Non-root outside registered workspace -> 403 Forbidden.
        let outside_png = outside_dir.path().join("outside.png");
        std::fs::write(&outside_png, png_bytes).unwrap();
        assert!(matches!(
            super::raw_file_sync(outside_png.to_str().unwrap(), true, data_dir.path(), &roots)
                .unwrap_err()
                .0,
            otto_core::Error::Forbidden(_)
        ));

        // Non-root inside `<data_dir>/snips/` and `<data_dir>/sessions/<sid>/inbox/` -> 200,
        // while `<data_dir>/sessions/<sid>/other.png` -> 403!
        let snip_png = data_dir.path().join("snips/s1.png");
        std::fs::create_dir_all(snip_png.parent().unwrap()).unwrap();
        std::fs::write(&snip_png, png_bytes).unwrap();
        assert_eq!(
            super::raw_file_sync(snip_png.to_str().unwrap(), true, data_dir.path(), &[])
                .unwrap()
                .0,
            "image/png"
        );

        let inbox_png = data_dir.path().join("sessions/sess_123/inbox/pasted.png");
        std::fs::create_dir_all(inbox_png.parent().unwrap()).unwrap();
        std::fs::write(&inbox_png, png_bytes).unwrap();
        assert_eq!(
            super::raw_file_sync(inbox_png.to_str().unwrap(), true, data_dir.path(), &[])
                .unwrap()
                .0,
            "image/png"
        );

        let session_non_inbox = data_dir.path().join("sessions/sess_123/token.png");
        std::fs::write(&session_non_inbox, png_bytes).unwrap();
        assert!(matches!(
            super::raw_file_sync(
                session_non_inbox.to_str().unwrap(),
                false,
                data_dir.path(),
                &[]
            )
            .unwrap_err()
            .0,
            otto_core::Error::Forbidden(_)
        ));
    }

    #[test]
    fn stat_enotdir_and_batch_resolve_handle_files_git_roots_and_diff_prefixes() {
        let repo = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(repo.path().join(".git")).unwrap();
        std::fs::create_dir_all(repo.path().join("ui/src/lib")).unwrap();
        std::fs::create_dir_all(repo.path().join("crates/foo")).unwrap();
        let icon = repo.path().join("ui/src/lib/Icon.svelte");
        let rust_f = repo.path().join("crates/foo/lib.rs");
        std::fs::write(&icon, "<svg/>").unwrap();
        std::fs::write(&rust_f, "pub fn x() {}").unwrap();

        // ENOTDIR: traversing through a regular file returns exists=false when allow_missing=true.
        let bad_child = format!("{}/VirtualList", icon.display());
        let st = super::stat_sync_with(&bad_child, None, true).expect("allow_missing ENOTDIR");
        assert!(!st.exists && !st.is_dir);

        // Batch resolve from nested cwd (`ui/src`): enclosing `.git` root + `a/`/`b/` strip.
        let resp = otto_core::path_resolve::resolve_candidates_blocking(
            super::FsResolveRequest {
                candidates: vec![
                    "lib/Icon.svelte".into(),
                    "crates/foo/lib.rs".into(),
                    "a/crates/foo/lib.rs".into(),
                    "b/ui/src/lib/Icon.svelte".into(),
                    "lib/Icon.svelte/VirtualList".into(),
                    "PRAGMA/WAL/statement-cache".into(),
                    "lib/Icon.svelte/".into(),
                    "lib/".into(),
                ],
                cwd: Some(repo.path().join("ui/src").to_string_lossy().into_owned()),
                ..Default::default()
            },
            false,
        );
        assert_eq!(resp.results.len(), 8);
        assert!(resp.results[0].exists && !resp.results[0].is_dir);
        assert!(resp.results[1].exists && !resp.results[1].is_dir);
        assert!(resp.results[2].exists && resp.results[2].path == resp.results[1].path);
        assert!(resp.results[3].exists && resp.results[3].path == resp.results[0].path);
        assert!(!resp.results[4].exists);
        assert!(!resp.results[5].exists);
        assert!(!resp.results[6].exists, "trailing slash must reject a file");
        assert!(resp.results[7].exists && resp.results[7].is_dir);
    }
}
