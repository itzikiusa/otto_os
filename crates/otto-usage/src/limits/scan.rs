//! Find the newest Codex limit snapshot under one sessions root.
//!
//! The rollouts already hold it (every `token_count` line). A read walks
//! the newest day directories, opens the most recently
//! written rollouts and reads each one's tail backwards until a snapshot turns
//! up. A rollout whose turn the plan refused carries no numbers, only the
//! `usage_limit_exceeded` error: that is kept as the newest limit hit and the
//! walk goes on to older rollouts for the last real snapshot (an hourly job
//! failing for days writes dozens of such rollouts). A short per-root cache
//! keeps a page that polls from re-reading files.
//! Blocking by contract — the async entry point runs it on the blocking pool.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime};

use chrono::{DateTime, Utc};

use otto_transcript::limits::{parse_codex_rate_limits, CodexLimitsLine, LimitSnapshot};

/// Day directories (`YYYY/MM/DD`) looked at, newest first.
const MAX_DAY_DIRS: usize = 10;
/// Rollouts opened per read at most, most recently written first. A write
/// can be a tool update to a session with an older limit reading.
const MAX_FILES: usize = 64;
/// Fast initial tail read per rollout: nearly every active rollout has a
/// `token_count` line within the last 64 KiB. Only expands to [`TAIL_BYTES`]
/// when the fast read was truncated and yielded no main snapshot.
const FAST_TAIL_BYTES: u64 = 64 * 1024;
/// Maximum tail bytes read from the end of one rollout on fallback.
const TAIL_BYTES: u64 = 1024 * 1024;
/// Bytes read per walk in all (refused turns' rollouts are a few KB each).
const MAX_BYTES: u64 = 16 * TAIL_BYTES;
/// How long one root's answer is reused without re-statting rollouts.
const CACHE_TTL: Duration = Duration::from_secs(90);
/// Bounded set of most recently modified rollout files stat-validated on cache
/// hits so appending to a concurrent session's rollout immediately busts TTL.
const WATCHED_ROLLOUTS_MAX: usize = 8;

/// What one root's newest rollouts say.
#[derive(Debug, Clone, Default)]
pub(crate) struct Found {
    /// The newest main-allowance snapshot.
    pub main: Option<LimitSnapshot>,
    /// Model-specific buckets seen beside it (one per `limit_id`).
    pub extra: Vec<LimitSnapshot>,
    /// At least one rollout exists under the root.
    pub any_rollout: bool,
    /// A `token_count` line said `rate_limits: null` (API-key login).
    pub saw_no_limits: bool,
    /// The newest turn refused with `usage_limit_exceeded`.
    pub limit_hit: Option<LimitHit>,
}

/// A turn the plan refused.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct LimitHit {
    pub at: DateTime<Utc>,
    /// From the error's "try again at …", when it parsed.
    pub resets_at: Option<DateTime<Utc>>,
}

#[derive(Clone)]
struct CacheEntry {
    at: Instant,
    /// Top [`WATCHED_ROLLOUTS_MAX`] most recently modified rollouts
    /// `(path, mtime, len)` at scan time; checked on every read so an append
    /// to ANY active concurrent rollout bypasses the TTL immediately.
    watched_files: Vec<(PathBuf, SystemTime, u64)>,
    /// `(dir, mtime)` of the watched rollouts' ancestor dirs up to `root`
    /// (day/month/year/root, deduplicated). Checked on every read so a newly
    /// created rollout or new day dir bypasses the TTL immediately.
    watched_dirs: Vec<(PathBuf, Option<SystemTime>)>,
    found: Arc<Found>,
}

type Cache = Mutex<HashMap<PathBuf, CacheEntry>>;
static CACHE: OnceLock<Cache> = OnceLock::new();

fn cache() -> &'static Cache {
    CACHE.get_or_init(Default::default)
}

/// Clear every cached rollout scan so the next read rescans disk unconditionally.
pub(crate) fn invalidate_cache() {
    cache().lock().unwrap_or_else(|e| e.into_inner()).clear();
}

fn dir_mtime(dir: &Path) -> Option<SystemTime> {
    std::fs::metadata(dir).ok().and_then(|m| m.modified().ok())
}

fn watched_dirs_for(
    root: &Path,
    watched_files: &[(PathBuf, SystemTime, u64)],
) -> Vec<(PathBuf, Option<SystemTime>)> {
    let mut seen: std::collections::HashSet<&Path> = std::collections::HashSet::with_capacity(16);
    let mut dirs = Vec::with_capacity(16);
    for (file, _, _) in watched_files {
        if let Some(mut cur) = file.parent() {
            for _ in 0..4 {
                if !cur.starts_with(root) {
                    break;
                }
                if seen.insert(cur) {
                    dirs.push(cur.to_path_buf());
                }
                if cur == root {
                    break;
                }
                match cur.parent() {
                    Some(p) => cur = p,
                    None => break,
                }
            }
        }
    }
    if seen.insert(root) {
        dirs.push(root.to_path_buf());
    }
    dirs.into_iter()
        .map(|d| {
            let m = dir_mtime(&d);
            (d, m)
        })
        .collect()
}

fn entry_still_fresh(entry: &CacheEntry) -> bool {
    for (path, mtime, len) in &entry.watched_files {
        let Ok(meta) = std::fs::metadata(path) else {
            return false;
        };
        let cur_mtime = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
        if cur_mtime != *mtime || meta.len() != *len {
            return false;
        }
    }
    for (dir, prev_mtime) in &entry.watched_dirs {
        if dir_mtime(dir) != *prev_mtime {
            return false;
        }
    }
    true
}

/// [`scan_root`] behind a [`CACHE_TTL`] per-root cache with cheap stat
/// validation on the newest rollouts and their day/ancestor dirs (so live
/// updates in concurrent sessions or newly created rollouts bypass TTL immediately).
pub(crate) fn latest_cached(root: &Path) -> Arc<Found> {
    let cached = {
        let map = cache().lock().unwrap_or_else(|e| e.into_inner());
        map.get(root).cloned()
    };
    let stale_entry = if let Some(entry) = cached {
        let stats_match = entry_still_fresh(&entry);
        if stats_match && entry.at.elapsed() < CACHE_TTL {
            return entry.found;
        }
        // Only allow TTL-expiry reuse when no watched stat changed.
        stats_match.then_some((entry.watched_files, entry.found))
    } else {
        None
    };
    let files = newest_rollouts(root);
    let watched_files: Vec<(PathBuf, SystemTime, u64)> =
        files.iter().take(WATCHED_ROLLOUTS_MAX).cloned().collect();
    let watched_dirs = watched_dirs_for(root, &watched_files);
    if let Some((prev_watched, prev_found)) = stale_entry {
        if prev_watched == watched_files {
            let mut map = cache().lock().unwrap_or_else(|e| e.into_inner());
            map.insert(
                root.to_path_buf(),
                CacheEntry {
                    at: Instant::now(),
                    watched_files,
                    watched_dirs,
                    found: prev_found.clone(),
                },
            );
            return prev_found;
        }
    }
    let found = Arc::new(scan_rollouts(&files));
    let mut map = cache().lock().unwrap_or_else(|e| e.into_inner());
    if map.len() > 64 {
        map.retain(|_, entry| entry.at.elapsed() < CACHE_TTL);
    }
    map.insert(
        root.to_path_buf(),
        CacheEntry {
            at: Instant::now(),
            watched_files,
            watched_dirs,
            found: found.clone(),
        },
    );
    found
}

/// The newest snapshot per `limit_id` under `root` (no cache).
#[cfg(test)]
pub(crate) fn scan_root(root: &Path) -> Found {
    let files = newest_rollouts(root);
    scan_rollouts(&files)
}

fn scan_rollouts(files: &[(PathBuf, SystemTime, u64)]) -> Found {
    let mut found = Found {
        any_rollout: !files.is_empty(),
        ..Default::default()
    };
    let mut read = 0;
    for (file, modified, _) in files {
        // The normal case still reads a single tail. Keep looking if another
        // file was written after the newest token_count we have seen.
        if read >= MAX_BYTES
            || found
                .main
                .as_ref()
                .is_some_and(|s| DateTime::<Utc>::from(*modified) < s.taken_at)
        {
            break;
        }
        let mut local = Found::default();
        read += scan_file(file, &mut local);
        found.saw_no_limits |= local.saw_no_limits;
        if let Some(hit) = local.limit_hit {
            if found.limit_hit.is_none_or(|h| h.at < hit.at) {
                found.limit_hit = Some(hit);
            }
        }
        if let Some(main) = local.main {
            if found
                .main
                .as_ref()
                .is_none_or(|s| s.taken_at < main.taken_at)
            {
                found.main = Some(main);
            }
        }
        for extra in local.extra {
            if let Some(prev) = found
                .extra
                .iter_mut()
                .find(|e| e.limit_id == extra.limit_id)
            {
                if prev.taken_at < extra.taken_at {
                    *prev = extra;
                }
            } else {
                found.extra.push(extra);
            }
        }
    }
    found
}

/// Fold one rollout's tail into `found`: lines newest first, the first
/// snapshot per `limit_id` wins within this rollout.
/// Reads [`FAST_TAIL_BYTES`] first and only expands to [`TAIL_BYTES`] when the
/// file was truncated and no main snapshot or no-limits marker was found.
/// Returns the bytes read.
fn scan_file(file: &Path, found: &mut Found) -> u64 {
    let Some((text, truncated)) = read_tail(file, FAST_TAIL_BYTES) else {
        return 0;
    };
    let had_no_limits = found.saw_no_limits;
    fold_tail_text(&text, found);
    let mut read = text.len() as u64;
    let saw_no_limits_here = !had_no_limits && found.saw_no_limits;
    if truncated && found.main.is_none() && !saw_no_limits_here {
        if let Some((full_text, _)) = read_tail(file, TAIL_BYTES) {
            fold_tail_text(&full_text, found);
            read += full_text.len() as u64;
        }
    }
    read
}

fn fold_tail_text(text: &str, found: &mut Found) {
    for line in text.lines().rev() {
        match parse_codex_rate_limits(line) {
            Some(CodexLimitsLine::Snapshot(s)) => {
                if s.is_main() {
                    if found.main.is_none() {
                        found.main = Some(s);
                    }
                } else if !found.extra.iter().any(|e| e.limit_id == s.limit_id) {
                    found.extra.push(s);
                }
            }
            Some(CodexLimitsLine::NoLimits) => found.saw_no_limits = true,
            Some(CodexLimitsLine::LimitHit { at, resets_at })
                if found.limit_hit.is_none_or(|h| at > h.at) =>
            {
                found.limit_hit = Some(LimitHit { at, resets_at });
            }
            _ => {}
        }
    }
}

/// The last `max_bytes` of `file`, starting at a line boundary, plus whether
/// the file was longer than `max_bytes` (i.e. truncated at the front).
fn read_tail(file: &Path, max_bytes: u64) -> Option<(String, bool)> {
    let mut f = std::fs::File::open(file).ok()?;
    let len = f.metadata().ok()?.len();
    let start = len.saturating_sub(max_bytes);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::with_capacity((len - start) as usize);
    f.read_to_end(&mut buf).ok()?;
    let body = if start > 0 {
        // Drop the partial first line.
        let cut = buf
            .iter()
            .position(|b| *b == b'\n')
            .map_or(buf.len(), |i| i + 1);
        &buf[cut..]
    } else {
        &buf[..]
    };
    Some((String::from_utf8_lossy(body).into_owned(), start > 0))
}

/// Rollouts under the newest [`MAX_DAY_DIRS`] day directories, most recently
/// written first, at most [`MAX_FILES`]. A long session started days ago
/// still sorts first by its write time.
fn newest_rollouts(root: &Path) -> Vec<(PathBuf, SystemTime, u64)> {
    let mut days = Vec::new();
    'walk: for year in numeric_subdirs(root) {
        for month in numeric_subdirs(&year) {
            for day in numeric_subdirs(&month) {
                days.push(day);
                if days.len() >= MAX_DAY_DIRS {
                    break 'walk;
                }
            }
        }
    }
    // Flat roots (an isolated e2e fixture dir) hold rollouts directly.
    days.push(root.to_path_buf());
    let mut files: Vec<(SystemTime, PathBuf, u64)> = days
        .iter()
        .flat_map(|d| list_dir(d.as_path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("rollout-") && n.ends_with(".jsonl"))
        })
        .filter_map(|p| {
            let meta = std::fs::metadata(&p).ok()?;
            meta.is_file().then(|| {
                (
                    meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                    p,
                    meta.len(),
                )
            })
        })
        .collect();
    files.sort_by_key(|f| std::cmp::Reverse(f.0));
    files.truncate(MAX_FILES);
    files.into_iter().map(|(m, p, len)| (p, m, len)).collect()
}

/// All-digit subdirectories (`2026`, `11`, `12`), highest first.
fn numeric_subdirs(dir: &Path) -> Vec<PathBuf> {
    let mut out: Vec<(u32, PathBuf)> = list_dir(dir)
        .into_iter()
        .filter(|p| p.is_dir())
        .filter_map(|p| {
            let n: u32 = p.file_name()?.to_str()?.parse().ok()?;
            Some((n, p))
        })
        .collect();
    out.sort_by_key(|d| std::cmp::Reverse(d.0));
    out.into_iter().map(|(_, p)| p).collect()
}

#[allow(clippy::disallowed_methods)] // blocking by contract: run on the blocking pool (limits::remaining_limits)
fn list_dir(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|rd| rd.flatten().map(|e| e.path()).collect())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token_line(ts: &str, limit_id: &str, used: f64) -> String {
        format!(
            r#"{{"timestamp":"{ts}","type":"event_msg","payload":{{"type":"token_count","info":null,"rate_limits":{{"limit_id":"{limit_id}","limit_name":null,"primary":{{"used_percent":{used},"window_minutes":300,"resets_at":1794983830}},"secondary":null,"credits":null,"plan_type":"pro","rate_limit_reached_type":null}}}}}}"#
        )
    }

    fn write(path: &Path, lines: &[String]) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, lines.join("\n") + "\n").unwrap();
    }

    #[test]
    fn newest_line_of_the_newest_rollout_wins() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("2026/11/10/rollout-a.jsonl");
        write(&old, &[token_line("2026-11-10T10:00:00Z", "codex", 90.0)]);
        let new = dir.path().join("2026/11/12/rollout-b.jsonl");
        write(
            &new,
            &[
                token_line("2026-11-12T10:00:00Z", "codex", 10.0),
                token_line("2026-11-12T10:05:00Z", "codex", 12.0),
                token_line("2026-11-12T10:05:01Z", "codex_other", 3.0),
            ],
        );
        // The older day's file was written first.
        let earlier = SystemTime::now() - Duration::from_secs(3600);
        std::fs::File::options()
            .write(true)
            .open(&old)
            .unwrap()
            .set_modified(earlier)
            .unwrap();
        let found = scan_root(dir.path());
        assert!(found.any_rollout);
        let main = found.main.unwrap();
        assert_eq!(main.windows[0].used_percent, 12.0);
        assert_eq!(found.extra.len(), 1);
        assert_eq!(found.extra[0].limit_id.as_deref(), Some("codex_other"));
    }

    #[test]
    fn tool_output_on_an_older_session_cannot_roll_back_the_reading() {
        let dir = tempfile::tempdir().unwrap();
        let old = dir.path().join("rollout-old.jsonl");
        let new = dir.path().join("rollout-new.jsonl");
        write(
            &old,
            &[
                token_line("2026-11-12T10:00:00Z", "codex", 10.),
                "tool output".into(),
            ],
        );
        write(&new, &[token_line("2026-11-12T10:05:00Z", "codex", 30.)]);
        let at: SystemTime = "2026-11-12T10:06:00Z"
            .parse::<DateTime<Utc>>()
            .unwrap()
            .into();
        let files = [(old, at + Duration::from_secs(60), 0), (new, at, 0)];
        assert_eq!(
            scan_rollouts(&files).main.unwrap().windows[0].used_percent,
            30.
        );
    }

    #[test]
    fn api_key_rollouts_and_empty_roots_are_told_apart() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!scan_root(dir.path()).any_rollout);
        write(
            &dir.path().join("2026/11/12/rollout-c.jsonl"),
            &[r#"{"timestamp":"2026-11-12T10:00:00Z","type":"event_msg","payload":{"type":"token_count","info":{},"rate_limits":null}}"#.to_string()],
        );
        let found = scan_root(dir.path());
        assert!(found.any_rollout && found.saw_no_limits && found.main.is_none());
    }

    /// What a `codex exec` turn writes when the plan is used up.
    fn refused_turn(ts: &str) -> Vec<String> {
        vec![
            format!(
                r#"{{"timestamp":"{ts}","type":"event_msg","payload":{{"type":"token_count","info":null,"rate_limits":{{"limit_id":"premium","limit_name":null,"primary":null,"secondary":null,"credits":{{"has_credits":false,"unlimited":false,"balance":"0"}},"plan_type":null,"rate_limit_reached_type":null}}}}}}"#
            ),
            format!(
                r#"{{"timestamp":"{ts}","type":"event_msg","payload":{{"type":"task_complete","last_agent_message":null,"error":{{"message":"You’ve hit your usage limit. Visit https://chatgpt.com/settings/usage to purchase more credits or try again at Nov 18th, 2026 8:42 AM.","codex_error_info":"usage_limit_exceeded"}}}}}}"#
            ),
        ]
    }

    #[test]
    fn refused_turns_do_not_hide_the_last_real_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("2026/11/13/rollout-real.jsonl");
        write(&real, &[token_line("2026-11-13T09:33:37Z", "codex", 100.0)]);
        let base = SystemTime::now() - Duration::from_secs(40 * 3600);
        std::fs::File::options()
            .write(true)
            .open(&real)
            .unwrap()
            .set_modified(base)
            .unwrap();
        // More failed hourly runs than the old 16-file walk looked at.
        for i in 0..30u64 {
            let f = dir
                .path()
                .join(format!("2026/11/16/rollout-fail-{i:02}.jsonl"));
            write(
                &f,
                &refused_turn(&format!("2026-11-16T{:02}:00:00Z", i % 24)),
            );
            std::fs::File::options()
                .write(true)
                .open(&f)
                .unwrap()
                .set_modified(base + Duration::from_secs(3600 * (i + 1)))
                .unwrap();
        }
        let found = scan_root(dir.path());
        let main = found.main.expect("the walk reached the real snapshot");
        assert_eq!(main.windows[0].used_percent, 100.0);
        assert!(
            found.extra.is_empty(),
            "the windowless placeholders are skipped"
        );
        assert!(
            !found.saw_no_limits,
            "a refused turn is not an API-key login"
        );
        let hit = found.limit_hit.unwrap();
        assert!(hit.at > main.taken_at);
        assert!(hit.resets_at.is_some());
    }

    #[test]
    fn a_large_rollout_is_read_from_its_tail() {
        let dir = tempfile::tempdir().unwrap();
        let filler = format!(
            r#"{{"timestamp":"2026-11-12T09:00:00Z","type":"response_item","payload":{{"text":"{}"}}}}"#,
            "x".repeat(4096)
        );
        let mut lines = vec![token_line("2026-11-12T08:00:00Z", "codex", 50.0)];
        lines.extend(std::iter::repeat_n(filler, 400));
        lines.push(token_line("2026-11-12T10:00:00Z", "codex", 7.0));
        write(&dir.path().join("rollout-flat.jsonl"), &lines);
        let main = scan_root(dir.path()).main.unwrap();
        assert_eq!(main.windows[0].used_percent, 7.0);
    }

    #[test]
    fn latest_cached_detects_updated_and_newly_created_rollouts_within_ttl() {
        let dir = tempfile::tempdir().unwrap();
        let first = dir.path().join("2026/11/12/rollout-a.jsonl");
        write(&first, &[token_line("2026-11-12T10:00:00Z", "codex", 15.0)]);
        // Set mtime slightly in the past so subsequent writes move both mtime and len.
        let past = SystemTime::now() - Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(&first)
            .unwrap()
            .set_modified(past)
            .unwrap();

        let snap1 = latest_cached(dir.path());
        assert_eq!(snap1.main.as_ref().unwrap().windows[0].used_percent, 15.0);

        // 1. Append a newer token_count line to the same rollout file within the 90s TTL.
        write(
            &first,
            &[
                token_line("2026-11-12T10:00:00Z", "codex", 15.0),
                token_line("2026-11-12T10:05:00Z", "codex", 42.0),
            ],
        );
        let snap2 = latest_cached(dir.path());
        assert_eq!(
            snap2.main.as_ref().unwrap().windows[0].used_percent,
            42.0,
            "updated rollout must bypass 90s TTL immediately"
        );

        // 2. Create a brand-new rollout file in the same day dir within the 90s TTL.
        let second = dir.path().join("2026/11/12/rollout-b.jsonl");
        write(
            &second,
            &[token_line("2026-11-12T10:10:00Z", "codex", 73.0)],
        );
        let snap3 = latest_cached(dir.path());
        assert_eq!(
            snap3.main.as_ref().unwrap().windows[0].used_percent,
            73.0,
            "newly created rollout in same day dir must bypass 90s TTL immediately"
        );

        // 3. Create a brand-new day directory within the 90s TTL.
        let next_day = dir.path().join("2026/11/13/rollout-c.jsonl");
        write(
            &next_day,
            &[token_line("2026-11-13T00:05:00Z", "codex", 5.0)],
        );
        let snap4 = latest_cached(dir.path());
        assert_eq!(
            snap4.main.as_ref().unwrap().windows[0].used_percent,
            5.0,
            "new day directory must bypass 90s TTL immediately"
        );
    }

    #[test]
    fn invalidate_cache_clears_stale_entries() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("2026/11/12/rollout-inv.jsonl");
        write(&file, &[token_line("2026-11-12T10:00:00Z", "codex", 22.0)]);
        let before = latest_cached(dir.path());
        assert_eq!(before.main.as_ref().unwrap().windows[0].used_percent, 22.0);
        assert!(cache()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(dir.path()));

        invalidate_cache();
        assert!(
            !cache()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains_key(dir.path()),
            "invalidate_cache must remove cached root entries"
        );

        // Rewrite with identical byte length & restored mtime: only cache invalidation catches it.
        let meta = std::fs::metadata(&file).unwrap();
        let orig_mtime = meta.modified().unwrap();
        write(&file, &[token_line("2026-11-12T10:00:00Z", "codex", 88.0)]);
        std::fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(orig_mtime)
            .unwrap();
        let after = latest_cached(dir.path());
        assert_eq!(after.main.as_ref().unwrap().windows[0].used_percent, 88.0);
    }

    #[test]
    fn latest_cached_detects_append_to_concurrent_rollout_within_ttl() {
        let dir = tempfile::tempdir().unwrap();
        let rollout_a = dir.path().join("2026/11/12/rollout-a.jsonl");
        let rollout_b = dir.path().join("2026/11/12/rollout-b.jsonl");
        write(
            &rollout_b,
            &[token_line("2026-11-12T10:00:00Z", "codex", 10.0)],
        );
        write(
            &rollout_a,
            &[token_line("2026-11-12T10:05:00Z", "codex", 20.0)],
        );
        let t_old = SystemTime::now() - Duration::from_secs(120);
        let t_mid = SystemTime::now() - Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(&rollout_b)
            .unwrap()
            .set_modified(t_old)
            .unwrap();
        std::fs::File::options()
            .write(true)
            .open(&rollout_a)
            .unwrap()
            .set_modified(t_mid)
            .unwrap();

        // Warm the 90s cache: rollout A is newest (20%).
        let warm = latest_cached(dir.path());
        assert_eq!(warm.main.as_ref().unwrap().windows[0].used_percent, 20.0);

        // Append a fresh limit snapshot to existing concurrent rollout B without
        // touching rollout A or creating/deleting any directory entries.
        use std::io::Write;
        let mut fb = std::fs::OpenOptions::new()
            .append(true)
            .open(&rollout_b)
            .unwrap();
        writeln!(fb, "{}", token_line("2026-11-12T10:06:00Z", "codex", 65.0)).unwrap();
        drop(fb);

        let updated = latest_cached(dir.path());
        assert_eq!(
            updated.main.as_ref().unwrap().windows[0].used_percent,
            65.0,
            "appending to concurrent rollout B while A is unchanged must bust 90s cache immediately"
        );
    }
}
