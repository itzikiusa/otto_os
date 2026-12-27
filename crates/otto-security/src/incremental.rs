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

use crate::engine::{is_base_excluded_dir, read_json, write_json, EngineKind};
use crate::{Finding, ScanMode, ScanSettings};

type Snapshot = BTreeMap<String, String>;
type SnapshotWithStamps = (Snapshot, HashMap<String, (u128, u64)>);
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
    stamps: HashMap<String, (u128, u64)>,
    previous: Vec<Finding>,
    mode: ScanMode,
}

/// Metadata for one regular file discovered during the single per-root workspace walk.
#[derive(Debug, Clone)]
pub(crate) struct IndexedFile {
    pub rel_path: String,
    pub abs_path: PathBuf,
    pub size: u64,
    pub mtime_nanos: Option<u128>,
    pub safe_to_cache: bool,
    pub gitignored: bool,
    pub in_hidden_dir: bool,
    pub in_pruned_build_dir: bool,
}

/// Pre-walked file inventory for one project root, shared across all scan engines
/// (`incremental`, `sast`, `verifier`, `secrets_scanner`, `gha_scanner`, `iac_scanner`,
/// `cve_packages`, `pnpm_dev`, `extra_scanners`, `reachability::polyglot`).
#[derive(Debug, Clone)]
pub(crate) struct RootFileIndex {
    pub root_canon: PathBuf,
    pub files: Vec<IndexedFile>,
    pub rel_paths: Vec<String>,
    pub symlinks: Vec<(String, PathBuf)>,
    pub lockfiles: Vec<(String, crate::sca_graph::LockfileEcosystem)>,
    pub go_module_dirs: Vec<PathBuf>,
    pub has_cargo_lock: bool,
    pub overflowed: bool,
    snapshot: std::sync::Arc<OnceLock<Option<SnapshotWithStamps>>>,
}

impl RootFileIndex {
    /// Lazily computes (once per root per scan) the incremental content hash snapshot
    /// + stat stamps from this pre-walked index without re-walking the filesystem.
    pub(crate) fn snapshot_and_stamps(
        &self,
        cancel: &CancellationToken,
    ) -> Option<SnapshotWithStamps> {
        if cancel.is_cancelled() {
            return None;
        }
        self.snapshot
            .get_or_init(|| snapshot_from_index(self, cancel))
            .clone()
    }
}

/// Shared single-walk inventory across all roots of a scan.
#[derive(Debug, Clone, Default)]
pub(crate) struct WorkspaceFileIndex {
    pub by_root: HashMap<PathBuf, RootFileIndex>,
}

impl WorkspaceFileIndex {
    pub(crate) fn build(
        roots: &[PathBuf],
        settings: &ScanSettings,
        cancel: &CancellationToken,
    ) -> Result<Self> {
        if cancel.is_cancelled() {
            return Err(crate::governor::cancelled());
        }
        let mut by_root = HashMap::with_capacity(roots.len());
        if roots.len() <= 1 {
            for root in roots {
                if let Some(idx) = build_root_index(root, settings, cancel)? {
                    by_root.insert(root.clone(), idx);
                }
            }
        } else {
            let results: Vec<Result<Option<(PathBuf, RootFileIndex)>>> =
                std::thread::scope(|scope| {
                    let handles: Vec<_> = roots
                        .iter()
                        .map(|root| {
                            scope.spawn(move || {
                                build_root_index(root, settings, cancel)
                                    .map(|opt| opt.map(|idx| (root.clone(), idx)))
                            })
                        })
                        .collect();
                    handles
                        .into_iter()
                        .map(|h| {
                            h.join().unwrap_or_else(|_| {
                                Err(Error::Internal("index worker panicked".into()))
                            })
                        })
                        .collect()
                });
            for res in results {
                if let Some((root, idx)) = res? {
                    by_root.insert(root, idx);
                }
            }
        }
        Ok(Self { by_root })
    }

    pub(crate) fn get(&self, root: &Path) -> Option<&RootFileIndex> {
        self.by_root.get(root)
    }

    pub(crate) fn lockfiles_map(
        &self,
    ) -> HashMap<PathBuf, Vec<(String, crate::sca_graph::LockfileEcosystem)>> {
        self.by_root
            .iter()
            .map(|(root, idx)| (root.clone(), idx.lockfiles.clone()))
            .collect()
    }
}

fn build_root_index(
    root: &Path,
    settings: &ScanSettings,
    cancel: &CancellationToken,
) -> Result<Option<RootFileIndex>> {
    if cancel.is_cancelled() {
        return Err(crate::governor::cancelled());
    }
    let Ok(root_canon) = std::fs::canonicalize(root) else {
        return Ok(None);
    };
    if !root_canon.is_dir() {
        return Ok(None);
    }
    let excludes = exclude_globs_for_root(settings, root)?;

    // Load root `.gitignore` + `.git/info/exclude` for fast gitignore tagging in the single walk.
    let mut gi_builder = ignore::gitignore::GitignoreBuilder::new(&root_canon);
    let root_gi = root_canon.join(".gitignore");
    if root_gi.is_file() {
        let _ = gi_builder.add(&root_gi);
    }
    let git_exclude = root_canon.join(".git").join("info").join("exclude");
    if git_exclude.is_file() {
        let _ = gi_builder.add(&git_exclude);
    }
    let gitignore = gi_builder.build().ok();

    let mut walk = ignore::WalkBuilder::new(root);
    walk.standard_filters(false).follow_links(false);
    walk.filter_entry({
        let root = root.to_path_buf();
        let excludes = excludes.clone();
        move |entry| {
            let Ok(path) = entry.path().strip_prefix(&root) else {
                return false;
            };
            if path.as_os_str().is_empty() {
                return true;
            }
            if entry
                .file_name()
                .to_str()
                .is_some_and(|name| is_base_excluded_dir(entry.path(), name))
            {
                return false;
            }
            // Also prune additional generated/cache output directories beyond `BASE_EXCLUDED_DIRS`.
            if entry.file_type().is_some_and(|ft| ft.is_dir())
                && matches!(
                    entry.file_name().to_str(),
                    Some("venv" | ".m2" | "coverage")
                )
            {
                return false;
            }
            !excludes.is_match(path)
        }
    });

    let mut files = Vec::new();
    let mut rel_paths = Vec::new();
    let mut symlinks = Vec::new();
    let mut primary_locks = Vec::new();
    let mut fallback_manifests = Vec::new();
    let mut go_module_dirs = Vec::new();
    let mut go_mod_seen: HashSet<PathBuf> = HashSet::new();
    let mut overflowed = false;

    for entry in walk.build() {
        if cancel.is_cancelled() {
            return Err(crate::governor::cancelled());
        }
        let Ok(entry) = entry else {
            overflowed = true;
            continue;
        };
        let Some(kind) = entry.file_type() else {
            overflowed = true;
            continue;
        };
        if kind.is_dir() {
            continue;
        }
        if files.len() + symlinks.len() >= 100_000 {
            overflowed = true;
            break;
        }
        let Ok(rel_os) = entry.path().strip_prefix(root) else {
            continue;
        };
        let Some(rel_str) = rel_os.to_str() else {
            overflowed = true;
            continue;
        };
        if kind.is_symlink() {
            symlinks.push((rel_str.to_owned(), entry.path().to_path_buf()));
            continue;
        }
        if !kind.is_file() {
            overflowed = true;
            continue;
        }
        let abs = entry.path().to_path_buf();
        let (size, mtime_nanos, safe_to_cache) = match stat_stamp(&abs) {
            Some((mt, len, safe)) => (len, Some(mt), safe),
            None => (0, None, false),
        };

        let mut in_hidden_dir = false;
        let mut in_pruned_build_dir = false;
        let mut depth = 0usize;
        for comp in rel_os.parent().into_iter().flat_map(|p| p.components()) {
            depth += 1;
            if let std::path::Component::Normal(seg) = comp {
                if let Some(s) = seg.to_str() {
                    if s.starts_with('.') {
                        in_hidden_dir = true;
                    }
                    if EXTRA_PRUNED_BUILD_DIRS.contains(&s) {
                        in_pruned_build_dir = true;
                    }
                }
            }
        }
        let gitignored = gitignore.as_ref().is_some_and(|gi| {
            gi.matched_path_or_any_parents(root_canon.join(rel_os), false)
                .is_ignore()
        });

        let norm_rel = crate::consensus::normalize_path(rel_str);
        if depth <= 12 {
            if let Some(fname) = entry.file_name().to_str() {
                if !fname.eq_ignore_ascii_case("go.sum") {
                    if let Some(lock_eco) = crate::sca_graph::lockfile_kind_for_name(fname) {
                        primary_locks.push((norm_rel.clone(), lock_eco));
                    } else if let Some(man_eco) =
                        crate::sca_graph::manifest_fallback_kind_for_name(fname)
                    {
                        fallback_manifests.push((norm_rel.clone(), man_eco));
                    }
                }
                if fname == "go.mod"
                    && depth <= 4
                    && !in_hidden_dir
                    && !gitignored
                    && !rel_os.components().any(|c| {
                        matches!(
                            c,
                            std::path::Component::Normal(s)
                                if s == "vendor" || s == "testdata" || s == "fixtures"
                        )
                    })
                    && go_module_dirs.len() < 32
                {
                    if let Some(mod_dir) = abs.parent() {
                        let md = mod_dir.to_path_buf();
                        if go_mod_seen.insert(md.clone()) {
                            go_module_dirs.push(md);
                        }
                    }
                }
            }
        }

        rel_paths.push(rel_str.to_owned());
        files.push(IndexedFile {
            rel_path: rel_str.to_owned(),
            abs_path: abs,
            size,
            mtime_nanos,
            safe_to_cache,
            gitignored,
            in_hidden_dir,
            in_pruned_build_dir,
        });
    }

    let lockfiles =
        crate::cve_packages::combine_lockfiles_and_fallbacks(primary_locks, fallback_manifests);
    let has_cargo_lock = root.join("Cargo.lock").is_file();

    Ok(Some(RootFileIndex {
        root_canon,
        files,
        rel_paths,
        symlinks,
        lockfiles,
        go_module_dirs,
        has_cargo_lock,
        overflowed,
        snapshot: std::sync::Arc::new(OnceLock::new()),
    }))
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

    pub(crate) async fn plan_with_index(
        &self,
        root: &Path,
        kind: EngineKind,
        index: Option<&RootFileIndex>,
        cancel: &CancellationToken,
    ) -> Result<Plan> {
        let (current, stamps) = if let Some(idx) = index.cloned() {
            let cancel_c = cancel.clone();
            tokio::task::spawn_blocking(move || {
                let res = idx.snapshot_and_stamps(&cancel_c);
                if cancel_c.is_cancelled() {
                    Err(crate::governor::cancelled())
                } else {
                    Ok(match res {
                        Some((s, st)) => (Some(s), st),
                        None => (None, HashMap::new()),
                    })
                }
            })
            .await
            .map_err(|_| Error::Internal("security snapshot worker stopped".into()))??
        } else {
            snapshot_with_stamps(root, self.settings, cancel).await?
        };
        let cached: Option<Cache> = read_json(&self.path(root)).await;
        let mut p = plan(cached, current, self.key, kind, root);
        p.stamps = stamps;
        Ok(p)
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
            // Fast stat-stamp verification avoids re-reading & re-hashing unchanged files.
            if verify_snapshot_unchanged(root, self.settings, &files, &plan.stamps, cancel).await? {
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
                stamps: HashMap::new(),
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
                    stamps: HashMap::new(),
                    previous,
                    mode: ScanMode::Incremental,
                };
            }
        }
    }
    Plan {
        selection: Selection::Full,
        files,
        stamps: HashMap::new(),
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

async fn snapshot_with_stamps(
    root: &Path,
    settings: &ScanSettings,
    cancel: &CancellationToken,
) -> Result<(Option<Snapshot>, HashMap<String, (u128, u64)>)> {
    let root = root.to_path_buf();
    let excludes = exclude_globs_for_root(settings, &root)?;
    let cancel = cancel.clone();
    tokio::task::spawn_blocking(move || {
        let result = collect_with_stamps(&root, excludes, &cancel);
        if cancel.is_cancelled() {
            Err(crate::governor::cancelled())
        } else {
            Ok(match result {
                Some((s, st)) => (Some(s), st),
                None => (None, HashMap::new()),
            })
        }
    })
    .await
    .map_err(|_| Error::Internal("security snapshot worker stopped".into()))?
}

async fn verify_snapshot_unchanged(
    root: &Path,
    settings: &ScanSettings,
    expected: &Snapshot,
    stamps: &HashMap<String, (u128, u64)>,
    cancel: &CancellationToken,
) -> Result<bool> {
    let root = root.to_path_buf();
    let excludes = exclude_globs_for_root(settings, &root)?;
    let expected_len = expected.len();
    let expected_clone = expected.clone();
    let stamps_clone = stamps.clone();
    let cancel = cancel.clone();
    tokio::task::spawn_blocking(move || {
        if cancel.is_cancelled() {
            return Err(crate::governor::cancelled());
        }
        // Fast stat-pass verification: checks file count, symlink targets, and (mtime_nanos, size)
        // for every file; only falls back to full content hashing if a file is on a coarse 1s FS
        // with a recent mtime or if any metadata check is inconclusive.
        let mut walk = ignore::WalkBuilder::new(&root);
        walk.standard_filters(false).follow_links(false);
        walk.filter_entry({
            let root = root.clone();
            let excludes = excludes.clone();
            move |entry| {
                let Ok(path) = entry.path().strip_prefix(&root) else {
                    return false;
                };
                if path.as_os_str().is_empty() {
                    return true;
                }
                if entry
                    .file_name()
                    .to_str()
                    .is_some_and(|name| is_base_excluded_dir(entry.path(), name))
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
        let mut count = 0usize;
        for entry in walk.build() {
            if cancel.is_cancelled() {
                return Err(crate::governor::cancelled());
            }
            let Ok(entry) = entry else {
                return Ok(false);
            };
            let Some(kind) = entry.file_type() else {
                return Ok(false);
            };
            if kind.is_dir() {
                continue;
            }
            let Ok(rel_os) = entry.path().strip_prefix(&root) else {
                return Ok(false);
            };
            let Some(rel) = rel_os.to_str() else {
                return Ok(false);
            };
            if kind.is_symlink() {
                let Ok(target) = entry.path().canonicalize() else {
                    return Ok(false);
                };
                let Some(name) = target.strip_prefix(&root).ok().and_then(|p| p.to_str()) else {
                    return Ok(false);
                };
                if is_unscanned_binary_asset(name) {
                    continue;
                }
                count += 1;
                let Some(prev_hash) = expected_clone.get(rel) else {
                    return Ok(false);
                };
                if !prev_hash.starts_with(LINK_PREFIX) {
                    return Ok(false);
                }
                let Some(target_hash) = expected_clone.get(name) else {
                    return Ok(false);
                };
                if prev_hash != &format!("{LINK_PREFIX}{name}:{target_hash}") {
                    return Ok(false);
                }
                continue;
            }
            if is_unscanned_binary_asset(rel) {
                continue;
            }
            count += 1;
            let Some(prev_hash) = expected_clone.get(rel) else {
                return Ok(false);
            };
            if !kind.is_file() {
                return Ok(false);
            }
            let Some((mtime, len, safe)) = stat_stamp(entry.path()) else {
                return Ok(false);
            };
            if stamps_clone.get(rel) == Some(&(mtime, len)) && safe {
                continue;
            }
            // Fall back to hashing this one file.
            let total = AtomicU64::new(0);
            let mut buf = [0u8; 64 * 1024];
            let Some(digest) =
                hash_single_file(entry.path(), &mut buf, &cancel, &total, 512 * 1024 * 1024)
            else {
                return Ok(false);
            };
            if &digest != prev_hash {
                return Ok(false);
            }
        }
        Ok(count == expected_len)
    })
    .await
    .map_err(|_| Error::Internal("security snapshot verify worker stopped".into()))?
}

const MAX_STAT_HASH_CACHE_ENTRIES: usize = 200_000;
const RACY_CLEAN_MARGIN: Duration = Duration::from_secs(2);
const APFS_SUBSEC_MARGIN: Duration = Duration::from_millis(5);

/// Process-wide stat-first `(mtime_nanos, len) -> sha256` cache so repeated
/// `snapshot()` calls across Trivy + Opengrep (`plan` + `finish`) don't re-read
/// and re-hash unchanged files 4x. Uses nanosecond mtime detection on APFS (5ms margin)
/// and Git's 2s racy-clean rule on coarse 1-second filesystems.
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
    let margin = if mtime_nanos % 1_000_000_000 != 0 {
        APFS_SUBSEC_MARGIN
    } else {
        RACY_CLEAN_MARGIN
    };
    let safe_to_cache = SystemTime::now()
        .checked_sub(margin)
        .is_some_and(|cutoff| modified < cutoff);
    Some((mtime_nanos, meta.len(), safe_to_cache))
}

pub(crate) const EXTRA_PRUNED_BUILD_DIRS: &[&str] = &[
    "vendor",
    "dist",
    "build",
    ".svelte-kit",
    ".next",
    ".nuxt",
    "__pycache__",
    ".pytest_cache",
    ".mypy_cache",
    ".ruff_cache",
    ".tox",
    "venv",
    ".m2",
    "coverage",
    ".turbo",
    ".cache",
    "playwright-report",
    "test-results",
];

#[cfg(test)]
fn collect(root: &Path, excludes: GlobSet, cancel: &CancellationToken) -> Option<Snapshot> {
    collect_with_stamps(root, excludes, cancel).map(|(s, _)| s)
}

/// Pure binary media, font, 3D-asset, archive, and compiled/sourcemap files that neither
/// SAST nor SCA scans. Skipping them in incremental snapshots prevents multi-gigabyte
/// `art/` / `assets/` directories from blowing past `MAX_TOTAL_BYTES` and disabling caching.
fn is_unscanned_binary_asset(rel_path: &str) -> bool {
    let Some((_, ext)) = rel_path.rsplit_once('.') else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png"
            | "jpg"
            | "jpeg"
            | "webp"
            | "gif"
            | "ico"
            | "bmp"
            | "tiff"
            | "tif"
            | "avif"
            | "mp4"
            | "mov"
            | "webm"
            | "mkv"
            | "avi"
            | "wav"
            | "mp3"
            | "ogg"
            | "flac"
            | "m4a"
            | "aac"
            | "ttf"
            | "otf"
            | "woff"
            | "woff2"
            | "eot"
            | "glb"
            | "gltf"
            | "fbx"
            | "obj"
            | "blend"
            | "psd"
            | "ai"
            | "sketch"
            | "fig"
            | "zip"
            | "tar"
            | "gz"
            | "tgz"
            | "bz2"
            | "xz"
            | "7z"
            | "zst"
            | "dmg"
            | "pkg"
            | "pdf"
            | "wasm"
            | "so"
            | "dylib"
            | "dll"
            | "exe"
            | "a"
            | "o"
            | "pdb"
            | "profraw"
            | "rlib"
            | "class"
            | "pyc"
            | "pyo"
            | "map"
            | "npz"
            | "npy"
            | "pt"
            | "pth"
            | "ckpt"
            | "safetensors"
            | "onnx"
            | "bin"
            | "dat"
            | "parquet"
            | "arrow"
            | "h5"
            | "hdf5"
            | "pkl"
            | "joblib"
            | "exr"
            | "hdr"
            | "ktx2"
            | "dds"
            | "tga"
            | "raw"
            | "heic"
            | "heif"
            | "dng"
            | "stl"
            | "usdz"
            | "usd"
            | "dae"
            | "3ds"
            | "sqlite"
            | "sqlite3"
            | "db"
            | "pack"
    )
}

fn snapshot_from_index(
    idx: &RootFileIndex,
    cancel: &CancellationToken,
) -> Option<SnapshotWithStamps> {
    if idx.overflowed {
        return None;
    }
    const MAX_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
    let mut total = 0u64;
    let mut files = BTreeMap::new();
    let mut stamps = HashMap::with_capacity(idx.files.len());
    let mut to_hash: Vec<PendingHashItem> = Vec::new();
    {
        let cache = stat_hash_cache().lock().unwrap_or_else(|e| e.into_inner());
        for f in &idx.files {
            if f.in_pruned_build_dir || is_unscanned_binary_asset(&f.rel_path) {
                continue;
            }
            if let Some(mtime) = f.mtime_nanos {
                stamps.insert(f.rel_path.clone(), (mtime, f.size));
                if f.safe_to_cache {
                    if let Some((c_mtime, c_len, c_hash)) = cache.get(&f.abs_path) {
                        if *c_mtime == mtime && *c_len == f.size {
                            total = total.saturating_add(f.size);
                            if total > MAX_TOTAL_BYTES {
                                return None;
                            }
                            files.insert(f.rel_path.clone(), c_hash.clone());
                            continue;
                        }
                    }
                    to_hash.push((
                        f.rel_path.clone(),
                        f.abs_path.clone(),
                        Some((mtime, f.size)),
                    ));
                    continue;
                }
            }
            to_hash.push((f.rel_path.clone(), f.abs_path.clone(), None));
        }
    }
    hash_pending_items(to_hash, total, MAX_TOTAL_BYTES, cancel, &mut files)?;
    for (relative, link) in &idx.symlinks {
        if cancel.is_cancelled() {
            return None;
        }
        let target = link.canonicalize().ok()?;
        let name = target.strip_prefix(&idx.root_canon).ok()?.to_str()?;
        if is_unscanned_binary_asset(name) {
            continue;
        }
        let hash = files.get(name)?;
        files.insert(relative.clone(), format!("{LINK_PREFIX}{name}:{hash}"));
    }
    Some((files, stamps))
}

fn collect_with_stamps(
    root: &Path,
    excludes: GlobSet,
    cancel: &CancellationToken,
) -> Option<SnapshotWithStamps> {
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
            if entry
                .file_name()
                .to_str()
                .is_some_and(|name| is_base_excluded_dir(entry.path(), name))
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
    let mut stamps = HashMap::new();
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
        if is_unscanned_binary_asset(relative) {
            continue;
        }
        if !kind.is_file() {
            return None;
        }
        let abs = entry.path().to_path_buf();
        let stamp = stat_stamp(&abs);
        if let Some((mtime, len, _)) = stamp {
            stamps.insert(relative.to_owned(), (mtime, len));
        }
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

    hash_pending_items(to_hash, total, MAX_TOTAL_BYTES, cancel, &mut files)?;

    for (relative, link) in links {
        if cancel.is_cancelled() {
            return None;
        }
        // Reuse the digest of the in-scope regular file. Never open an alias as
        // an input or assume that a link to an untracked target captures its bytes.
        let target = link.canonicalize().ok()?;
        let name = target.strip_prefix(root).ok()?.to_str()?;
        if is_unscanned_binary_asset(name) {
            continue;
        }
        let hash = files.get(name)?;
        files.insert(relative, format!("{LINK_PREFIX}{name}:{hash}"));
    }
    Some((files, stamps))
}

fn hash_pending_items(
    to_hash: Vec<PendingHashItem>,
    total: u64,
    max_total: u64,
    cancel: &CancellationToken,
    files: &mut Snapshot,
) -> Option<()> {
    if to_hash.is_empty() {
        return Some(());
    }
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
            let digest = hash_single_file(&abs, &mut buffer, cancel, &total_atomic, max_total)?;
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
                        match hash_single_file(abs, &mut buffer, cancel, total_ref, max_total) {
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
    Some(())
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
