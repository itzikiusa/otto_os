//! Which repositories a session's agent works in, read from the end of its
//! transcript. A session starts in one folder, but its agent moves on: it
//! makes a worktree, or edits the repository next door. The transcript has the
//! absolute paths of every command and edit, so the repositories they lie in,
//! recent ones counting more, say where a relative path it prints belongs.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use otto_core::domain::{Session, User, WorkspaceRole};
use otto_core::Id;

use crate::state::ServerCtx;

const TAIL_BYTES: u64 = 1024 * 1024;
const MAX_REPOS: usize = 8;
/// Folders looked at per transcript (each costs a few `exists` calls).
const MAX_FOLDERS: usize = 3_000;
const FRESH: Duration = Duration::from_secs(5);
/// How long "where is this session's transcript" is remembered: a session
/// without one would otherwise search the provider roots on every hover.
const PATH_TTL: Duration = Duration::from_secs(60);
const CACHE_CAP: usize = 16;

/// Where absolute paths start in a transcript.
const ANCHORS: &[&str] = &[
    "/Users/",
    "/home/",
    "/private/",
    "/tmp/",
    "/opt/",
    "/srv/",
    "/Volumes/",
    "/workspace",
];

#[derive(Debug, Default)]
pub(crate) struct Places {
    /// Repositories the agent works in, most used first.
    pub repos: Vec<PathBuf>,
    /// The end of the transcript.
    pub recent: Arc<str>,
}

fn path_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b >= 0x80 || matches!(b, b'/' | b'_' | b'-' | b'.' | b'@' | b'+')
}

/// Absolute paths in `text` with their offsets.
fn absolute_paths(text: &str) -> Vec<(usize, &str)> {
    let bytes = text.as_bytes();
    let mut out = Vec::new();
    for anchor in ANCHORS {
        for (at, _) in text.match_indices(anchor) {
            // `\n/Users` in a JSON string: the letter belongs to the escape.
            let inside = at > 0
                && (path_byte(bytes[at - 1]) || bytes[at - 1] == b'~')
                && !(at > 1 && bytes[at - 2] == b'\\' && bytes[at - 1].is_ascii_alphabetic());
            if inside {
                continue;
            }
            let end = bytes[at..]
                .iter()
                .position(|b| !path_byte(*b))
                .map_or(text.len(), |n| at + n);
            out.push((at, text[at..end].trim_end_matches(['.', '/'])));
        }
    }
    out
}

#[allow(clippy::disallowed_methods)] // sync helper: runs inside the blocking pool
fn repo_of(dir: &Path, known: &mut HashMap<PathBuf, Option<PathBuf>>) -> Option<PathBuf> {
    if let Some(hit) = known.get(dir) {
        return hit.clone();
    }
    let repo = if otto_core::paths::is_broad_non_project_root(dir) {
        None
    } else if dir.join(".git").exists() {
        Some(dir.to_path_buf())
    } else {
        dir.parent().and_then(|up| repo_of(up, known))
    };
    known.insert(dir.to_path_buf(), repo.clone());
    repo
}

fn places_in(text: String) -> Places {
    let mut known = HashMap::new();
    let mut score: HashMap<PathBuf, f64> = HashMap::new();
    let len = text.len().max(1) as f64;
    for (at, path) in absolute_paths(&text) {
        if known.len() > MAX_FOLDERS {
            break;
        }
        // The path itself may be the repository (`cd /work/app`).
        if let Some(repo) = repo_of(Path::new(path), &mut known) {
            *score.entry(repo).or_default() += 1.0 + 3.0 * at as f64 / len;
        }
    }
    let mut repos: Vec<(PathBuf, f64)> = score.into_iter().collect();
    repos.sort_by(|a, b| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Places {
        repos: repos.into_iter().take(MAX_REPOS).map(|(p, _)| p).collect(),
        recent: text.into(),
    }
}

struct Cached {
    read_at: Instant,
    len: u64,
    modified: Option<SystemTime>,
    places: Arc<Places>,
}

/// Read the places of a transcript. Blocking.
#[allow(clippy::disallowed_methods)] // sync helper: runs inside the blocking pool
pub(crate) fn read_places(transcript: &Path) -> Option<Arc<Places>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Cached>>> = OnceLock::new();
    let cache = CACHE.get_or_init(Default::default);
    let mut file = std::fs::File::open(transcript).ok()?;
    let meta = file.metadata().ok()?;
    let (len, modified) = (meta.len(), meta.modified().ok());
    if let Ok(cache) = cache.lock() {
        if let Some(hit) = cache.get(transcript) {
            if (hit.len == len && hit.modified == modified) || hit.read_at.elapsed() < FRESH {
                return Some(Arc::clone(&hit.places));
            }
        }
    }
    file.seek(SeekFrom::Start(len.saturating_sub(TAIL_BYTES)))
        .ok()?;
    let mut raw = Vec::new();
    file.take(TAIL_BYTES).read_to_end(&mut raw).ok()?;
    let places = Arc::new(places_in(String::from_utf8_lossy(&raw).into_owned()));
    if let Ok(mut cache) = cache.lock() {
        if cache.len() >= CACHE_CAP && !cache.contains_key(transcript) {
            let oldest = cache.iter().min_by_key(|(_, c)| c.read_at);
            if let Some(oldest) = oldest.map(|(p, _)| p.clone()) {
                cache.remove(&oldest);
            }
        }
        cache.insert(
            transcript.to_path_buf(),
            Cached {
                read_at: Instant::now(),
                len,
                modified,
                places: Arc::clone(&places),
            },
        );
    }
    Some(places)
}

/// The transcript of a session the user may see, else `None`: links resolve
/// without it, so a refusal is no error.
pub(crate) async fn transcript_for(ctx: &ServerCtx, user: &User, id: &Id) -> Option<PathBuf> {
    type Paths = Mutex<HashMap<Id, (Instant, Option<PathBuf>)>>;
    static PATHS: OnceLock<Paths> = OnceLock::new();
    let paths = PATHS.get_or_init(Default::default);
    let session: Session =
        crate::routes::transcript::session_gate(ctx, user, id, WorkspaceRole::Viewer)
            .await
            .ok()?;
    let known = paths.lock().ok().and_then(|p| {
        p.get(id)
            .filter(|(at, _)| at.elapsed() < PATH_TTL)
            .map(|(_, path)| path.clone())
    });
    if let Some(path) = known {
        return path;
    }
    let path = super::resolve::resolve_transcript(ctx, &session)
        .await
        .ok()
        .map(|r| r.path);
    if let Ok(mut paths) = paths.lock() {
        paths.retain(|_, (at, _)| at.elapsed() < PATH_TTL);
        paths.insert(id.clone(), (Instant::now(), path.clone()));
    }
    path
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)] // plain fixtures
mod tests {
    use super::*;

    #[test]
    fn paths_are_read_out_of_json_strings() {
        let text = r#"{"cmd":"cd /Users/me/app && ls\n/Users/me/other/x.rs.","p":"~/Users/no","u":"https://x.io/home/page"}"#;
        let found: Vec<_> = absolute_paths(text).into_iter().map(|(_, p)| p).collect();
        assert_eq!(found, ["/Users/me/app", "/Users/me/other/x.rs"]);
    }

    #[test]
    fn the_repository_used_last_and_most_leads() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().canonicalize().unwrap();
        for repo in ["start", "feat"] {
            std::fs::create_dir_all(root.join(repo).join(".git")).unwrap();
            std::fs::create_dir_all(root.join(repo).join("src")).unwrap();
        }
        let at = |p: &str| root.join(p).to_string_lossy().into_owned();
        // Anchored on /private/ or /tmp/; skip where the temp folder is elsewhere.
        if !ANCHORS.iter().any(|a| at("").starts_with(a)) {
            return;
        }
        let log = format!(
            "{{\"cwd\":\"{}\"}}\n{{\"file_path\":\"{}\"}}\n{{\"command\":\"cd {} && cargo test\"}}\n",
            at("start"),
            at("feat/src/gone.rs"),
            at("feat"),
        );
        let file = root.join("t.jsonl");
        std::fs::write(&file, &log).unwrap();
        let places = read_places(&file).unwrap();
        assert_eq!(places.repos, [root.join("feat"), root.join("start")]);
        assert_eq!(&*places.recent, log);
    }
}
