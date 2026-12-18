//! The console cache on disk: one text file per build under
//! `<data_dir>/jenkins-logs/<controller>/` (as `consoleText` shows it: hidden
//! console notes stripped, LF line ends), streamed from Jenkins'
//! `logText/progressiveText?start=` in bounded steps and parsed as it arrives;
//! a finished build's outline is written beside it once and read back
//! instead of asking Jenkins again. The cache is capped ([`CAP_BYTES`]; the
//! oldest finished builds go first) and can be listed and cleared
//! (Settings → Storage).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};

use serde::Serialize;
use tokio::io::AsyncWriteExt;

use super::parse::Parser;
use super::Outline;
use crate::client::{JResult, JenkinsClient, JenkinsError};

/// Most bytes the cache keeps on disk.
pub const CAP_BYTES: u64 = 1024 * 1024 * 1024;
/// Raw bytes one call reads from Jenkins at most (then it answers; the next call goes on).
pub const SYNC_MAX_BYTES: u64 = 16 * 1024 * 1024;
/// Time one call spends reading from Jenkins at most.
pub const SYNC_MAX_TIME: Duration = Duration::from_secs(2);
/// Builds kept parsed in memory.
const LIVE_MAX: usize = 8;
/// Console bytes the builds kept in memory may add up to (a parsed 100 MB
/// log holds about 250 MB of outline): past it the idle ones go first.
const LIVE_MAX_BYTES: u64 = 64 * 1024 * 1024;
/// Idle TTL for in-memory parsed Jenkins build logs before [`sweep_idle`]
/// drops them (finished builds reload cleanly from `.outline.json` on disk).
pub const LIVE_IDLE_TTL: Duration = Duration::from_secs(15 * 60);

const NOTE_OPEN: &[u8] = b"\x1b[8mha:";
const NOTE_CLOSE: &[u8] = b"\x1b[0m";

/// The cache's folder under the data dir: `<data_dir>/jenkins-logs`.
pub const DIR: &str = "jenkins-logs";

/// One build's cache: its parser (until the console is complete), where
/// Jenkins' raw offset stands, and the files.
#[derive(Debug)]
pub struct Entry {
    parser: Option<Parser>,
    outline: Arc<Outline>,
    /// Jenkins' raw console offset the file holds (the next `start`). Its
    /// `progressiveText` body is longer: CRLF for the file's LF.
    pub fetched: u64,
    /// Jenkins' raw console size when last asked.
    pub total: Option<u64>,
    /// Jenkins is still writing.
    pub more: bool,
    /// The whole console is cached and the build finished.
    pub complete: bool,
    /// Raw bytes held back: an unterminated console note or a trailing CR.
    carry: Vec<u8>,
    pub log: PathBuf,
    outline_path: PathBuf,
    /// When Jenkins was last read, and when that last brought new bytes.
    synced: Option<Instant>,
    grew: Instant,
}

/// Longest wait between two reads of a running build's console.
pub const QUIET_MAX: Duration = Duration::from_secs(15);

impl Entry {
    /// How often a running build's console is read from Jenkins, whoever
    /// asks: every second while it grows; slower the longer it has been
    /// quiet (a sixth of the quiet time, so new output after a pause shows
    /// within a sixth of it), at most [`QUIET_MAX`]; and every `paused` (the
    /// build waits for input) when that is given.
    pub fn every(&self, paused: Option<Duration>) -> Duration {
        paused.unwrap_or((self.grew.elapsed() / 6).clamp(Duration::from_secs(1), QUIET_MAX))
    }

    /// Read Jenkins again: nothing was read yet, the last read stopped at
    /// its budget or brought new bytes, or it is [`Self::every`] old.
    pub fn due(&self, paused: Option<Duration>) -> bool {
        self.synced
            .is_none_or(|at| at == self.grew || at.elapsed() >= self.every(paused))
    }

    /// The outline so far (shared, cheap).
    pub fn outline(&self) -> Arc<Outline> {
        match &self.parser {
            Some(p) => p.outline(),
            None => self.outline.clone(),
        }
    }
}

type Shared = Arc<tokio::sync::Mutex<Entry>>;

/// Builds kept in memory, with when they were last used.
static LIVE: LazyLock<Mutex<HashMap<PathBuf, (Shared, Instant)>>> = LazyLock::new(Mutex::default);

fn live() -> std::sync::MutexGuard<'static, HashMap<PathBuf, (Shared, Instant)>> {
    LIVE.lock().unwrap_or_else(|p| p.into_inner())
}

/// A controller id as a folder name (Otto's ids are letters, digits and `-`).
fn safe_id(id: &str) -> Option<&str> {
    (!id.is_empty()
        && id.len() <= 64
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'))
    .then_some(id)
}

/// FNV-1a: a stable file name for a job's full name.
fn fnv(s: &str) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    })
}

/// `<root>/<controller>/<job hash>-<number>` (no extension).
pub fn stem(root: &Path, controller: &str, job: &str, number: u64) -> Option<PathBuf> {
    Some(
        root.join(safe_id(controller)?)
            .join(format!("{:016x}-{number}", fnv(job))),
    )
}

fn with_ext(stem: &Path, ext: &str) -> PathBuf {
    let mut s = stem.as_os_str().to_owned();
    s.push(ext);
    PathBuf::from(s)
}

/// The cache entry of one build: from memory, else from disk (a finished
/// build's file and outline), else a new empty one.
pub async fn entry(
    root: &Path,
    controller: &str,
    job: &str,
    number: u64,
) -> otto_core::Result<Shared> {
    let stem = stem(root, controller, job, number)
        .ok_or_else(|| otto_core::Error::Invalid("Invalid controller id.".into()))?;
    if let Some((e, used)) = live().get_mut(&stem) {
        *used = Instant::now();
        return Ok(e.clone());
    }
    let log = with_ext(&stem, ".log");
    let outline_path = with_ext(&stem, ".outline.json");
    let disk = {
        let (log, outline_path) = (log.clone(), outline_path.clone());
        tokio::task::spawn_blocking(move || load_finished(&log, &outline_path))
            .await
            .ok()
            .flatten()
    };
    let e = match disk {
        Some(o) => Entry {
            parser: None,
            fetched: o.1,
            total: Some(o.1),
            more: false,
            complete: true,
            outline: Arc::new(o.0),
            carry: Vec::new(),
            log,
            outline_path,
            synced: None,
            grew: Instant::now(),
        },
        None => {
            // A partial file from an earlier run: its raw offset is gone, so start over.
            if let Some(dir) = log.parent() {
                tokio::fs::create_dir_all(dir).await.map_err(io_err)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = tokio::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
                        .await;
                }
            }
            tokio::fs::write(&log, b"").await.map_err(io_err)?;
            Entry {
                parser: Some(Parser::new()),
                outline: Arc::default(),
                fetched: 0,
                total: None,
                more: true,
                complete: false,
                carry: Vec::new(),
                log,
                outline_path,
                synced: None,
                grew: Instant::now(),
            }
        }
    };
    let incoming = e.fetched;
    let shared = Arc::new(tokio::sync::Mutex::new(e));
    let mut map = live();
    make_room(&mut map, incoming);
    Ok(map
        .entry(stem)
        .or_insert((shared, Instant::now()))
        .0
        .clone())
}

/// Read the build's console from Jenkins on its next read (an input was
/// answered: the quiet / paused wait no longer applies).
pub async fn wake(root: &Path, controller: &str, job: &str, number: u64) {
    let Some(stem) = stem(root, controller, job, number) else {
        return;
    };
    let kept = live().get(&stem).map(|(e, _)| e.clone());
    if let Some(e) = kept {
        e.lock().await.synced = None;
    }
}

/// Evict parsed build logs that nobody is currently holding and that have been
/// idle for at least [`LIVE_IDLE_TTL`], shrinking the map when empty.
pub fn sweep_idle() -> usize {
    sweep_idle_in(&mut live(), LIVE_IDLE_TTL)
}

fn sweep_idle_in(map: &mut HashMap<PathBuf, (Shared, Instant)>, ttl: Duration) -> usize {
    let before = map.len();
    map.retain(|_, (e, used)| Arc::strong_count(e) > 1 || used.elapsed() < ttl);
    let removed = before - map.len();
    if map.is_empty() {
        map.shrink_to_fit();
    }
    removed
}

/// Forget the least recently used builds that nobody is reading until one
/// more of `incoming` console bytes fits: at most [`LIVE_MAX`] builds and
/// [`LIVE_MAX_BYTES`] (a build being read counts and stays).
fn make_room(map: &mut HashMap<PathBuf, (Shared, Instant)>, incoming: u64) {
    loop {
        let held: u64 = map
            .values()
            .map(|(e, _)| e.try_lock().map_or(0, |g| g.fetched))
            .sum();
        if map.len() < LIVE_MAX && held + incoming <= LIVE_MAX_BYTES {
            return;
        }
        let Some(old) = map
            .iter()
            .filter(|(_, (e, _))| Arc::strong_count(e) == 1)
            .min_by_key(|(_, (_, used))| *used)
            .map(|(k, _)| k.clone())
        else {
            return;
        };
        map.remove(&old);
    }
}

fn io_err(e: std::io::Error) -> otto_core::Error {
    otto_core::Error::Internal(format!("Jenkins log cache: {e}"))
}

#[derive(serde::Deserialize, Serialize)]
struct Saved {
    fetched: u64,
    outline: Outline,
}

/// A finished build's outline, if its log file is the size it was parsed at.
#[allow(clippy::disallowed_methods)]
fn load_finished(log: &Path, outline_path: &Path) -> Option<(Outline, u64)> {
    let file = std::fs::File::open(outline_path).ok()?;
    let reader = std::io::BufReader::new(file);
    let saved: Saved = serde_json::from_reader(reader).ok()?;
    let len = std::fs::metadata(log).ok()?.len();
    (saved.outline.finished && saved.outline.bytes == len).then_some((saved.outline, saved.fetched))
}

/// Continue reading the console from Jenkins: at most [`SYNC_MAX_BYTES`] /
/// [`SYNC_MAX_TIME`], appending the cleaned text to the file and feeding the
/// parser. Once Jenkins has sent everything and stopped writing, the outline
/// is final and saved.
pub async fn sync(
    e: &mut Entry,
    c: &JenkinsClient,
    job: &str,
    number: u64,
    root: &Path,
) -> JResult<()> {
    if e.complete {
        return Ok(());
    }
    // `fetched` is Jenkins' raw offset of what the file holds; what was held
    // back last time lies past it and comes again.
    e.carry.clear();
    let path = format!(
        "{}{number}/logText/progressiveText?start={}",
        crate::client::job_path(job),
        e.fetched
    );
    let mut resp = c.get_stream(&path).await?;
    let header = |name: &str| {
        resp.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_owned)
    };
    let total: Option<u64> = header("x-text-size").and_then(|v| v.parse().ok());
    let more = header("x-more-data").as_deref() == Some("true");
    let file = tokio::fs::OpenOptions::new()
        .append(true)
        .open(&e.log)
        .await
        .map_err(|err| JenkinsError::Upstream(format!("Jenkins log cache: {err}")))?;
    let mut writer = tokio::io::BufWriter::with_capacity(64 * 1024, file);
    let started = Instant::now();
    let start = e.fetched;
    let mut ended = false;
    loop {
        let chunk = match resp.chunk().await {
            Ok(Some(c)) => c,
            Ok(None) => {
                ended = true;
                break;
            }
            Err(err) => {
                let _ = writer.flush().await;
                return Err(JenkinsError::Unreachable(format!(
                    "Reading the console from Jenkins failed ({err})."
                )));
            }
        };
        e.carry.extend_from_slice(&chunk);
        let (used, clean) = clean_prefix(&e.carry, false);
        append(e, &mut writer, used, &clean).await?;
        if e.fetched.saturating_sub(start) >= SYNC_MAX_BYTES || started.elapsed() >= SYNC_MAX_TIME {
            break;
        }
    }
    if let Some(t) = total {
        e.total = Some(t.max(e.fetched));
    }
    let now = Instant::now();
    e.synced = ended.then_some(now);
    if e.fetched > start {
        e.grew = now;
    }
    if ended {
        e.more = more;
        if !more {
            // The console is complete: whatever was held back is text.
            let (used, clean) = clean_prefix(&e.carry, true);
            append(e, &mut writer, used, &clean).await?;
        }
        writer
            .flush()
            .await
            .map_err(|err| JenkinsError::Upstream(format!("Jenkins log cache: {err}")))?;
        drop(writer);
        // Read to its end: Jenkins' own offset is exact (the count above
        // assumes every CRLF was Jenkins' LF, which a Windows agent's own
        // CRLF is not), less what was held back.
        if let Some(t) = total {
            e.fetched = t.saturating_sub((e.carry.len() as u64).saturating_sub(crlfs(&e.carry)));
        }
        if !more {
            finish(e, root).await;
        }
    } else {
        writer
            .flush()
            .await
            .map_err(|err| JenkinsError::Upstream(format!("Jenkins log cache: {err}")))?;
    }
    Ok(())
}

/// `progressiveText` sends the log's LF as CRLF while its offsets
/// (`start`, `X-Text-Size`) count the file's bytes: the CRLF pairs in
/// `raw`, to take off the bytes read.
fn crlfs(raw: &[u8]) -> u64 {
    raw.windows(2).filter(|w| w == b"\r\n").count() as u64
}

async fn append(
    e: &mut Entry,
    file: &mut tokio::io::BufWriter<tokio::fs::File>,
    used: usize,
    clean: &[u8],
) -> JResult<()> {
    if used == 0 {
        return Ok(());
    }
    file.write_all(clean)
        .await
        .map_err(|err| JenkinsError::Upstream(format!("Jenkins log cache: {err}")))?;
    if let Some(p) = e.parser.as_mut() {
        p.feed(clean);
    }
    e.fetched = e
        .fetched
        .saturating_add((used as u64).saturating_sub(crlfs(&e.carry[..used])));
    e.carry.drain(..used);
    Ok(())
}

/// Settle the outline, save it beside the log, and trim the cache.
async fn finish(e: &mut Entry, root: &Path) {
    let Some(mut p) = e.parser.take() else { return };
    p.finish();
    e.outline = p.outline();
    e.complete = true;
    let saved = Saved {
        fetched: e.fetched,
        outline: (*e.outline).clone(),
    };
    let (path, root, keep) = (e.outline_path.clone(), root.to_path_buf(), e.log.clone());
    let _ = tokio::task::spawn_blocking(move || {
        use std::io::Write;
        use std::sync::atomic::{AtomicU64, Ordering};
        static TMP_SEQ: AtomicU64 = AtomicU64::new(1);
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = with_ext(&path, &format!(".{}.{seq}.tmp", std::process::id()));
        let write_res = (|| -> std::io::Result<()> {
            let file = std::fs::File::create(&tmp)?;
            let mut writer = std::io::BufWriter::new(file);
            serde_json::to_writer(&mut writer, &saved)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            writer.flush()?;
            writer.into_inner().map_err(|e| e.into_error())?.sync_all()?;
            Ok(())
        })();
        match write_res {
            Ok(()) => {
                if let Err(err) = std::fs::rename(&tmp, &path) {
                    let _ = std::fs::remove_file(&tmp);
                    tracing::warn!(error = %err, path = %path.display(), "jenkins joblog: outline rename failed");
                }
            }
            Err(err) => {
                let _ = std::fs::remove_file(&tmp);
                tracing::warn!(error = %err, path = %tmp.display(), "jenkins joblog: outline write failed");
            }
        }
        evict(&root, CAP_BYTES, &keep);
    })
    .await;
}

/// How much of `raw` can be cleaned now, and the cleaned text: hidden
/// console notes (`ESC[8mha:…ESC[0m`) removed and CRLF made LF. Unless
/// `last`, an unterminated note, a partial note opener or a trailing CR at the
/// end are held back for the next bytes.
pub fn clean_prefix(raw: &[u8], last: bool) -> (usize, Vec<u8>) {
    let mut safe = raw.len();
    if !last {
        if let Some(p) = rfind(raw, NOTE_OPEN) {
            if find(&raw[p..], NOTE_CLOSE).is_none() {
                safe = p;
            }
        }
        // A note opener cut by the chunk boundary.
        for k in 1..NOTE_OPEN.len() {
            if safe >= k && raw[..safe].ends_with(&NOTE_OPEN[..k]) {
                safe -= k;
                break;
            }
        }
        if safe > 0 && raw[safe - 1] == b'\r' {
            safe -= 1;
        }
    }
    let mut out = Vec::with_capacity(safe);
    let mut i = 0;
    let src = &raw[..safe];
    while let Some(p) = find(&src[i..], NOTE_OPEN) {
        out.extend_from_slice(&src[i..i + p]);
        match find(&src[i + p..], NOTE_CLOSE) {
            Some(q) => i += p + q + NOTE_CLOSE.len(),
            None => {
                i = src.len();
                break;
            }
        }
    }
    out.extend_from_slice(&src[i..]);
    // CRLF → LF.
    if out.contains(&b'\r') {
        let mut w = 0;
        for r in 0..out.len() {
            if out[r] == b'\r' && out.get(r + 1) == Some(&b'\n') {
                continue;
            }
            out[w] = out[r];
            w += 1;
        }
        out.truncate(w);
    }
    (safe, out)
}

fn find(h: &[u8], n: &[u8]) -> Option<usize> {
    let first = n[0];
    let mut from = 0;
    while let Some(p) = h[from..].iter().position(|&b| b == first) {
        let at = from + p;
        if h[at..].starts_with(n) {
            return Some(at);
        }
        from = at + 1;
    }
    None
}

fn rfind(h: &[u8], n: &[u8]) -> Option<usize> {
    (0..=h.len().checked_sub(n.len())?)
        .rev()
        .find(|&i| h[i] == n[0] && h[i..].starts_with(n))
}

/// The cache's size on disk.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Usage {
    pub bytes: u64,
    pub builds: u64,
    pub cap_bytes: u64,
}

/// What [`clear`] removed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Cleared {
    pub removed_bytes: u64,
    pub removed_builds: u64,
}

/// Every cached file: (log stem, bytes of its files, finished, modified).
#[allow(clippy::disallowed_methods)]
fn files(root: &Path) -> Vec<(PathBuf, u64, bool, SystemTime)> {
    let mut by_stem: HashMap<PathBuf, (u64, bool, SystemTime)> = HashMap::new();
    let Ok(ctls) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    for ctl in ctls.flatten() {
        let Ok(files) = std::fs::read_dir(ctl.path()) else {
            continue;
        };
        for f in files.flatten() {
            let p = f.path();
            let Some(name) = p.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let Some(base) = name.split('.').next() else {
                continue;
            };
            let Ok(meta) = f.metadata() else { continue };
            let slot =
                by_stem
                    .entry(ctl.path().join(base))
                    .or_insert((0, false, SystemTime::UNIX_EPOCH));
            slot.0 += meta.len();
            if name.ends_with(".outline.json") {
                slot.1 = true;
            }
            if name.ends_with(".log") {
                slot.2 = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            }
        }
    }
    by_stem
        .into_iter()
        .map(|(k, (b, f, m))| (k, b, f, m))
        .collect()
}

/// The cache's size (Settings → Storage).
pub fn usage(root: &Path) -> Usage {
    let all = files(root);
    Usage {
        bytes: all.iter().map(|f| f.1).sum(),
        builds: all.len() as u64,
        cap_bytes: CAP_BYTES,
    }
}

/// Remove every cached log and outline; builds are read from Jenkins again when opened.
#[allow(clippy::disallowed_methods)]
pub fn clear(root: &Path) -> Cleared {
    let u = usage(root);
    live().clear();
    let _ = std::fs::remove_dir_all(root);
    Cleared {
        removed_bytes: u.bytes,
        removed_builds: u.builds,
    }
}

/// Forget the builds kept in memory whose log file is gone (Settings →
/// Storage removed it), so their next read starts over from Jenkins instead
/// of failing on the missing file.
/// Forget the builds held in memory (a daemon restart does; tests).
pub fn forget_memory() {
    live().clear();
}

#[allow(clippy::disallowed_methods)]
pub fn forget_removed() {
    live().retain(|stem, _| with_ext(stem, ".log").exists());
}

/// Remove the oldest finished builds until the cache fits `cap`; a running
/// build (no outline yet) and `keep` stay.
#[allow(clippy::disallowed_methods)]
pub fn evict(root: &Path, cap: u64, keep: &Path) {
    let mut all = files(root);
    let mut total: u64 = all.iter().map(|f| f.1).sum();
    if total <= cap {
        return;
    }
    all.sort_by_key(|f| f.3);
    let keep = keep.with_extension("");
    for (stem, bytes, finished, _) in all {
        if total <= cap {
            break;
        }
        if !finished || stem == keep {
            continue;
        }
        let name = stem
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        live().retain(|k, _| k != &stem);
        for ext in [".log", ".outline.json"] {
            let _ = std::fs::remove_file(stem.with_file_name(format!("{name}{ext}")));
        }
        total = total.saturating_sub(bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kept(fetched: u64) -> Shared {
        Arc::new(tokio::sync::Mutex::new(Entry {
            parser: None,
            outline: Arc::default(),
            fetched,
            total: Some(fetched),
            more: false,
            complete: true,
            carry: Vec::new(),
            log: PathBuf::new(),
            outline_path: PathBuf::new(),
            synced: None,
            grew: Instant::now(),
        }))
    }

    #[test]
    fn large_logs_kept_in_memory_do_not_add_up() {
        const MB: u64 = 1024 * 1024;
        let t = Instant::now();
        let mut map: HashMap<PathBuf, (Shared, Instant)> = HashMap::new();
        let read = kept(30 * MB); // someone is reading it: stays
        let _reader = read.clone();
        map.insert("read".into(), (read, t));
        map.insert("old".into(), (kept(30 * MB), t + Duration::from_secs(1)));
        map.insert("small".into(), (kept(MB), t + Duration::from_secs(2)));
        // Another large log: the idle large one goes, oldest first; the rest fit.
        make_room(&mut map, 20 * MB);
        let mut left: Vec<_> = map.keys().cloned().collect();
        left.sort();
        assert_eq!(left, [PathBuf::from("read"), PathBuf::from("small")]);
        // Nothing idle is left to forget past the cap: the reader stays.
        make_room(&mut map, 100 * MB);
        assert_eq!(map.len(), 1);
        assert!(map.contains_key(Path::new("read")));
        // The count cap still holds for small logs.
        let mut map: HashMap<PathBuf, (Shared, Instant)> = (0..LIVE_MAX)
            .map(|i| {
                (
                    PathBuf::from(i.to_string()),
                    (kept(MB), t + Duration::from_secs(i as u64)),
                )
            })
            .collect();
        make_room(&mut map, MB);
        assert_eq!(map.len(), LIVE_MAX - 1);
        assert!(!map.contains_key(Path::new("0")));
    }

    #[test]
    fn sweep_idle_evicts_expired_unheld_logs_and_keeps_active_readers() {
        const MB: u64 = 1024 * 1024;
        let now = Instant::now();
        let old = now - Duration::from_secs(60);
        let mut map: HashMap<PathBuf, (Shared, Instant)> = HashMap::new();
        let active = kept(10 * MB);
        let _holder = active.clone();
        map.insert("active".into(), (active, old));
        map.insert("stale".into(), (kept(20 * MB), old));
        map.insert("fresh".into(), (kept(5 * MB), now));
        let evicted = sweep_idle_in(&mut map, Duration::from_secs(30));
        assert_eq!(evicted, 1);
        assert!(map.contains_key(Path::new("active")));
        assert!(map.contains_key(Path::new("fresh")));
        assert!(!map.contains_key(Path::new("stale")));
        drop(_holder);
        let evicted2 = sweep_idle_in(&mut map, Duration::ZERO);
        assert_eq!(evicted2, 2);
        assert!(map.is_empty());
    }
}
