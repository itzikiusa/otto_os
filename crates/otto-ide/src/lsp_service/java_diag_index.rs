//! Cached Java workspace & external-JAR symbol indexing for `java_diag`.
//!
//! Avoids re-walking Maven/Gradle build manifests, `.m2` JAR central directories,
//! and source trees on every 250ms editor debounce or `code_actions` pass while
//! invalidating immediately when build manifests or source/class directories change.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

use crate::java_workspace::{
    read_jar_classes_and_packages, resolve_external_dep_jar, resolve_m2_repo, scan_java_workspace,
    JavaWorkspaceGraph,
};

use super::java_diag::KNOWN_LOMBOK_CLASSES;

const MAX_JAR_CACHE_ENTRIES: usize = 512;
const MAX_WORKSPACE_INDEX_ENTRIES: usize = 16;
const MAX_TRACKED_DIRS: usize = 512;
const LARGE_TREE_DIR_TTL: Duration = Duration::from_secs(30);

const MANIFEST_NAMES: &[&str] = &[
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "settings.gradle",
    "settings.gradle.kts",
];

#[derive(Clone)]
struct CachedJarSymbols {
    fingerprint: (u128, u64),
    classes: Arc<Vec<String>>,
    packages: Arc<Vec<String>>,
}

pub(super) struct CachedJavaProjectIndex {
    pub(super) ws: JavaWorkspaceGraph,
    pub(super) ext_classes: HashSet<String>,
    pub(super) ext_packages: HashSet<String>,
    pub(super) ext_by_simple: HashMap<String, Vec<String>>,
    pub(super) ws_by_simple: HashMap<String, Vec<String>>,
    manifest_fingerprints: Vec<(PathBuf, Option<(u128, u64)>)>,
    dir_fingerprints: Vec<(PathBuf, Option<u128>)>,
    norm_roots: Vec<PathBuf>,
    watch_generation: Option<u64>,
    dirs_complete: bool,
    built_at: Instant,
}

type JarCacheKey = PathBuf;
type JarCacheMap = HashMap<JarCacheKey, (u64, CachedJarSymbols)>;
type WorkspaceCacheKey = (Vec<PathBuf>, Option<PathBuf>);
type WorkspaceCacheEntry = (u64, Arc<CachedJavaProjectIndex>);
type WorkspaceCacheMap = HashMap<WorkspaceCacheKey, WorkspaceCacheEntry>;

enum InflightState {
    Pending,
    Done(Arc<CachedJavaProjectIndex>),
    Aborted,
}

struct InflightWorkspaceBuild {
    state: Mutex<InflightState>,
    cvar: Condvar,
}

type InflightBuildMap = HashMap<WorkspaceCacheKey, Arc<InflightWorkspaceBuild>>;

static JAR_SYMBOL_CACHE: OnceLock<RwLock<JarCacheMap>> = OnceLock::new();
static WORKSPACE_INDEX_CACHE: OnceLock<RwLock<WorkspaceCacheMap>> = OnceLock::new();
static INFLIGHT_WORKSPACE_BUILDS: OnceLock<Mutex<InflightBuildMap>> = OnceLock::new();
static CACHE_TICK: AtomicU64 = AtomicU64::new(1);
#[cfg(test)]
static WORKSPACE_CACHE_HITS: AtomicU64 = AtomicU64::new(0);
#[cfg(test)]
static WORKSPACE_CACHE_MISSES: AtomicU64 = AtomicU64::new(0);

#[cfg(test)]
pub(super) fn workspace_cache_stats() -> (u64, u64) {
    (
        WORKSPACE_CACHE_HITS.load(Ordering::Relaxed),
        WORKSPACE_CACHE_MISSES.load(Ordering::Relaxed),
    )
}

#[allow(clippy::disallowed_methods)]
fn file_fingerprint(path: &Path) -> Option<(u128, u64)> {
    let meta = std::fs::metadata(path).ok()?;
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_nanos());
    Some((mtime, meta.len()))
}

#[allow(clippy::disallowed_methods)]
fn dir_mtime_ns(path: &Path) -> Option<u128> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_dir() {
        return None;
    }
    Some(
        meta.modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_nanos()),
    )
}

impl CachedJavaProjectIndex {
    fn is_fresh(&self) -> bool {
        if let Some(cached_gen) = self.watch_generation {
            if self.built_at.elapsed() < LARGE_TREE_DIR_TTL
                && crate::fs_watch::watched_roots_generation(&self.norm_roots) == Some(cached_gen)
            {
                return true;
            }
        }
        for (path, expected) in &self.manifest_fingerprints {
            if file_fingerprint(path) != *expected {
                return false;
            }
        }
        if !self.dirs_complete && self.built_at.elapsed() >= LARGE_TREE_DIR_TTL {
            return false;
        }
        for (dir, expected) in &self.dir_fingerprints {
            if dir_mtime_ns(dir) != *expected {
                return false;
            }
        }
        true
    }
}

struct InflightBuildGuard {
    key: WorkspaceCacheKey,
    inflight: Arc<InflightWorkspaceBuild>,
    completed: bool,
}

impl Drop for InflightBuildGuard {
    fn drop(&mut self) {
        if self.completed {
            return;
        }
        let inflight_map = INFLIGHT_WORKSPACE_BUILDS.get_or_init(|| Mutex::new(HashMap::new()));
        {
            let mut map = inflight_map.lock().unwrap_or_else(|e| e.into_inner());
            if map
                .get(&self.key)
                .is_some_and(|e| Arc::ptr_eq(e, &self.inflight))
            {
                map.remove(&self.key);
            }
        }
        let mut state = self
            .inflight
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if matches!(*state, InflightState::Pending) {
            *state = InflightState::Aborted;
            self.inflight.cvar.notify_all();
        }
    }
}

enum RefreshClaim {
    Hit(Arc<CachedJavaProjectIndex>),
    Wait(Arc<InflightWorkspaceBuild>),
    Lead(Arc<InflightWorkspaceBuild>),
}

#[allow(clippy::disallowed_methods)]
pub(super) fn load_or_build_java_project_index(
    project_roots: &[PathBuf],
    env_map: &BTreeMap<String, String>,
) -> Arc<CachedJavaProjectIndex> {
    if project_roots.is_empty() {
        return Arc::new(CachedJavaProjectIndex {
            ws: JavaWorkspaceGraph::default(),
            ext_classes: HashSet::new(),
            ext_packages: HashSet::new(),
            ext_by_simple: HashMap::new(),
            ws_by_simple: HashMap::new(),
            manifest_fingerprints: Vec::new(),
            dir_fingerprints: Vec::new(),
            norm_roots: Vec::new(),
            watch_generation: None,
            dirs_complete: true,
            built_at: Instant::now(),
        });
    }

    let norm_roots: Vec<PathBuf> = project_roots
        .iter()
        .map(|p| std::fs::canonicalize(p).unwrap_or_else(|_| p.clone()))
        .collect();
    let m2_repo = resolve_m2_repo(env_map);
    let key = (norm_roots.clone(), m2_repo.clone());
    let cache = WORKSPACE_INDEX_CACHE.get_or_init(|| RwLock::new(HashMap::new()));
    let inflight_registry = INFLIGHT_WORKSPACE_BUILDS.get_or_init(|| Mutex::new(HashMap::new()));

    loop {
        if let Some(existing) = cache
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(&key)
            .map(|(_, entry)| Arc::clone(entry))
            .filter(|entry| entry.is_fresh())
        {
            #[cfg(test)]
            WORKSPACE_CACHE_HITS.fetch_add(1, Ordering::Relaxed);
            return existing;
        }

        let claim = {
            let mut inflight_map = inflight_registry.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(existing_build) = inflight_map.get(&key) {
                RefreshClaim::Wait(Arc::clone(existing_build))
            } else if let Some(existing) = cache
                .read()
                .unwrap_or_else(|e| e.into_inner())
                .get(&key)
                .map(|(_, entry)| Arc::clone(entry))
                .filter(|entry| entry.is_fresh())
            {
                RefreshClaim::Hit(existing)
            } else {
                let created = Arc::new(InflightWorkspaceBuild {
                    state: Mutex::new(InflightState::Pending),
                    cvar: Condvar::new(),
                });
                inflight_map.insert(key.clone(), Arc::clone(&created));
                RefreshClaim::Lead(created)
            }
        };

        match claim {
            RefreshClaim::Hit(existing) => {
                #[cfg(test)]
                WORKSPACE_CACHE_HITS.fetch_add(1, Ordering::Relaxed);
                return existing;
            }
            RefreshClaim::Wait(inflight) => {
                let mut guard = inflight.state.lock().unwrap_or_else(|e| e.into_inner());
                while matches!(*guard, InflightState::Pending) {
                    guard = inflight.cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
                }
                match &*guard {
                    InflightState::Done(built) => {
                        #[cfg(test)]
                        WORKSPACE_CACHE_HITS.fetch_add(1, Ordering::Relaxed);
                        return Arc::clone(built);
                    }
                    InflightState::Aborted | InflightState::Pending => continue,
                }
            }
            RefreshClaim::Lead(inflight) => {
                let mut guard = InflightBuildGuard {
                    key: key.clone(),
                    inflight: Arc::clone(&inflight),
                    completed: false,
                };
                #[cfg(test)]
                WORKSPACE_CACHE_MISSES.fetch_add(1, Ordering::Relaxed);

                let built = build_java_project_index(&norm_roots, m2_repo.as_deref());

                let tick = CACHE_TICK.fetch_add(1, Ordering::Relaxed);
                {
                    let mut map = cache.write().unwrap_or_else(|e| e.into_inner());
                    if !map.contains_key(&key) && map.len() >= MAX_WORKSPACE_INDEX_ENTRIES {
                        if let Some(oldest) = map
                            .iter()
                            .min_by_key(|(_, (t, _))| *t)
                            .map(|(k, _)| k.clone())
                        {
                            map.remove(&oldest);
                        }
                    }
                    map.insert(key.clone(), (tick, Arc::clone(&built)));
                }
                {
                    let mut inflight_map =
                        inflight_registry.lock().unwrap_or_else(|e| e.into_inner());
                    if inflight_map
                        .get(&key)
                        .is_some_and(|e| Arc::ptr_eq(e, &inflight))
                    {
                        inflight_map.remove(&key);
                    }
                }
                {
                    let mut state = inflight.state.lock().unwrap_or_else(|e| e.into_inner());
                    *state = InflightState::Done(Arc::clone(&built));
                    inflight.cvar.notify_all();
                }
                guard.completed = true;
                return built;
            }
        }
    }
}

#[allow(clippy::disallowed_methods)]
fn build_java_project_index(
    norm_roots: &[PathBuf],
    m2_repo: Option<&Path>,
) -> Arc<CachedJavaProjectIndex> {
    let start_watch_gen = crate::fs_watch::watched_roots_generation(norm_roots);
    let ws = scan_java_workspace(norm_roots);
    let mut tracked_dirs: Vec<PathBuf> = Vec::new();
    let mut tracked_dir_set: HashSet<PathBuf> = HashSet::new();
    let mut dirs_complete = true;
    let mut push_dir = |d: PathBuf| {
        if tracked_dirs.len() < MAX_TRACKED_DIRS {
            if tracked_dir_set.insert(d.clone()) {
                tracked_dirs.push(d);
            }
        } else {
            dirs_complete = false;
        }
    };

    for root in norm_roots {
        push_dir(root.clone());
    }
    for module in &ws.modules {
        push_dir(module.dir.clone());
        for rel in [
            "src",
            "src/main",
            "src/main/java",
            "src/test",
            "src/test/java",
            "target",
            "target/classes",
            "target/test-classes",
            "build/classes/java/main",
        ] {
            push_dir(module.dir.join(rel));
        }
    }

    let (ext_classes, ext_packages, ext_by_simple) =
        collect_external_jar_symbols(&ws, m2_repo, &mut push_dir);
    let ws_by_simple = index_workspace_simple_classes(&ws, &mut push_dir);

    let mut manifest_paths: Vec<PathBuf> = Vec::new();
    let mut manifest_set: HashSet<PathBuf> = HashSet::new();
    for root in norm_roots {
        for name in MANIFEST_NAMES {
            let p = root.join(name);
            if manifest_set.insert(p.clone()) {
                manifest_paths.push(p);
            }
        }
    }
    for module in &ws.modules {
        for name in MANIFEST_NAMES {
            let p = module.dir.join(name);
            if manifest_set.insert(p.clone()) {
                manifest_paths.push(p);
            }
        }
    }
    let manifest_fingerprints = manifest_paths
        .into_iter()
        .map(|p| {
            let fp = file_fingerprint(&p);
            (p, fp)
        })
        .collect();
    let dir_fingerprints = tracked_dirs
        .into_iter()
        .map(|d| {
            let mt = dir_mtime_ns(&d);
            (d, mt)
        })
        .collect();
    let end_watch_gen = crate::fs_watch::watched_roots_generation(norm_roots);
    let watch_generation = start_watch_gen.filter(|g| end_watch_gen == Some(*g));

    Arc::new(CachedJavaProjectIndex {
        ws,
        ext_classes,
        ext_packages,
        ext_by_simple,
        ws_by_simple,
        manifest_fingerprints,
        dir_fingerprints,
        norm_roots: norm_roots.to_vec(),
        watch_generation,
        dirs_complete,
        built_at: Instant::now(),
    })
}

fn read_cached_jar_symbols(jar: &Path) -> (Arc<Vec<String>>, Arc<Vec<String>>) {
    let Some(fp) = file_fingerprint(jar) else {
        return (Arc::new(Vec::new()), Arc::new(Vec::new()));
    };
    let cache = JAR_SYMBOL_CACHE.get_or_init(|| RwLock::new(HashMap::new()));
    if let Some(hit) = cache
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(jar)
        .filter(|(_, entry)| entry.fingerprint == fp)
        .map(|(_, entry)| entry.clone())
    {
        return (hit.classes, hit.packages);
    }

    let (jc, jp) = read_jar_classes_and_packages(jar);
    let classes = Arc::new(jc.into_iter().collect::<Vec<_>>());
    let packages = Arc::new(jp.into_iter().collect::<Vec<_>>());
    let entry = CachedJarSymbols {
        fingerprint: fp,
        classes: Arc::clone(&classes),
        packages: Arc::clone(&packages),
    };
    let tick = CACHE_TICK.fetch_add(1, Ordering::Relaxed);
    let mut map = cache.write().unwrap_or_else(|e| e.into_inner());
    if !map.contains_key(jar) && map.len() >= MAX_JAR_CACHE_ENTRIES {
        if let Some(oldest) = map
            .iter()
            .min_by_key(|(_, (t, _))| *t)
            .map(|(k, _)| k.clone())
        {
            map.remove(&oldest);
        }
    }
    map.insert(jar.to_path_buf(), (tick, entry));
    (classes, packages)
}

#[allow(clippy::disallowed_methods)]
pub(super) fn collect_same_package_types(
    file_path: &str,
    current_pkg: &str,
    ws: &JavaWorkspaceGraph,
) -> HashSet<String> {
    let mut out = HashSet::new();
    if let Some(parent) = Path::new(file_path).parent() {
        if let Ok(rd) = std::fs::read_dir(parent) {
            for e in rd.flatten() {
                if let Some(stem) = e.path().file_stem().and_then(|s| s.to_str()).filter(|_| {
                    matches!(
                        e.path().extension().and_then(|x| x.to_str()),
                        Some("java" | "kt")
                    )
                }) {
                    out.insert(stem.to_string());
                }
            }
        }
    }
    if !current_pkg.is_empty() {
        let rel = current_pkg.replace('.', "/");
        for sr in ws.all_source_roots(true) {
            if let Ok(rd) = std::fs::read_dir(sr.join(&rel)) {
                for e in rd.flatten() {
                    if let Some(stem) = e.path().file_stem().and_then(|s| s.to_str()) {
                        out.insert(stem.to_string());
                    }
                }
            }
        }
    }
    out
}

#[allow(clippy::disallowed_methods)]
fn collect_external_jar_symbols(
    ws: &JavaWorkspaceGraph,
    m2_repo: Option<&Path>,
    mut on_dir: impl FnMut(PathBuf),
) -> (
    HashSet<String>,
    HashSet<String>,
    HashMap<String, Vec<String>>,
) {
    let mut classes = HashSet::new();
    let mut packages = HashSet::new();
    let mut by_simple: HashMap<String, Vec<String>> = HashMap::new();
    let mut seen_jars = HashSet::new();

    let mut jar_paths: Vec<PathBuf> = Vec::new();
    for module in &ws.modules {
        for rel in [
            "target/classes",
            "target/test-classes",
            "build/classes/java/main",
        ] {
            let cdir = module.dir.join(rel);
            if cdir.is_dir() {
                collect_compiled_dir_classes(
                    &cdir,
                    &cdir,
                    &mut classes,
                    &mut packages,
                    &mut on_dir,
                );
            }
        }
        for dep in &module.dependencies {
            if ws.find_dep(&dep.group_id, &dep.artifact_id).is_some() {
                continue;
            }
            if let Some(jar) = resolve_external_dep_jar(dep, m2_repo, false) {
                if seen_jars.insert(jar.clone()) {
                    jar_paths.push(jar);
                }
            }
        }
    }

    // Read & index distinct external JAR central directories in parallel across CPU cores.
    type JarSymbols = (Arc<Vec<String>>, Arc<Vec<String>>);
    let jar_results: Vec<JarSymbols> = if jar_paths.len() <= 2 {
        jar_paths
            .iter()
            .map(|jar| read_cached_jar_symbols(jar))
            .collect()
    } else {
        use std::sync::atomic::AtomicUsize;
        use std::sync::Mutex;

        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4)
            .clamp(2, 8)
            .min(jar_paths.len());
        let next = AtomicUsize::new(0);
        let slots: Vec<Mutex<Option<JarSymbols>>> =
            (0..jar_paths.len()).map(|_| Mutex::new(None)).collect();
        let jar_ref = &jar_paths;
        let next_ref = &next;
        let slots_ref = &slots;
        std::thread::scope(|scope| {
            for _ in 0..workers {
                scope.spawn(|| loop {
                    let idx = next_ref.fetch_add(1, Ordering::Relaxed);
                    if idx >= jar_ref.len() {
                        break;
                    }
                    let res = read_cached_jar_symbols(&jar_ref[idx]);
                    *slots_ref[idx].lock().unwrap_or_else(|e| e.into_inner()) = Some(res);
                });
            }
        });
        slots
            .into_iter()
            .filter_map(|m| m.into_inner().unwrap_or_else(|e| e.into_inner()))
            .collect()
    };

    let total_classes: usize = jar_results.iter().map(|(jc, _)| jc.len()).sum();
    let total_packages: usize = jar_results.iter().map(|(_, jp)| jp.len()).sum();
    classes.reserve(total_classes);
    packages.reserve(total_packages);
    by_simple.reserve(total_classes / 2);

    for (jc, jp) in jar_results {
        for fqn in jc.iter() {
            if let Some(simple) = fqn.rsplit('.').next() {
                by_simple
                    .entry(simple.to_string())
                    .or_default()
                    .push(fqn.clone());
            }
            classes.insert(fqn.clone());
        }
        packages.extend(jp.iter().cloned());
    }
    (classes, packages, by_simple)
}

#[allow(clippy::disallowed_methods)]
fn collect_compiled_dir_classes(
    base: &Path,
    cur: &Path,
    classes: &mut HashSet<String>,
    packages: &mut HashSet<String>,
    on_dir: &mut impl FnMut(PathBuf),
) {
    on_dir(cur.to_path_buf());
    let Ok(rd) = std::fs::read_dir(cur) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            collect_compiled_dir_classes(base, &p, classes, packages, on_dir);
        } else if p.extension().and_then(|x| x.to_str()) == Some("class") {
            if let Ok(rel) = p.strip_prefix(base) {
                let s = rel.to_string_lossy().replace('\\', "/");
                if let Some(no_ext) = s.strip_suffix(".class") {
                    if let Some((pkg, _)) = no_ext.rsplit_once('/') {
                        packages.insert(pkg.replace('/', "."));
                    }
                    classes.insert(no_ext.replace(['/', '$'], "."));
                }
            }
        }
    }
}

#[allow(clippy::disallowed_methods)]
fn index_workspace_simple_classes(
    ws: &JavaWorkspaceGraph,
    mut on_dir: impl FnMut(PathBuf),
) -> HashMap<String, Vec<String>> {
    let mut map: HashMap<String, Vec<String>> = HashMap::new();
    for sr in ws.all_source_roots(true) {
        on_dir(sr.clone());
        let walker = ignore::WalkBuilder::new(&sr).max_depth(Some(10)).build();
        for entry in walker.flatten() {
            let p = entry.path();
            if p.is_dir() {
                on_dir(p.to_path_buf());
                continue;
            }
            if !p.is_file() {
                continue;
            }
            if !matches!(p.extension().and_then(|e| e.to_str()), Some("java" | "kt")) {
                continue;
            }
            let Ok(rel) = p.strip_prefix(&sr) else {
                continue;
            };
            let rel_no_ext = rel.with_extension("");
            let fqn = rel_no_ext.to_string_lossy().replace(['/', '\\'], ".");
            if let Some(simple) = p.file_stem().and_then(|s| s.to_str()) {
                let vec = map.entry(simple.to_string()).or_default();
                if !vec.contains(&fqn) {
                    vec.push(fqn);
                }
            }
        }
    }
    map
}

pub(crate) fn find_import_candidates_by_simple(
    simple: &str,
    ws_by_simple: &HashMap<String, Vec<String>>,
    ext_by_simple: &HashMap<String, Vec<String>>,
    jdk: &crate::java_workspace::JdkClassIndex,
) -> Vec<String> {
    let mut out = Vec::with_capacity(5);
    if let Some(ws_list) = ws_by_simple.get(simple) {
        for fqn in ws_list {
            if out.len() >= 5 {
                return out;
            }
            if !out.contains(fqn) {
                out.push(fqn.clone());
            }
        }
    }
    for &lombok_fqn in KNOWN_LOMBOK_CLASSES {
        if out.len() >= 5 {
            return out;
        }
        if lombok_fqn.rsplit('.').next() == Some(simple) && !out.iter().any(|s| s == lombok_fqn) {
            out.push(lombok_fqn.to_string());
        }
    }
    if let Some(jdk_list) = jdk.by_simple.get(simple) {
        for fqn in jdk_list {
            if out.len() >= 5 {
                return out;
            }
            if !fqn.starts_with("java.lang.") && !out.contains(fqn) {
                out.push(fqn.clone());
            }
        }
    }
    if let Some(ext_list) = ext_by_simple.get(simple) {
        for fqn in ext_list {
            if out.len() >= 5 {
                return out;
            }
            if !out.contains(fqn) {
                out.push(fqn.clone());
            }
        }
    }
    out
}

pub(crate) fn expected_package_from_path(path: &str) -> Option<String> {
    let norm = path.replace('\\', "/");
    for marker in [
        "/src/main/java/",
        "/src/test/java/",
        "/src/main/kotlin/",
        "/src/test/kotlin/",
        "src/main/java/",
        "src/test/java/",
    ] {
        if let Some((_, tail)) = norm.rsplit_once(marker) {
            let (pkg_dir, _) = tail.rsplit_once('/')?;
            if !pkg_dir.is_empty() {
                return Some(pkg_dir.replace('/', "."));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn concurrent_cold_loads_coalesce_into_one_workspace_index_build() {
        let tmp = tempfile::tempdir().unwrap();
        let ws = tmp.path().join("coalesce-app");
        let pkg = ws.join("src/main/java/com/acme");
        std::fs::create_dir_all(&pkg).unwrap();
        std::fs::write(
            ws.join("pom.xml"),
            "<project><modelVersion>4.0.0</modelVersion><groupId>com.acme</groupId><artifactId>coalesce</artifactId><version>1.0.0</version></project>\n",
        )
        .unwrap();
        std::fs::write(pkg.join("App.java"), "package com.acme; class App {}\n").unwrap();

        let roots = vec![ws.canonicalize().unwrap()];
        let env = BTreeMap::new();
        let (_, misses_before) = workspace_cache_stats();
        let barrier = Arc::new(std::sync::Barrier::new(4));

        let built: Vec<Arc<CachedJavaProjectIndex>> = std::thread::scope(|scope| {
            (0..4)
                .map(|_| {
                    let roots_ref = &roots;
                    let env_ref = &env;
                    let b = Arc::clone(&barrier);
                    scope.spawn(move || {
                        b.wait();
                        load_or_build_java_project_index(roots_ref, env_ref)
                    })
                })
                .collect::<Vec<_>>()
                .into_iter()
                .map(|h| h.join().unwrap())
                .collect()
        });

        for other in &built[1..] {
            assert!(
                Arc::ptr_eq(&built[0], other),
                "concurrent loads for same workspace must share one built index"
            );
        }
        let (_, misses_after) = workspace_cache_stats();
        assert_eq!(
            misses_after - misses_before,
            1,
            "4 concurrent cold loads must trigger only 1 build"
        );
    }
}
