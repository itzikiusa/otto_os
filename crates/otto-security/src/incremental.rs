use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use otto_core::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::engine::{read_json, write_json, EngineKind, BASE_EXCLUDED_DIRS};
use crate::{Finding, ScanMode, ScanSettings};

type Snapshot = BTreeMap<String, String>;
const LINK_PREFIX: &str = "link:";

#[derive(Serialize, Deserialize)]
struct Cache {
    key: String,
    files: Snapshot,
    findings: Vec<Finding>,
}

#[derive(Clone)]
pub(crate) enum Selection {
    Full,
    Files(Vec<String>),
}

pub(crate) struct Plan {
    pub(crate) selection: Selection,
    files: Option<Snapshot>,
    previous: Vec<Finding>,
    mode: ScanMode,
}

pub(crate) struct CacheContext<'a> {
    dir: PathBuf,
    key: &'a str,
    settings: &'a ScanSettings,
}

impl<'a> CacheContext<'a> {
    pub(crate) fn new(dir: &Path, key: &'a str, settings: &'a ScanSettings) -> Self {
        Self {
            dir: dir.join("result-cache"),
            key,
            settings,
        }
    }

    pub(crate) async fn plan(
        &self,
        root: &Path,
        kind: EngineKind,
        cancel: &CancellationToken,
    ) -> Result<Plan> {
        let current = snapshot(root, self.settings, cancel).await?;
        let cached: Option<Cache> = read_json(&self.path(root)).await;
        Ok(plan(cached, current, self.key, kind, root))
    }

    pub(crate) async fn finish(
        &self,
        root: &Path,
        plan: Plan,
        mode: &mut ScanMode,
        mut findings: Vec<Finding>,
        cancel: &CancellationToken,
    ) -> Result<Vec<Finding>> {
        *mode = (*mode).max(plan.mode);
        if plan.mode == ScanMode::Cached {
            return Ok(plan.previous);
        }
        findings.extend(plan.previous);
        if let Some(files) = plan.files {
            // A concurrent save must never associate new file bytes with old findings.
            if snapshot(root, self.settings, cancel).await?.as_ref() == Some(&files) {
                if let Err(error) = self.save(root, files, &findings).await {
                    tracing::warn!(%error, "security results were not cached");
                }
            }
        }
        Ok(findings)
    }

    fn path(&self, root: &Path) -> PathBuf {
        let hash = hex::encode(Sha256::digest(root.as_os_str().as_encoded_bytes()));
        self.dir.join(format!("{hash}.json"))
    }

    async fn save(&self, root: &Path, files: Snapshot, findings: &[Finding]) -> Result<()> {
        #[derive(Serialize)]
        struct Record<'a> {
            key: &'a str,
            files: Snapshot,
            findings: &'a [Finding],
        }
        tokio::fs::create_dir_all(&self.dir)
            .await
            .map_err(crate::download::io_error)?;
        write_json(
            &self.path(root),
            &Record {
                key: self.key,
                files,
                findings,
            },
        )
        .await
    }
}

fn plan(
    cached: Option<Cache>,
    files: Option<Snapshot>,
    key: &str,
    kind: EngineKind,
    root: &Path,
) -> Plan {
    if let (Some(cache), Some(current)) = (cached.filter(|cache| cache.key == key), &files) {
        if &cache.files == current {
            return Plan {
                selection: Selection::Files(Vec::new()),
                files,
                previous: cache.findings,
                mode: ScanMode::Cached,
            };
        }
        if kind == EngineKind::Opengrep {
            let mut changed: Vec<_> = current
                .iter()
                .filter(|(path, hash)| cache.files.get(*path) != Some(*hash))
                .map(|(path, _)| path.clone())
                .collect();
            // Opengrep also scans folders the snapshot leaves out (`vendor`, `build`, …), so an
            // edit there goes unnoticed. Rescan those files instead of dropping their findings.
            let unhashed: BTreeSet<_> = cache
                .findings
                .iter()
                .map(|finding| &finding.path)
                .filter(|path| {
                    !current.contains_key(*path)
                        && !cache.files.contains_key(*path)
                        && root.join(path).is_file()
                })
                .cloned()
                .collect();
            changed.extend(unhashed.iter().cloned());
            changed.sort();
            // An ignore file can include an alias under an arbitrary name.
            let has_ignore_file = current.keys().any(|path| path.ends_with(".semgrepignore"));
            let scope_input = |path: &str, hash: &str| {
                path.ends_with(".semgrepignore")
                    || (has_ignore_file && hash.starts_with(LINK_PREFIX))
            };
            let removed_scope_input = cache
                .files
                .iter()
                .any(|(path, hash)| scope_input(path, hash) && !current.contains_key(path));
            // A cached path through another file can change even when the
            // reported location is unchanged. Rebuild the root in that case.
            let cross_file_change = cache.findings.iter().any(|finding| {
                finding.reachability.as_ref().is_some_and(|r| {
                    r.truncated
                        || r.steps.iter().filter_map(|s| s.path.as_ref()).any(|path| {
                            current.get(path) != cache.files.get(path)
                                || !current.contains_key(path)
                        })
                })
            });
            // The Stage-2 Java verifier reads helper classes, `.properties` files, and
            // `.gitignore` across files, so any change/removal of those files must trigger a full
            // re-verification so unchanged callers do not keep stale verdicts.
            let verifier_cross_file_input = |path: &str| {
                path.ends_with(".java")
                    || path.ends_with(".properties")
                    || path.ends_with(".gitignore")
            };
            let changed_or_removed_verifier_input =
                changed.iter().any(|path| verifier_cross_file_input(path))
                    || cache
                        .files
                        .keys()
                        .any(|path| verifier_cross_file_input(path) && !current.contains_key(path));
            if !cross_file_change
                && !removed_scope_input
                && !changed_or_removed_verifier_input
                && changed.len() <= 64
                && changed.iter().all(|path| {
                    include_safe(path)
                        && !current
                            .get(path)
                            .is_some_and(|hash| scope_input(path, hash))
                        && !cache
                            .files
                            .get(path)
                            .is_some_and(|hash| scope_input(path, hash))
                })
            {
                let changed_paths: HashSet<_> = changed.iter().map(String::as_str).collect();
                let previous = cache
                    .findings
                    .into_iter()
                    .filter(|finding| {
                        current.contains_key(&finding.path)
                            && !changed_paths.contains(finding.path.as_str())
                    })
                    .collect();
                return Plan {
                    selection: Selection::Files(changed),
                    files,
                    previous,
                    mode: ScanMode::Incremental,
                };
            }
        }
    }
    Plan {
        selection: Selection::Full,
        files,
        previous: Vec::new(),
        mode: ScanMode::Full,
    }
}

/// Whether Opengrep reads `path` in an include or exclude option as exactly that file.
pub(crate) fn include_safe(path: &str) -> bool {
    path.len() < 512 && !path.contains(['*', '?', '[', ']', '{', '}', '\\', '\n', '\r'])
}

pub(crate) fn exclude_globs_for_patterns(patterns: &[String]) -> Result<GlobSet> {
    let mut builder = GlobSetBuilder::new();
    for pattern in patterns {
        let glob = GlobBuilder::new(pattern)
            .literal_separator(true)
            .build()
            .map_err(|_| Error::Invalid(format!("Invalid exclude pattern: {pattern}")))?;
        builder.add(glob);
    }
    builder
        .build()
        .map_err(|_| Error::Invalid("Invalid scan exclude patterns.".into()))
}

pub(crate) fn exclude_globs_for_root(settings: &ScanSettings, root: &Path) -> Result<GlobSet> {
    let patterns = settings.effective_excludes_for_root(root);
    exclude_globs_for_patterns(&patterns)
}

pub(crate) fn exclude_globs(settings: &ScanSettings) -> Result<GlobSet> {
    let mut all = settings.excludes.clone();
    for entries in settings.root_excludes.values() {
        all.extend(entries.iter().cloned());
    }
    exclude_globs_for_patterns(&all)
}

async fn snapshot(
    root: &Path,
    settings: &ScanSettings,
    cancel: &CancellationToken,
) -> Result<Option<Snapshot>> {
    let root = root.to_path_buf();
    let excludes = exclude_globs_for_root(settings, &root)?;
    let cancel = cancel.clone();
    tokio::task::spawn_blocking(move || {
        let result = collect(&root, excludes, &cancel);
        if cancel.is_cancelled() {
            Err(crate::governor::cancelled())
        } else {
            // Unreadable or oversized inputs are scanned without result reuse.
            Ok(result)
        }
    })
    .await
    .map_err(|_| Error::Internal("security snapshot worker stopped".into()))?
}

const MAX_STAT_HASH_CACHE_ENTRIES: usize = 200_000;
const RACY_CLEAN_MARGIN: Duration = Duration::from_secs(2);

/// Process-wide stat-first `(mtime_nanos, len) -> sha256` cache so repeated
/// `snapshot()` calls across Trivy + Opengrep (`plan` + `finish`) don't re-read
/// and re-hash unchanged files 4x. Follows Git's racy-clean rule: only reuses
/// entries whose `mtime` is strictly older than `now - 2s`.
type StatStamp = (u128, u64);
type StatHashMap = HashMap<PathBuf, (u128, u64, String)>;
type PendingHashItem = (String, PathBuf, Option<StatStamp>);
type HashedItem = (String, PathBuf, String, Option<StatStamp>);

fn stat_hash_cache() -> &'static Mutex<StatHashMap> {
    static CACHE: OnceLock<Mutex<StatHashMap>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn stat_stamp(path: &Path) -> Option<(u128, u64, bool)> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if !meta.file_type().is_file() {
        return None;
    }
    let modified = meta.modified().ok()?;
    let mtime_nanos = modified
        .duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_nanos())?;
    let safe_to_cache = SystemTime::now()
        .checked_sub(RACY_CLEAN_MARGIN)
        .is_some_and(|cutoff| modified < cutoff);
    Some((mtime_nanos, meta.len(), safe_to_cache))
}

pub(crate) const EXTRA_PRUNED_BUILD_DIRS: &[&str] = &[
    "vendor",
    "dist",
    "build",
    ".svelte-kit",
    ".next",
    "__pycache__",
    "venv",
    ".m2",
    "coverage",
    ".turbo",
    ".cache",
];

fn collect(root: &Path, excludes: GlobSet, cancel: &CancellationToken) -> Option<Snapshot> {
    #[cfg(target_os = "macos")]
    let _background = crate::download::BackgroundThread::enter();

    let mut walk = ignore::WalkBuilder::new(root);
    walk.standard_filters(false).follow_links(false);
    walk.filter_entry({
        let root = root.to_path_buf();
        move |entry| {
            let Ok(path) = entry.path().strip_prefix(&root) else {
                return false;
            };
            if path.as_os_str().is_empty() {
                return true;
            }
            if BASE_EXCLUDED_DIRS
                .iter()
                .any(|name| entry.file_name() == *name)
            {
                return false;
            }
            if entry.file_type().is_some_and(|ft| ft.is_dir())
                && EXTRA_PRUNED_BUILD_DIRS
                    .iter()
                    .any(|name| entry.file_name() == *name)
            {
                return false;
            }
            !excludes.is_match(path)
        }
    });
    const MAX_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
    let mut total = 0u64;
    let mut files = BTreeMap::new();
    let mut links = Vec::new();
    struct WalkedRegular {
        relative: String,
        abs: PathBuf,
        stamp: Option<(u128, u64, bool)>,
    }
    let mut walked_regular: Vec<WalkedRegular> = Vec::new();

    // Perform the filesystem walk and `symlink_metadata` OUTSIDE the global cache mutex
    // so concurrent scans never stall waiting on another project's directory walk.
    for entry in walk.build() {
        if cancel.is_cancelled() {
            return None;
        }
        let entry = entry.ok()?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            continue;
        }
        if walked_regular.len() + links.len() >= 100_000 {
            return None;
        }
        let relative = entry.path().strip_prefix(root).ok()?.to_str()?;
        if kind.is_symlink() {
            links.push((relative.to_owned(), entry.path().to_owned()));
            continue;
        }
        if !kind.is_file() {
            return None;
        }
        let abs = entry.path().to_path_buf();
        let stamp = stat_stamp(&abs);
        walked_regular.push(WalkedRegular {
            relative: relative.to_owned(),
            abs,
            stamp,
        });
    }

    let mut to_hash: Vec<PendingHashItem> = Vec::new();
    {
        let cache = stat_hash_cache().lock().unwrap_or_else(|e| e.into_inner());
        for WalkedRegular {
            relative,
            abs,
            stamp,
        } in walked_regular
        {
            if let Some((mtime, len, safe)) = stamp {
                if safe {
                    if let Some((c_mtime, c_len, c_hash)) = cache.get(&abs) {
                        if *c_mtime == mtime && *c_len == len {
                            total = total.saturating_add(len);
                            if total > MAX_TOTAL_BYTES {
                                return None;
                            }
                            files.insert(relative, c_hash.clone());
                            continue;
                        }
                    }
                    to_hash.push((relative, abs, Some((mtime, len))));
                    continue;
                }
            }
            to_hash.push((relative, abs, None));
        }
    }

    if !to_hash.is_empty() {
        let total_atomic = AtomicU64::new(total);
        let failed = AtomicBool::new(false);
        let next = AtomicUsize::new(0);
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(1, 6)
            .min(to_hash.len());

        let hashed: Vec<HashedItem> = if workers <= 1 || to_hash.len() < 8 {
            let mut out = Vec::with_capacity(to_hash.len());
            let mut buffer = [0u8; 64 * 1024];
            for (relative, abs, stamp) in to_hash {
                if cancel.is_cancelled() {
                    return None;
                }
                let digest =
                    hash_single_file(&abs, &mut buffer, cancel, &total_atomic, MAX_TOTAL_BYTES)?;
                out.push((relative, abs, digest, stamp));
            }
            out
        } else {
            let to_hash_ref = &to_hash;
            let total_ref = &total_atomic;
            let failed_ref = &failed;
            let next_ref = &next;
            let chunks: Vec<Vec<HashedItem>> = std::thread::scope(|scope| {
                let mut handles = Vec::with_capacity(workers);
                for _ in 0..workers {
                    handles.push(scope.spawn(move || {
                        let mut local = Vec::new();
                        let mut buffer = [0u8; 64 * 1024];
                        loop {
                            if failed_ref.load(Ordering::Relaxed) || cancel.is_cancelled() {
                                break;
                            }
                            let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                            let Some((relative, abs, stamp)) = to_hash_ref.get(idx) else {
                                break;
                            };
                            match hash_single_file(
                                abs,
                                &mut buffer,
                                cancel,
                                total_ref,
                                MAX_TOTAL_BYTES,
                            ) {
                                Some(digest) => {
                                    local.push((relative.clone(), abs.clone(), digest, *stamp));
                                }
                                None => {
                                    failed_ref.store(true, Ordering::Relaxed);
                                    break;
                                }
                            }
                        }
                        local
                    }));
                }
                handles
                    .into_iter()
                    .map(|h| h.join().unwrap_or_default())
                    .collect()
            });
            if failed.load(Ordering::Relaxed) || cancel.is_cancelled() {
                return None;
            }
            chunks.into_iter().flatten().collect()
        };

        let mut cache = stat_hash_cache().lock().unwrap_or_else(|e| e.into_inner());
        if cache.len() + hashed.len() > MAX_STAT_HASH_CACHE_ENTRIES {
            cache.clear();
        }
        for (relative, abs, digest, stamp) in hashed {
            if let Some((mtime, len)) = stamp {
                cache.insert(abs, (mtime, len, digest.clone()));
            }
            files.insert(relative, digest);
        }
    }

    for (relative, link) in links {
        if cancel.is_cancelled() {
            return None;
        }
        // Reuse the digest of the in-scope regular file. Never open an alias as
        // an input or assume that a link to an untracked target captures its bytes.
        let target = link.canonicalize().ok()?;
        let name = target.strip_prefix(root).ok()?.to_str()?;
        let hash = files.get(name)?;
        files.insert(relative, format!("{LINK_PREFIX}{name}:{hash}"));
    }
    Some(files)
}

fn hash_single_file(
    path: &Path,
    buffer: &mut [u8; 64 * 1024],
    cancel: &CancellationToken,
    total: &AtomicU64,
    max_total: u64,
) -> Option<String> {
    let mut file = open_file(path).ok()?;
    let mut hash = Sha256::new();
    loop {
        if cancel.is_cancelled() {
            return None;
        }
        let length = file.read(buffer).ok()?;
        if length == 0 {
            break;
        }
        let prev = total.fetch_add(length as u64, Ordering::Relaxed);
        if prev.saturating_add(length as u64) > max_total {
            return None;
        }
        hash.update(&buffer[..length]);
    }
    Some(hex::encode(hash.finalize()))
}

pub(crate) fn open_file(path: &Path) -> io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    if file.metadata()?.is_file() {
        Ok(file)
    } else {
        Err(io::Error::other("scanner input changed type"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn local_file_symlinks_keep_result_reuse_but_invalidate_changed_inputs() {
        use std::fs;
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("real.go"), "package one").unwrap();
        fs::write(root.join("other.go"), "package one").unwrap();
        symlink("real.go", root.join("alias.go")).unwrap();
        let take = || collect(&root, GlobSet::empty(), &CancellationToken::new());
        let initial = take().expect("a local file alias should be cacheable");
        let cached = || Cache {
            key: "k".into(),
            files: initial.clone(),
            findings: Vec::new(),
        };
        for kind in [EngineKind::Trivy, EngineKind::Opengrep] {
            assert_eq!(
                plan(Some(cached()), take(), "k", kind, &root).mode,
                ScanMode::Cached
            );
        }

        fs::write(root.join("real.go"), "package two").unwrap();
        let changed = plan(Some(cached()), take(), "k", EngineKind::Opengrep, &root);
        assert!(
            matches!(changed.selection, Selection::Files(files) if files == ["alias.go", "real.go"])
        );
        fs::write(root.join("real.go"), "package one").unwrap();
        fs::remove_file(root.join("alias.go")).unwrap();
        symlink("other.go", root.join("alias.go")).unwrap();
        assert_ne!(take(), Some(initial));
    }

    /// Opengrep scans folders the snapshot leaves out (`vendor`, `build`, …). Editing another
    /// file must not drop what it found there.
    #[test]
    fn findings_outside_the_snapshot_are_rescanned_not_dropped() {
        use std::fs;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::create_dir_all(root.join("build")).unwrap();
        fs::write(root.join("build/gen.go"), "package gen").unwrap();
        fs::write(root.join("main.go"), "package one").unwrap();
        let take = || collect(&root, GlobSet::empty(), &CancellationToken::new());
        let finding = |path: &str| -> Finding {
            serde_json::from_value(serde_json::json!({
                "fingerprint": path, "engine": "opengrep", "check": "sast", "severity": "high",
                "root": root, "path": path, "line": 1, "rule": "r", "title": "t",
                "description": "d", "fix": ""
            }))
            .unwrap()
        };
        let cache = Cache {
            key: "k".into(),
            files: take().unwrap(),
            findings: vec![finding("build/gen.go"), finding("build/gone.go")],
        };
        fs::write(root.join("main.go"), "package two").unwrap();
        let next = plan(Some(cache), take(), "k", EngineKind::Opengrep, &root);
        assert!(
            matches!(next.selection, Selection::Files(files) if files == ["build/gen.go", "main.go"])
        );
        assert!(next.previous.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn local_linked_ignore_inputs_require_a_full_scan_after_edits_or_deletion() {
        use std::fs;
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        fs::write(root.join("ignore-patterns"), "generated.go\n").unwrap();
        symlink("ignore-patterns", root.join(".semgrepignore")).unwrap();
        let take = || collect(&root, GlobSet::empty(), &CancellationToken::new());
        let initial = take().expect("linked ignore content is in the scan scope");
        let cached = || Cache {
            key: "k".into(),
            files: initial.clone(),
            findings: Vec::new(),
        };
        fs::write(root.join("ignore-patterns"), "another.go\n").unwrap();
        assert_eq!(
            plan(Some(cached()), take(), "k", EngineKind::Opengrep, &root).mode,
            ScanMode::Full
        );
        fs::remove_file(root.join(".semgrepignore")).unwrap();
        assert_eq!(
            plan(Some(cached()), take(), "k", EngineKind::Opengrep, &root).mode,
            ScanMode::Full
        );

        fs::write(root.join(".semgrepignore"), ":include linked-patterns\n").unwrap();
        symlink("ignore-patterns", root.join("linked-patterns")).unwrap();
        let initial = take().unwrap();
        fs::remove_file(root.join("linked-patterns")).unwrap();
        let cache = Cache {
            key: "k".into(),
            files: initial,
            findings: Vec::new(),
        };
        assert_eq!(
            plan(
                Some(cache),
                take(),
                "k",
                EngineKind::Opengrep,
                Path::new("")
            )
            .mode,
            ScanMode::Full
        );
    }

    #[cfg(unix)]
    #[test]
    fn local_symlinks_cannot_reuse_results_for_unhashed_targets() {
        use std::fs;
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        fs::create_dir(&project).unwrap();
        let root = project.canonicalize().unwrap();
        let target = root.join("excluded.txt");
        fs::write(&target, "excluded").unwrap();
        let settings = ScanSettings {
            excludes: vec!["excluded.txt".into()],
            ..Default::default()
        };
        symlink(&target, root.join("alias")).unwrap();
        let take = || {
            collect(
                &root,
                exclude_globs(&settings).unwrap(),
                &CancellationToken::new(),
            )
        };
        assert!(take().is_none());

        let outside = dir.path().join("outside.txt");
        fs::write(&outside, "outside").unwrap();
        fs::remove_file(root.join("alias")).unwrap();
        symlink(outside, root.join("alias")).unwrap();
        assert!(take().is_none());
    }

    #[test]
    fn changed_or_removed_files_invalidate_only_sast_findings() {
        let before = Snapshot::from([
            ("same.go".into(), "1".into()),
            ("edit.go".into(), "2".into()),
            ("old.go".into(), "3".into()),
        ]);
        let after = Snapshot::from([
            ("same.go".into(), "1".into()),
            ("edit.go".into(), "4".into()),
        ]);
        let create = || Cache {
            key: "k".into(),
            files: before.clone(),
            findings: before
                .keys()
                .map(|path| Finding {
                    fingerprint: path.clone(),
                    engine: "opengrep".into(),
                    check: crate::Check::Sast,
                    severity: crate::Severity::Low,
                    root: "/src".into(),
                    path: path.clone(),
                    line: Some(1),
                    end_line: None,
                    sarif_source: None,
                    rule: "rule".into(),
                    title: String::new(),
                    description: String::new(),
                    fix: String::new(),
                    cve_ids: Vec::new(),
                    cwe_ids: Vec::new(),
                    package_name: None,
                    installed_version: None,
                    fixed_version: None,
                    references: Vec::new(),
                    original_severity: None,
                    relevance: None,
                    mitigation_reason: None,
                    reachability: None,
                    suppressions: Vec::new(),
                })
                .collect(),
        };
        for helper in ["edit.go", "old.go"] {
            let mut traced = create();
            traced
                .findings
                .iter_mut()
                .find(|f| f.path == "same.go")
                .unwrap()
                .reachability = Some(crate::Reachability {
                state: crate::ReachState::FlowReported,
                truncated: false,
                steps: [helper, "same.go"]
                    .map(|p| crate::ReachStep {
                        root_index: None,
                        path: Some(p.into()),
                        line: Some(1),
                        symbol: None,
                    })
                    .to_vec(),
            });
            assert_eq!(
                plan(
                    Some(traced),
                    Some(after.clone()),
                    "k",
                    EngineKind::Opengrep,
                    Path::new("")
                )
                .mode,
                ScanMode::Full
            );
        }
        let selected = plan(
            Some(create()),
            Some(after.clone()),
            "k",
            EngineKind::Opengrep,
            Path::new(""),
        );
        assert!(matches!(selected.selection, Selection::Files(files) if files == ["edit.go"]));
        assert_eq!(selected.previous[0].path, "same.go");
        assert_eq!(selected.previous.len(), 1);
        assert_eq!(
            plan(
                Some(create()),
                Some(after),
                "k",
                EngineKind::Trivy,
                Path::new("")
            )
            .mode,
            ScanMode::Full
        );
        assert_eq!(
            plan(
                Some(create()),
                Some(before.clone()),
                "new DB",
                EngineKind::Trivy,
                Path::new("")
            )
            .mode,
            ScanMode::Full
        );
        assert_eq!(
            plan(
                Some(create()),
                Some(before.clone()),
                "k",
                EngineKind::Trivy,
                Path::new("")
            )
            .mode,
            ScanMode::Cached
        );

        // Editing or removing a `.java`, `.properties`, or `.gitignore` file promotes Opengrep
        // to Full scan so cross-file Java helper/config verification cannot leave stale verdicts.
        let java_before = Snapshot::from([
            ("A.java".into(), "1".into()),
            ("Util.java".into(), "1".into()),
            ("app.properties".into(), "1".into()),
            (".gitignore".into(), "1".into()),
        ]);
        for (label, after) in [
            (
                "edit .java",
                Snapshot::from([
                    ("A.java".into(), "1".into()),
                    ("Util.java".into(), "2".into()),
                    ("app.properties".into(), "1".into()),
                    (".gitignore".into(), "1".into()),
                ]),
            ),
            (
                "remove .java",
                Snapshot::from([
                    ("A.java".into(), "1".into()),
                    ("app.properties".into(), "1".into()),
                    (".gitignore".into(), "1".into()),
                ]),
            ),
            (
                "edit .properties",
                Snapshot::from([
                    ("A.java".into(), "1".into()),
                    ("Util.java".into(), "1".into()),
                    ("app.properties".into(), "2".into()),
                    (".gitignore".into(), "1".into()),
                ]),
            ),
            (
                "edit .gitignore",
                Snapshot::from([
                    ("A.java".into(), "1".into()),
                    ("Util.java".into(), "1".into()),
                    ("app.properties".into(), "1".into()),
                    (".gitignore".into(), "2".into()),
                ]),
            ),
        ] {
            let java_cache = Cache {
                key: "k".into(),
                files: java_before.clone(),
                findings: vec![],
            };
            assert_eq!(
                plan(
                    Some(java_cache),
                    Some(after),
                    "k",
                    EngineKind::Opengrep,
                    Path::new("")
                )
                .mode,
                ScanMode::Full,
                "case `{label}` must promote Opengrep to Full scan"
            );
        }
    }
}
