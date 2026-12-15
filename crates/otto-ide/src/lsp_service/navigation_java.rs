//! External Java Maven/Gradle JAR & JDK `src.zip` definition lookup helpers
//! for [`super::navigation_ext`].

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock, Weak};

use crate::java_workspace::{resolve_external_dep_jar, resolve_m2_repo};
use crate::target::sdk_archives::{cached_zip_index, CachedZipIndex};
use crate::types::IdeReferenceLocation;

use super::java_diag_index::{load_or_build_java_project_index, CachedJavaProjectIndex};
use super::navigation::{find_definitions_in_content, is_confined_nav_path};

#[cfg(test)]
static UNZIP_SPAWN_COUNT: AtomicU64 = AtomicU64::new(0);

const MAX_EXTERNAL_NAV_INDEX_ENTRIES: usize = 16;

/// Pre-indexed, deduplicated external JAR & JDK `src.zip` lookup map tied to a
/// specific `CachedJavaProjectIndex` instance via `Weak::ptr_eq` (zero ABA
/// hazard; automatically rebuilt whenever `pom.xml`/`build.gradle` refreshes
/// `CachedJavaProjectIndex`).
struct ExternalJavaNavIndex {
    proj: Weak<CachedJavaProjectIndex>,
    /// `"com/foo/Bar.java"` -> canonical `*-sources.jar` path.
    src_entry_to_jar: HashMap<String, PathBuf>,
    /// `"com.foo.Bar"` -> canonical binary `.jar` path.
    bin_class_to_jar: HashMap<String, PathBuf>,
    /// Fallback source JARs whose ZIP central directory was incomplete (e.g. ZIP64 >4 GiB).
    incomplete_src_jars: Vec<PathBuf>,
    /// Canonicalized & indexed JDK `src.zip` archives.
    jdk_src_zips: Vec<(PathBuf, Arc<CachedZipIndex>)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ExternalNavCacheKey {
    project_roots: Vec<PathBuf>,
    readonly_roots: Vec<PathBuf>,
    m2_repo: Option<PathBuf>,
    java_home: Option<String>,
    is_root_user: bool,
}

type ExternalNavCacheMap = HashMap<ExternalNavCacheKey, (u64, Arc<ExternalJavaNavIndex>)>;

static EXTERNAL_NAV_INDEX_CACHE: OnceLock<RwLock<ExternalNavCacheMap>> = OnceLock::new();
static EXTERNAL_NAV_CACHE_TICK: AtomicU64 = AtomicU64::new(1);

#[allow(clippy::disallowed_methods)]
fn load_or_build_external_nav_index(
    proj_index: &Arc<CachedJavaProjectIndex>,
    project_roots: &[PathBuf],
    readonly_roots: &[PathBuf],
    env_map: &BTreeMap<String, String>,
    is_root_user: bool,
) -> Arc<ExternalJavaNavIndex> {
    let m2_repo = resolve_m2_repo(env_map);
    let java_home = env_map.get("JAVA_HOME").filter(|s| !s.is_empty()).cloned();
    let key = ExternalNavCacheKey {
        project_roots: project_roots.to_vec(),
        readonly_roots: readonly_roots.to_vec(),
        m2_repo: m2_repo.clone(),
        java_home: java_home.clone(),
        is_root_user,
    };
    let cache = EXTERNAL_NAV_INDEX_CACHE.get_or_init(|| RwLock::new(HashMap::new()));
    if let Some(hit) = cache
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .filter(|(_, idx)| {
            idx.proj
                .upgrade()
                .is_some_and(|live| Arc::ptr_eq(&live, proj_index))
        })
        .map(|(_, idx)| Arc::clone(idx))
    {
        return hit;
    }

    let ws = &proj_index.ws;
    let mut allowed_ro = readonly_roots.to_vec();
    if let Some(ref m2) = m2_repo {
        if let Ok(canon_m2) = m2.canonicalize() {
            if is_root_user || crate::target::enforce_non_root_path(&canon_m2).is_ok() {
                allowed_ro.push(canon_m2);
            }
        }
    }

    let mut seen_coords: HashSet<(&str, &str, Option<&str>)> = HashSet::new();
    let mut seen_src_jars: HashSet<PathBuf> = HashSet::new();
    let mut seen_bin_jars: HashSet<PathBuf> = HashSet::new();
    let mut src_entry_to_jar: HashMap<String, PathBuf> = HashMap::new();
    let mut bin_class_to_jar: HashMap<String, PathBuf> = HashMap::new();
    let mut incomplete_src_jars: Vec<PathBuf> = Vec::new();

    for module in &ws.modules {
        for dep in &module.dependencies {
            if ws.find_dep(&dep.group_id, &dep.artifact_id).is_some() {
                continue;
            }
            if !seen_coords.insert((
                dep.group_id.as_str(),
                dep.artifact_id.as_str(),
                dep.version.as_deref(),
            )) {
                continue;
            }
            if let Some(src_jar) = resolve_external_dep_jar(dep, m2_repo.as_deref(), true) {
                if let Ok(canon_jar) = src_jar.canonicalize() {
                    if seen_src_jars.insert(canon_jar.clone())
                        && is_confined_nav_path(
                            &canon_jar,
                            project_roots,
                            &allowed_ro,
                            is_root_user,
                        )
                    {
                        if let Some(zip_idx) = cached_zip_index(&canon_jar) {
                            if zip_idx.entries.is_empty() && zip_idx.contains_entry("") {
                                incomplete_src_jars.push(canon_jar);
                            } else {
                                for entry in &zip_idx.entries {
                                    if entry.ends_with(".java") {
                                        src_entry_to_jar
                                            .entry(entry.clone())
                                            .or_insert_with(|| canon_jar.clone());
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if let Some(bin_jar) = resolve_external_dep_jar(dep, m2_repo.as_deref(), false) {
                if let Ok(canon_jar) = bin_jar.canonicalize() {
                    if seen_bin_jars.insert(canon_jar.clone())
                        && is_confined_nav_path(
                            &canon_jar,
                            project_roots,
                            &allowed_ro,
                            is_root_user,
                        )
                    {
                        if let Some(zip_idx) = cached_zip_index(&canon_jar) {
                            for fqn in &zip_idx.classes {
                                bin_class_to_jar
                                    .entry(fqn.clone())
                                    .or_insert_with(|| canon_jar.clone());
                            }
                        }
                    }
                }
            }
        }
    }

    let mut src_zips = Vec::new();
    if let Some(ref jh) = java_home {
        let p = PathBuf::from(jh);
        for rel in ["lib/src.zip", "src.zip", "Contents/Home/lib/src.zip"] {
            if p.join(rel).is_file() {
                src_zips.push(p.join(rel));
            }
        }
    }
    for z in crate::target::sdk_paths::discover_jdk_src_zips(readonly_roots) {
        if !src_zips.contains(&z) {
            src_zips.push(z);
        }
    }
    let mut jdk_src_zips = Vec::new();
    let mut seen_src_zips = HashSet::new();
    for zip in &src_zips {
        let Ok(canon_zip) = zip.canonicalize() else {
            continue;
        };
        if !seen_src_zips.insert(canon_zip.clone()) {
            continue;
        }
        if !is_confined_nav_path(&canon_zip, project_roots, &allowed_ro, is_root_user) {
            continue;
        }
        if let Some(zip_idx) = cached_zip_index(&canon_zip) {
            jdk_src_zips.push((canon_zip, zip_idx));
        }
    }

    let built = Arc::new(ExternalJavaNavIndex {
        proj: Arc::downgrade(proj_index),
        src_entry_to_jar,
        bin_class_to_jar,
        incomplete_src_jars,
        jdk_src_zips,
    });
    let tick = EXTERNAL_NAV_CACHE_TICK.fetch_add(1, Ordering::Relaxed);
    let mut map = cache.write().unwrap_or_else(|e| e.into_inner());
    map.retain(|_, (_, idx)| idx.proj.strong_count() > 0);
    if !map.contains_key(&key) && map.len() >= MAX_EXTERNAL_NAV_INDEX_ENTRIES {
        if let Some(oldest) = map
            .iter()
            .min_by_key(|(_, (t, _))| *t)
            .map(|(k, _)| k.clone())
        {
            map.remove(&oldest);
        }
    }
    map.insert(key, (tick, Arc::clone(&built)));
    built
}

/// Extract candidate Java FQNs (`com.foo.Bar`) for `target_class` from `package` + `import` lines.
pub(super) fn candidate_java_fqns_in_file(content: &str, target_class: &str) -> Vec<String> {
    let mut fqns = Vec::new();
    let mut pkg_name = None;
    for raw in content.lines() {
        let t = raw.split("//").next().unwrap_or("").trim();
        if let Some(p) = t.strip_prefix("package ").and_then(|s| s.strip_suffix(';')) {
            pkg_name = Some(p.trim().to_string());
        } else if let Some(imp) = t.strip_prefix("import ").and_then(|s| s.strip_suffix(';')) {
            let imp = imp.trim().trim_start_matches("static ").trim();
            if imp.ends_with(&format!(".{target_class}")) {
                fqns.push(imp.to_string());
            } else if let Some(pkg) = imp.strip_suffix(".*") {
                fqns.push(format!("{pkg}.{target_class}"));
            }
        }
    }
    if let Some(p) = pkg_name.filter(|p| !p.is_empty()) {
        let same_pkg = format!("{p}.{target_class}");
        if !fqns.contains(&same_pkg) {
            fqns.push(same_pkg);
        }
    }
    if target_class
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_uppercase())
    {
        let jl = format!("java.lang.{target_class}");
        if !fqns.contains(&jl) {
            fqns.push(jl);
        }
    }
    fqns
}

/// Resolve external Java Maven/Gradle `*-sources.jar`/`.jar` or JDK `src.zip` class/method
/// definition, returning a virtual `jar:file:///...!/...` path readable via `TargetManager::read_file`.
pub(super) fn resolve_external_java_definition(
    content: &str,
    symbol: &str,
    qualifier: Option<&str>,
    project_roots: &[PathBuf],
    readonly_roots: &[PathBuf],
    env_map: &BTreeMap<String, String>,
    is_root_user: bool,
) -> Vec<IdeReferenceLocation> {
    let target_class = qualifier.unwrap_or(symbol);
    let candidate_fqns = candidate_java_fqns_in_file(content, target_class);
    if candidate_fqns.is_empty() {
        return Vec::new();
    }

    let proj_index = load_or_build_java_project_index(project_roots, env_map);
    let nav_index = load_or_build_external_nav_index(
        &proj_index,
        project_roots,
        readonly_roots,
        env_map,
        is_root_user,
    );

    // 1. O(1) lookup across all deduplicated external Maven/Gradle `*-sources.jar` entries.
    for fqn in &candidate_fqns {
        let entry = format!("{}.java", fqn.replace('.', "/"));
        if let Some(canon_jar) = nav_index.src_entry_to_jar.get(&entry) {
            if let Some(src_text) = unzip_single_entry(canon_jar, &entry) {
                let uri = format!(
                    "jar:{}!/{entry}",
                    otto_core::paths::path_to_file_uri(canon_jar)
                );
                let defs = find_definitions_in_content(&uri, "java", &src_text, symbol);
                if !defs.is_empty() {
                    return defs;
                }
                return vec![IdeReferenceLocation {
                    path: uri,
                    line: 1,
                    column: 1,
                    preview: format!("class {target_class}"),
                }];
            }
        }
        for canon_jar in &nav_index.incomplete_src_jars {
            if let Some(src_text) = unzip_single_entry(canon_jar, &entry) {
                let uri = format!(
                    "jar:{}!/{entry}",
                    otto_core::paths::path_to_file_uri(canon_jar)
                );
                let defs = find_definitions_in_content(&uri, "java", &src_text, symbol);
                if !defs.is_empty() {
                    return defs;
                }
                return vec![IdeReferenceLocation {
                    path: uri,
                    line: 1,
                    column: 1,
                    preview: format!("class {target_class}"),
                }];
            }
        }
    }

    // 2. O(1) lookup across all deduplicated binary `.jar` classes (0 spawns).
    for fqn in &candidate_fqns {
        if let Some(canon_jar) = nav_index.bin_class_to_jar.get(fqn) {
            let entry = format!("{}.class", fqn.replace('.', "/"));
            return vec![IdeReferenceLocation {
                path: format!(
                    "jar:{}!/{entry}",
                    otto_core::paths::path_to_file_uri(canon_jar)
                ),
                line: 1,
                column: 1,
                preview: format!("class {fqn}"),
            }];
        }
    }

    // 3. O(1) lookup across cached JDK `src.zip` central directories.
    let mut out = Vec::new();
    for fqn in &candidate_fqns {
        let rel_java = format!("{}.java", fqn.replace('.', "/"));
        for (canon_zip, zip_idx) in &nav_index.jdk_src_zips {
            let Some(entry) = zip_idx.resolve_jdk_java_entry(&rel_java) else {
                continue;
            };
            if let Some(src_text) = unzip_single_entry(canon_zip, &entry) {
                let uri = format!(
                    "jar:{}!/{entry}",
                    otto_core::paths::path_to_file_uri(canon_zip)
                );
                let defs = find_definitions_in_content(&uri, "java", &src_text, symbol);
                if !defs.is_empty() {
                    return defs;
                }
                out.push(IdeReferenceLocation {
                    path: uri,
                    line: 1,
                    column: 1,
                    preview: format!("class {target_class}"),
                });
                return out;
            }
        }
    }
    out
}

#[allow(clippy::disallowed_methods)]
fn unzip_single_entry(archive: &Path, entry: &str) -> Option<String> {
    use std::io::Read as _;
    use std::process::Stdio;

    #[cfg(test)]
    UNZIP_SPAWN_COUNT.fetch_add(1, Ordering::Relaxed);

    let mut escaped = String::with_capacity(entry.len() + 4);
    for ch in entry.chars() {
        if matches!(ch, '[' | ']' | '*' | '?' | '\\') {
            escaped.push('\\');
        }
        escaped.push(ch);
    }

    let mut cmd = Command::new("/usr/bin/unzip");
    cmd.env_clear()
        .envs(crate::environments::shell_env::collect_safe_non_root_base_env())
        .arg("-p")
        .arg("--")
        .arg(archive)
        .arg(escaped)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let cap = crate::target::MAX_FILE_READ_BYTES.saturating_add(1);
    let mut buf = Vec::new();
    let read_ok = stdout.take(cap).read_to_end(&mut buf).is_ok();
    if !read_ok || buf.len() as u64 > crate::target::MAX_FILE_READ_BYTES {
        let _ = child.kill();
        let _ = child.wait();
        return None;
    }
    let status = child.wait().ok()?;
    if !status.success() || buf.is_empty() {
        return None;
    }
    String::from_utf8(buf).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_stored_zip(path: &Path, entries: &[(&str, &[u8])]) {
        // Minimal valid ZIP writer (method 0 / stored) so tests need no external `zip` tool.
        let mut out = Vec::new();
        let mut central = Vec::new();
        for &(name, data) in entries {
            let local_offset = out.len() as u32;
            let name_bytes = name.as_bytes();
            let crc = crc32_ieee(data);
            let len = data.len() as u32;

            out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
            out.extend_from_slice(&20u16.to_le_bytes()); // version needed
            out.extend_from_slice(&0u16.to_le_bytes()); // flags
            out.extend_from_slice(&0u16.to_le_bytes()); // method: stored
            out.extend_from_slice(&0u16.to_le_bytes()); // mod time
            out.extend_from_slice(&0u16.to_le_bytes()); // mod date
            out.extend_from_slice(&crc.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&len.to_le_bytes());
            out.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(&0u16.to_le_bytes()); // extra len
            out.extend_from_slice(name_bytes);
            out.extend_from_slice(data);

            central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
            central.extend_from_slice(&20u16.to_le_bytes()); // version made by
            central.extend_from_slice(&20u16.to_le_bytes()); // version needed
            central.extend_from_slice(&0u16.to_le_bytes()); // flags
            central.extend_from_slice(&0u16.to_le_bytes()); // method: stored
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&crc.to_le_bytes());
            central.extend_from_slice(&len.to_le_bytes());
            central.extend_from_slice(&len.to_le_bytes());
            central.extend_from_slice(&(name_bytes.len() as u16).to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u16.to_le_bytes());
            central.extend_from_slice(&0u32.to_le_bytes());
            central.extend_from_slice(&local_offset.to_le_bytes());
            central.extend_from_slice(name_bytes);
        }
        let cd_offset = out.len() as u32;
        let cd_size = central.len() as u32;
        out.extend_from_slice(&central);
        let count = entries.len() as u16;
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(&cd_size.to_le_bytes());
        out.extend_from_slice(&cd_offset.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        std::fs::write(path, out).unwrap();
    }

    fn crc32_ieee(bytes: &[u8]) -> u32 {
        let mut crc = 0xFFFF_FFFFu32;
        for &b in bytes {
            crc ^= u32::from(b);
            for _ in 0..8 {
                let mask = (crc & 1).wrapping_neg();
                crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
            }
        }
        !crc
    }

    fn build_100_jar_fixture() -> (
        tempfile::TempDir,
        PathBuf,
        BTreeMap<String, String>,
        Vec<PathBuf>,
    ) {
        let tmp = tempfile::tempdir().unwrap();
        let proj = tmp.path().join("proj");
        let m2 = tmp.path().join("m2");
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::create_dir_all(&m2).unwrap();

        let mut deps_xml = String::new();
        let mut src_jars = Vec::new();
        for i in 0..100 {
            let art = format!("lib-{i:03}");
            let ver = "1.0.0";
            let jar_dir = m2.join("com/acme").join(&art).join(ver);
            std::fs::create_dir_all(&jar_dir).unwrap();
            let src_jar = jar_dir.join(format!("{art}-{ver}-sources.jar"));
            let bin_jar = jar_dir.join(format!("{art}-{ver}.jar"));
            let class_name = format!("Helper{i:03}");
            let java_entry = format!("com/acme/lib{i:03}/{class_name}.java");
            let java_src = format!(
                "package com.acme.lib{i:03};\npublic class {class_name} {{\n    public void run() {{}}\n}}\n"
            );
            write_stored_zip(&src_jar, &[(&java_entry, java_src.as_bytes())]);
            let class_entry = format!("com/acme/lib{i:03}/{class_name}.class");
            write_stored_zip(&bin_jar, &[(&class_entry, b"\xCA\xFE\xBA\xBE")]);
            src_jars.push(src_jar);
            deps_xml.push_str(&format!(
                "<dependency><groupId>com.acme</groupId><artifactId>{art}</artifactId><version>{ver}</version></dependency>\n"
            ));
        }

        let pom = format!(
            "<project><modelVersion>4.0.0</modelVersion><groupId>com.acme</groupId><artifactId>app</artifactId><version>1.0.0</version><dependencies>{deps_xml}</dependencies></project>"
        );
        std::fs::write(proj.join("pom.xml"), pom).unwrap();

        let mut env_map = BTreeMap::new();
        env_map.insert("MAVEN_REPO_LOCAL".into(), m2.to_string_lossy().into_owned());
        (tmp, proj, env_map, src_jars)
    }

    #[test]
    fn cached_jar_index_eliminates_unzip_spawns_across_100_jars() {
        let (_tmp, proj, env_map, _jars) = build_100_jar_fixture();
        let roots = vec![proj.canonicalize().unwrap()];

        // Warm miss: symbol does not exist in any of the 100 JARs -> 0 unzip spawns!
        let miss_src = "package com.acme.app;\nimport com.acme.missing.DoesNotExist;\nclass App { DoesNotExist x; }\n";
        let before_miss = UNZIP_SPAWN_COUNT.load(Ordering::Relaxed);
        let miss_locs = resolve_external_java_definition(
            miss_src,
            "DoesNotExist",
            None,
            &roots,
            &[],
            &env_map,
            true,
        );
        let miss_spawns = UNZIP_SPAWN_COUNT.load(Ordering::Relaxed) - before_miss;
        assert!(miss_locs.is_empty());
        assert_eq!(
            miss_spawns, 0,
            "miss across 100 JARs must spawn 0 unzip processes"
        );

        // Hit on the 100th JAR (lib-099): exactly 1 unzip spawn!
        let hit_src = "package com.acme.app;\nimport com.acme.lib099.Helper099;\nclass App { Helper099 x; }\n";
        let before_hit = UNZIP_SPAWN_COUNT.load(Ordering::Relaxed);
        let hit_locs = resolve_external_java_definition(
            hit_src,
            "Helper099",
            None,
            &roots,
            &[],
            &env_map,
            true,
        );
        let hit_spawns = UNZIP_SPAWN_COUNT.load(Ordering::Relaxed) - before_hit;
        assert_eq!(hit_locs.len(), 1, "expected Helper099 definition");
        assert!(hit_locs[0]
            .path
            .contains("lib-099-1.0.0-sources.jar!/com/acme/lib099/Helper099.java"));
        assert_eq!(
            hit_spawns, 1,
            "hit on 100th JAR must spawn exactly 1 unzip process"
        );
    }

    #[test]
    #[ignore = "empirical before/after benchmark for IA-1"]
    fn bench_ia1_100_jars_before_vs_after() {
        let (_tmp, proj, env_map, src_jars) = build_100_jar_fixture();
        let roots = vec![proj.canonicalize().unwrap()];
        let miss_src = "package com.acme.app;\nimport com.acme.missing.DoesNotExist;\nclass App { DoesNotExist x; }\n";
        let hit_src = "package com.acme.app;\nimport com.acme.lib099.Helper099;\nclass App { Helper099 x; }\n";

        // BEFORE simulation: sequential `/usr/bin/unzip -p` across 100 source JARs.
        let t0 = std::time::Instant::now();
        for jar in &src_jars {
            let _ = unzip_single_entry(jar, "com/acme/missing/DoesNotExist.java");
        }
        let before_miss_ms = t0.elapsed().as_secs_f64() * 1000.0;

        let t1 = std::time::Instant::now();
        for jar in &src_jars {
            if unzip_single_entry(jar, "com/acme/lib099/Helper099.java").is_some() {
                break;
            }
        }
        let before_hit_ms = t1.elapsed().as_secs_f64() * 1000.0;

        // AFTER cold (builds central-dir cache once) & warm (pure HashSet lookup).
        let t2 = std::time::Instant::now();
        let _ = resolve_external_java_definition(
            miss_src,
            "DoesNotExist",
            None,
            &roots,
            &[],
            &env_map,
            true,
        );
        let after_cold_miss_ms = t2.elapsed().as_secs_f64() * 1000.0;

        let before_spawns = UNZIP_SPAWN_COUNT.load(Ordering::Relaxed);
        let t3 = std::time::Instant::now();
        let _ = resolve_external_java_definition(
            miss_src,
            "DoesNotExist",
            None,
            &roots,
            &[],
            &env_map,
            true,
        );
        let after_warm_miss_ms = t3.elapsed().as_secs_f64() * 1000.0;
        let warm_miss_spawns = UNZIP_SPAWN_COUNT.load(Ordering::Relaxed) - before_spawns;

        let before_hit_spawns = UNZIP_SPAWN_COUNT.load(Ordering::Relaxed);
        let t4 = std::time::Instant::now();
        let locs = resolve_external_java_definition(
            hit_src,
            "Helper099",
            None,
            &roots,
            &[],
            &env_map,
            true,
        );
        let after_warm_hit_ms = t4.elapsed().as_secs_f64() * 1000.0;
        let warm_hit_spawns = UNZIP_SPAWN_COUNT.load(Ordering::Relaxed) - before_hit_spawns;
        assert_eq!(locs.len(), 1);

        eprintln!(
            "IA-1 BENCH (100 synthetic Maven JARs):\n\
             BEFORE miss (100 unzip spawns):  {before_miss_ms:.2} ms\n\
             BEFORE hit  (100 unzip spawns):  {before_hit_ms:.2} ms\n\
             AFTER cold miss (0 spawns):      {after_cold_miss_ms:.2} ms\n\
             AFTER warm miss ({warm_miss_spawns} spawns):      {after_warm_miss_ms:.3} ms ({:.1}x)\n\
             AFTER warm hit  ({warm_hit_spawns} spawn):       {after_warm_hit_ms:.2} ms ({:.1}x)",
            before_miss_ms / after_warm_miss_ms.max(0.001),
            before_hit_ms / after_warm_hit_ms.max(0.001),
        );
    }
}
