//! otto-skills — Otto's bundled, versioned skill library.
//!
//! Skills are organized by category (`product | project | development | review |
//! design`) under `assets/skills/<category>/<name>/` and embedded into the binary.
//!
//! Unlike `otto-product` (which auto-seeds its lenses into the Library on daemon
//! start), these skills are **never auto-installed**. They are surfaced in
//! **Skills Lab → Skills → Bundled** and installed/updated into the Library only on explicit
//! user action, with drift (bundled-vs-installed `version:`) shown so the user
//! decides whether to keep their copy or sync the new one. This module is the
//! read-only catalogue + the install primitive; consent/backup is the caller's job.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::OnceLock;

use include_dir::{include_dir, Dir};
use otto_context::Library;
use otto_core::paths::safe_component;

pub mod blender;
pub mod forma;
pub mod governance;
pub mod http;
pub mod product;
pub mod review_static;
pub mod rollback;
pub mod source;

pub use blender::{
    blender_skills_prompt_section, bundled_blender_skill_names, stage_blender_skills,
};
pub use forma::{
    detect_three_d_engine, forma_skills_prompt_section, stage_forma_skill,
    three_d_skills_prompt_section, ThreeDEngineIntent, FORMA_SKILL_NAME,
};

/// The embedded skill tree: `assets/skills/<category>/<name>/{SKILL.md,…}`.
static BUNDLED: Dir = include_dir!("$CARGO_MANIFEST_DIR/assets/skills");

/// Metadata for one bundled skill, read from its `SKILL.md` frontmatter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BundledSkill {
    /// Globally-unique skill name (the directory name).
    pub name: String,
    /// One of the five categories (from frontmatter, falling back to the dir).
    pub category: String,
    /// Bundled content version; bumped when the skill changes. Drives drift.
    pub version: u32,
    /// Frontmatter `description:` — the selector signal.
    pub description: String,
}

/// Drift state of a bundled skill relative to what's installed in the Library.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InstallState {
    /// Not present in the Library.
    NotInstalled,
    /// Installed at the same version/content as the bundle.
    UpToDate { installed: u32 },
    /// Installed, but the bundle is newer (`installed` → `bundled`).
    UpdateAvailable { installed: u32, bundled: u32 },
    /// Installed at a version >= the bundle (user-edited / ahead). Never auto-touch.
    Ahead { installed: u32, bundled: u32 },
    /// The installed tree is not the one Otto installed (its recorded hash no
    /// longer matches): the person edited it without bumping `version:`.
    /// Install-all leaves it alone; a single update asks and always backs up.
    Modified { installed: u32, bundled: u32 },
    /// One or more installed skill files could not be read or hashed to verify
    /// against the bundle; never misreport it as up to date.
    VerificationFailed { installed: u32, bundled: u32 },
}

/// Read a single scalar `key:` from the first frontmatter block of a SKILL.md body.
/// Returns the trimmed, unquoted value, or `None` if absent.
pub(crate) fn frontmatter_value(body: &str, key: &str) -> Option<String> {
    let mut lines = body.lines();
    // The body must open with a `---` fence to have frontmatter.
    if lines.next().map(str::trim) != Some("---") {
        return None;
    }
    for line in lines {
        let t = line.trim();
        if t == "---" {
            return None; // end of frontmatter
        }
        if let Some(rest) = t.strip_prefix(key).and_then(|r| r.strip_prefix(':')) {
            return Some(rest.trim().trim_matches(['"', '\'']).to_string());
        }
    }
    None
}

/// Read the skill's content version from either Otto's legacy integer field or
/// the Agent Skills `metadata.version` semver string. Otto's drift model tracks
/// major content revisions, so `3` and `3.0.0` both map to version 3.
fn frontmatter_version(body: &str) -> Option<u32> {
    frontmatter_value(body, "version")?
        .split('.')
        .next()?
        .parse()
        .ok()
}

struct BundledEntry {
    meta: BundledSkill,
    dir: &'static Dir<'static>,
    files: Vec<String>,
    tree_hash: OnceLock<Option<String>>,
}

struct BundledIndex {
    list: Vec<BundledSkill>,
    by_name: HashMap<String, BundledEntry>,
}

/// Process-wide index of the compile-time embedded skill tree. Built once on
/// first access so listing/lookup/version/hash checks never re-walk or re-parse
/// embedded YAML frontmatter.
fn bundled_index() -> &'static BundledIndex {
    static INDEX: OnceLock<BundledIndex> = OnceLock::new();
    INDEX.get_or_init(|| {
        let mut list = Vec::new();
        let mut by_name = HashMap::new();
        for cat in BUNDLED.dirs() {
            let category = dir_name(cat);
            for skill in cat.dirs() {
                let Some(m) = meta(skill, &category) else {
                    continue;
                };
                let mut files = Vec::new();
                collect_bundled(skill, skill.path(), &mut files);
                files.sort();
                let key = m.name.clone();
                list.push(m.clone());
                by_name.insert(
                    key,
                    BundledEntry {
                        meta: m,
                        dir: skill,
                        files,
                        tree_hash: OnceLock::new(),
                    },
                );
            }
        }
        list.sort_by(|a, b| (a.category.as_str(), a.name.as_str()).cmp(&(&b.category, &b.name)));
        BundledIndex { list, by_name }
    })
}

/// Locate the embedded directory for skill `name` via the cached index.
fn bundled_dir(name: &str) -> Option<&'static Dir<'static>> {
    bundled_index().by_name.get(name).map(|e| e.dir)
}

fn dir_name(d: &Dir<'_>) -> String {
    d.path()
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_string()
}

/// The `SKILL.md` file inside a skill directory, if present.
fn skill_md<'a>(skill_dir: &'a Dir<'a>) -> Option<&'a include_dir::File<'a>> {
    skill_dir
        .files()
        .find(|f| f.path().file_name().and_then(|s| s.to_str()) == Some("SKILL.md"))
}

/// Build the [`BundledSkill`] metadata for an embedded skill directory.
fn meta(skill_dir: &Dir<'_>, category_dir: &str) -> Option<BundledSkill> {
    let name = dir_name(skill_dir);
    let body = skill_md(skill_dir)?.contents_utf8().unwrap_or("");
    Some(BundledSkill {
        name,
        category: frontmatter_value(body, "category").unwrap_or_else(|| category_dir.to_string()),
        version: frontmatter_version(body).unwrap_or(1),
        description: frontmatter_value(body, "description").unwrap_or_default(),
    })
}

/// Every bundled skill, sorted by `(category, name)`.
pub fn list_bundled() -> Vec<BundledSkill> {
    bundled_index().list.clone()
}

/// The bundled version for `name`, if it exists.
pub fn bundled_version(name: &str) -> Option<u32> {
    bundled_index().by_name.get(name).map(|e| e.meta.version)
}

/// The installed version for `name` (parsed from `<library>/skills/<name>/SKILL.md`),
/// if installed.
pub fn installed_version(library: &Library, name: &str) -> Option<u32> {
    // `name` can arrive off the wire; a separator/`..` would read outside the
    // Library — treat it as not-installed.
    let name = safe_component(name)?;
    let path = library.root.join("skills").join(name).join("SKILL.md");
    if std::fs::symlink_metadata(&path)
        .ok()
        .is_none_or(|m| m.file_type().is_symlink() || !m.is_file())
    {
        return None;
    }
    let body = crate::source::read_skill_file_capped(&path).ok()?;
    frontmatter_version(&body).or(Some(1))
}

/// The bundled `SKILL.md` body for `name`, if it exists. Lets callers (the skill
/// review engine, the Skills Lab viewer) read a bundled skill's method without
/// first installing it into the Library.
pub fn bundled_body(name: &str) -> Option<String> {
    let dir = bundled_dir(name)?;
    skill_md(dir)?.contents_utf8().map(str::to_string)
}

/// Read one bundled file inside skill `name` by its skill-relative path
/// (e.g. `references/review-rubric.md`). Returns `None` for unsafe paths or
/// missing files.
pub fn bundled_file(name: &str, rel: &str) -> Option<String> {
    if rel
        .split(['/', '\\'])
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return None;
    }
    let dir = bundled_dir(name)?;
    let full = dir.path().join(rel);
    dir.get_file(&full)?.contents_utf8().map(str::to_string)
}

/// List every embedded file inside skill `name`, as skill-relative paths.
pub fn bundled_files(name: &str) -> Vec<String> {
    bundled_index()
        .by_name
        .get(name)
        .map(|e| e.files.clone())
        .unwrap_or_default()
}

fn collect_bundled(dir: &Dir<'_>, base: &Path, out: &mut Vec<String>) {
    for f in dir.files() {
        if let Ok(rel) = f.path().strip_prefix(base) {
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
    for sub in dir.dirs() {
        collect_bundled(sub, base, out);
    }
}

/// Compute the [`InstallState`] of bundled skill `name` against the Library.
///
/// "Edited or not" is decided by content, not by the version number alone: the
/// install records a hash of the tree it wrote (see [`install_into`]), and a
/// tree that no longer hashes to it is [`InstallState::Modified`]. A tree equal
/// to the current bundle is up to date whatever its `version:` says. Copies
/// installed before the record existed fall back to the version comparison.
pub fn install_state(library: &Library, name: &str) -> Option<InstallState> {
    install_state_inner(library, name, false)
}

/// Like [`install_state`], but bypasses the in-memory tree-hash cache and
/// re-reads every file on disk before making an install/backup decision.
pub fn install_state_fresh(library: &Library, name: &str) -> Option<InstallState> {
    install_state_inner(library, name, true)
}

fn install_state_inner(library: &Library, name: &str, fresh: bool) -> Option<InstallState> {
    let bundled = bundled_version(name)?;
    let safe = safe_component(name)?;
    let dir = library.root.join("skills").join(safe);
    let md_path = dir.join("SKILL.md");
    let installed = match std::fs::symlink_metadata(&md_path) {
        Ok(m) if m.file_type().is_symlink() || !m.is_file() => {
            return Some(InstallState::VerificationFailed {
                installed: 0,
                bundled,
            });
        }
        Ok(_) => match crate::source::read_skill_file_capped(&md_path) {
            Ok(body) => frontmatter_version(&body).unwrap_or(1),
            Err(_) => {
                return Some(InstallState::VerificationFailed {
                    installed: 0,
                    bundled,
                });
            }
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Some(InstallState::NotInstalled),
        Err(_) => {
            return Some(InstallState::VerificationFailed {
                installed: 0,
                bundled,
            });
        }
    };
    let on_disk = if fresh {
        tree_hash_fresh(&dir)
    } else {
        tree_hash(&dir)
    };
    let Ok(now) = on_disk else {
        return Some(InstallState::VerificationFailed { installed, bundled });
    };
    if Some(&now) == bundled_tree_hash(name).as_ref() {
        return Some(InstallState::UpToDate { installed });
    }
    if let Some(recorded) = recorded_hash(library, name) {
        if recorded != now {
            return Some(InstallState::Modified { installed, bundled });
        }
    }
    Some(if installed == bundled {
        InstallState::UpToDate { installed }
    } else if installed < bundled {
        InstallState::UpdateAvailable { installed, bundled }
    } else {
        InstallState::Ahead { installed, bundled }
    })
}

/// Where the hash of each bundled install is recorded: outside `skills/` so it
/// is never listed as a skill file, copied to a provider dir or hashed itself.
fn record_path(library: &Library, name: &str) -> Option<std::path::PathBuf> {
    Some(
        library
            .root
            .join(".bundled-installs")
            .join(format!("{}.sha256", safe_component(name)?)),
    )
}

fn recorded_hash(library: &Library, name: &str) -> Option<String> {
    let raw = std::fs::read_to_string(record_path(library, name)?).ok()?;
    Some(raw.trim().to_string()).filter(|h| !h.is_empty())
}

fn record_hash(library: &Library, name: &str, hash: &str) -> io::Result<()> {
    let path = record_path(library, name)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "unsafe skill name"))?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    otto_context::library::write_atomic(&path, hash.as_bytes())
}

type DiskMeta = Vec<(String, u64, Option<std::time::SystemTime>)>;

fn tree_hash_cache() -> &'static std::sync::Mutex<HashMap<std::path::PathBuf, (DiskMeta, String)>> {
    static CACHE: OnceLock<std::sync::Mutex<HashMap<std::path::PathBuf, (DiskMeta, String)>>> =
        OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Drop any cached tree hash for `dir` (called after Otto writes to `dir`).
pub fn invalidate_tree_hash(dir: &Path) {
    let mut guard = tree_hash_cache().lock().unwrap_or_else(|e| e.into_inner());
    guard.remove(dir);
}

fn hash_file_streaming(path: &Path) -> io::Result<String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// A content hash of a skill tree: every regular file's skill-relative path and
/// bytes, in path order. Hidden entries (editor temp files, `.DS_Store`) are
/// skipped so they never read as an edit. Uses a `(rel, size, mtime)` cache for
/// repeated catalog checks and streams file bytes in fixed chunks.
pub fn tree_hash(dir: &Path) -> io::Result<String> {
    let mut metas = Vec::new();
    collect_disk_meta(dir, dir, &mut metas)?;
    metas.sort_by(|a, b| a.0.cmp(&b.0));
    {
        let guard = tree_hash_cache().lock().unwrap_or_else(|e| e.into_inner());
        if let Some((cached_meta, cached_hash)) = guard.get(dir) {
            if *cached_meta == metas {
                return Ok(cached_hash.clone());
            }
        }
    }
    let hash = compute_tree_hash_from_paths(dir, metas.iter().map(|(rel, _, _)| rel.as_str()))?;
    let mut guard = tree_hash_cache().lock().unwrap_or_else(|e| e.into_inner());
    if guard.len() >= 256 && !guard.contains_key(dir) {
        guard.clear();
    }
    guard.insert(dir.to_path_buf(), (metas, hash.clone()));
    Ok(hash)
}

/// Bypass the stat cache and stream-hash every file on disk directly.
pub fn tree_hash_fresh(dir: &Path) -> io::Result<String> {
    let mut metas = Vec::new();
    collect_disk_meta(dir, dir, &mut metas)?;
    metas.sort_by(|a, b| a.0.cmp(&b.0));
    let hash = compute_tree_hash_from_paths(dir, metas.iter().map(|(rel, _, _)| rel.as_str()))?;
    let mut guard = tree_hash_cache().lock().unwrap_or_else(|e| e.into_inner());
    if guard.len() >= 256 && !guard.contains_key(dir) {
        guard.clear();
    }
    guard.insert(dir.to_path_buf(), (metas, hash.clone()));
    Ok(hash)
}

fn compute_tree_hash_from_paths<'a>(
    dir: &Path,
    rels: impl Iterator<Item = &'a str>,
) -> io::Result<String> {
    let mut manifest = String::with_capacity(rels.size_hint().0.saturating_mul(80));
    for rel in rels {
        let digest = hash_file_streaming(&dir.join(rel))?;
        manifest.push_str(rel);
        manifest.push('\0');
        manifest.push_str(&digest);
        manifest.push('\n');
    }
    Ok(otto_core::text::content_sha256(&manifest))
}

fn collect_disk_meta(base: &Path, dir: &Path, out: &mut DiskMeta) -> io::Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name().as_encoded_bytes().starts_with(b".") {
            continue;
        }
        let ty = entry.file_type()?;
        let path = entry.path();
        if ty.is_dir() {
            collect_disk_meta(base, &path, out)?;
        } else if ty.is_file() {
            if let Ok(rel) = path.strip_prefix(base) {
                let meta = entry.metadata()?;
                out.push((
                    rel.to_string_lossy().replace('\\', "/"),
                    meta.len(),
                    meta.modified().ok(),
                ));
            }
        }
    }
    Ok(())
}

/// [`tree_hash`] of the embedded tree for `name`, computed once and cached.
fn bundled_tree_hash(name: &str) -> Option<String> {
    let entry = bundled_index().by_name.get(name)?;
    entry
        .tree_hash
        .get_or_init(|| {
            let mut manifest = String::new();
            for rel in &entry.files {
                if rel.split('/').any(|seg| seg.starts_with('.')) {
                    continue;
                }
                let bytes = entry.dir.get_file(entry.dir.path().join(rel))?.contents();
                manifest.push_str(rel);
                manifest.push('\0');
                manifest.push_str(&otto_core::text::bytes_sha256(bytes));
                manifest.push('\n');
            }
            Some(otto_core::text::content_sha256(&manifest))
        })
        .clone()
}

/// Install (or overwrite) bundled skill `name` into the Library at
/// `<library>/skills/<name>/`, copying the full multi-file tree. Returns `false`
/// if `name` is not a bundled skill.
///
/// This OVERWRITES any existing installed copy — the Settings layer is responsible
/// for getting user consent and offering a backup first (never override silently).
pub fn install_into(library: &Library, name: &str) -> io::Result<bool> {
    // A name with separators/`..` would aim the replace below outside the
    // Library — reject before any path is built (same `false` as unknown).
    let Some(name) = safe_component(name) else {
        return Ok(false);
    };
    let Some(skill_dir) = bundled_dir(name) else {
        return Ok(false);
    };
    let dest = library.root.join("skills").join(name);
    replace_tree(&dest, |tmp| seed_dir(skill_dir, tmp))?;
    invalidate_tree_hash(&dest);
    // Record what Otto wrote, reusing the cached bundled tree hash instead of
    // re-walking and re-hashing the freshly copied directory on disk.
    let hash = match bundled_tree_hash(name) {
        Some(h) => h,
        None => tree_hash_fresh(&dest)?,
    };
    record_hash(library, name, &hash)?;
    Ok(true)
}

/// Replace the directory `dest` with the tree `fill` writes, without ever
/// leaving half a skill: `fill` writes into a hidden sibling, the old tree is
/// moved aside, the new one renamed in, and only then is the old one dropped.
/// A `fill` error (disk full, permissions) leaves `dest` exactly as it was.
fn replace_tree(dest: &Path, fill: impl FnOnce(&Path) -> io::Result<()>) -> io::Result<()> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let parent = dest
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no parent dir"))?;
    std::fs::create_dir_all(parent)?;
    let leaf = dest
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no dir name"))?
        .to_string_lossy();
    let tag = format!(
        "{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let fresh = parent.join(format!(".{leaf}.otto-install-{tag}"));
    let old = parent.join(format!(".{leaf}.otto-old-{tag}"));
    if let Err(e) = fill(&fresh) {
        let _ = std::fs::remove_dir_all(&fresh);
        return Err(e);
    }
    let had_old = match std::fs::rename(dest, &old) {
        Ok(()) => true,
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&fresh);
            return Err(e);
        }
    };
    if let Err(e) = std::fs::rename(&fresh, dest) {
        if had_old {
            if let Err(rb_err) = std::fs::rename(&old, dest) {
                eprintln!(
                    "otto-skills: rollback rename {} -> {} failed: {rb_err}",
                    old.display(),
                    dest.display()
                );
            }
        }
        let _ = std::fs::remove_dir_all(&fresh);
        return Err(e);
    }
    if had_old {
        let _ = std::fs::remove_dir_all(&old);
    }
    Ok(())
}

/// Materialize one compiled-in skill's complete file tree at `dest`.
///
/// Unlike [`install_into`], this does not touch the Library and never removes
/// an existing destination. It is used for per-run, out-of-tree skill bundles
/// where references, scripts, examples, and eval fixtures must travel with
/// `SKILL.md`. Callers own destination cleanup.
pub fn copy_bundled_into(name: &str, dest: &Path) -> io::Result<bool> {
    if !is_safe_skill_name(name) {
        return Ok(false);
    }
    let Some(skill_dir) = bundled_dir(name) else {
        return Ok(false);
    };
    match std::fs::symlink_metadata(dest) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("skill destination is a symlink: {}", dest.display()),
            ));
        }
        Ok(_) => {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                format!("skill destination already exists: {}", dest.display()),
            ));
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    seed_dir(skill_dir, dest)?;
    Ok(true)
}

fn is_safe_skill_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// Recursively copy an embedded skill `Dir` into `dest`, creating parents.
/// `.sh` files get the executable bit on Unix.
fn seed_dir(src: &Dir<'_>, dest: &Path) -> io::Result<()> {
    std::fs::create_dir_all(dest)?;
    for file in src.files() {
        let Some(name) = file.path().file_name() else {
            continue;
        };
        let out = dest.join(name);
        let mode = (out.extension().and_then(|e| e.to_str()) == Some("sh")).then_some(0o755);
        otto_core::fs_atomic::write_atomic_mode(&out, file.contents(), mode)?;
    }
    for sub in src.dirs() {
        let Some(name) = sub.path().file_name() else {
            continue;
        };
        seed_dir(sub, &dest.join(name))?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frontmatter_parses_scalars() {
        let body = "---\ndescription: Hunt bugs\ncategory: review\nversion: 3\n---\n# body";
        assert_eq!(
            frontmatter_value(body, "category").as_deref(),
            Some("review")
        );
        assert_eq!(frontmatter_value(body, "version").as_deref(), Some("3"));
        assert_eq!(
            frontmatter_value(body, "description").as_deref(),
            Some("Hunt bugs")
        );
        assert_eq!(frontmatter_value(body, "missing"), None);
        assert_eq!(frontmatter_value("no frontmatter", "version"), None);
    }

    #[test]
    fn skill_spec_metadata_semver_drives_bundled_version() {
        let body = concat!(
            "---\n",
            "name: okf-authoring\n",
            "description: Use when authoring OKF bundles.\n",
            "metadata:\n",
            "  version: \"3.0.0\"\n",
            "---\n",
            "# OKF authoring\n",
        );

        assert_eq!(frontmatter_version(body), Some(3));
    }

    #[test]
    fn okf_authoring_bundles_hard_static_enforcement() {
        let skill = list_bundled()
            .into_iter()
            .find(|skill| skill.name == "okf-authoring")
            .expect("okf-authoring bundled");
        assert_eq!(skill.version, 3);

        let body = bundled_body("okf-authoring").expect("okf-authoring body");
        assert!(body.contains("## Hard static enforcement"));
        assert!(body.contains("scripts/check_vault.py"));
        assert!(body.contains("validate_okf.py ROOT --strict"));

        let files = bundled_files("okf-authoring");
        for expected in [
            "scripts/test_skill_contract.py",
            "evals/fixtures/static-link-violations/index.md",
            "evals/fixtures/static-link-violations/broken.md",
            "evals/fixtures/static-link-violations/targets/index.md",
        ] {
            assert!(
                files.iter().any(|path| path == expected),
                "missing {expected}"
            );
        }

        let evals = bundled_file("okf-authoring", "evals/evals.json").expect("evals");
        assert!(evals.contains("static-link-enforcement"));
        assert!(evals.contains("strict-completion-gate"));
    }

    #[test]
    fn bundled_review_skills_are_well_formed() {
        let all = list_bundled();
        // The review category exists and includes grill.
        assert!(all
            .iter()
            .any(|s| s.name == "grill" && s.category == "review"));
        // Every bundled skill has a non-empty description and a version >= 1.
        for s in &all {
            assert!(!s.description.is_empty(), "{} missing description", s.name);
            assert!(s.version >= 1, "{} bad version", s.name);
            assert!(!s.category.is_empty(), "{} missing category", s.name);
        }
    }

    #[test]
    fn skills_reviewer_is_bundled_and_readable() {
        let all = list_bundled();
        let sr = all
            .iter()
            .find(|s| s.name == "skills-reviewer")
            .expect("skills-reviewer bundled");
        assert_eq!(sr.category, "review");
        assert!(sr.version >= 1);
        assert!(sr.description.to_lowercase().contains("skill"));
        // Body + references are reachable without installing.
        let body = bundled_body("skills-reviewer").expect("body");
        assert!(body.contains("# Skills Reviewer"));
        let files = bundled_files("skills-reviewer");
        assert!(files.iter().any(|f| f == "SKILL.md"));
        assert!(files.iter().any(|f| f == "references/review-rubric.md"));
        assert!(bundled_file("skills-reviewer", "references/review-rubric.md").is_some());
        // Path safety on the bundled reader.
        assert!(bundled_file("skills-reviewer", "../grill/SKILL.md").is_none());
    }

    #[test]
    fn security_audit_skill_is_bundled_complete_and_passes_static_review() {
        let skill = list_bundled()
            .into_iter()
            .find(|s| s.name == "security-audit")
            .expect("security-audit bundled");
        assert_eq!(skill.category, "review");
        assert!(skill.version >= 1);
        assert!(skill.description.to_lowercase().contains("defensive"));
        assert!(skill.description.contains("Cloudflare"));
        assert!(skill.description.contains("Do not use"));

        let body = bundled_body("security-audit").expect("security-audit body");
        assert!(body.contains("Cloudflare"));
        assert!(body.contains("references/code-audit-checklist.md"));
        assert!(body.contains("references/scanner-triage-guide.md"));
        assert!(body.contains("references/cloudflare-edge-posture.md"));
        assert!(body.contains("references/severity-and-evidence.md"));
        assert!(body.contains("assets/audit-report-template.md"));
        assert!(body.contains("scripts/audit-surface-scan.sh"));

        let files = bundled_files("security-audit");
        for expected in [
            "SKILL.md",
            "README.md",
            "references/code-audit-checklist.md",
            "references/scanner-triage-guide.md",
            "references/cloudflare-edge-posture.md",
            "references/severity-and-evidence.md",
            "assets/audit-report-template.md",
            "scripts/audit-surface-scan.sh",
            "evals/evals.json",
        ] {
            assert!(
                files.iter().any(|p| p == expected),
                "missing bundled file {expected}"
            );
            assert!(
                bundled_file("security-audit", expected).is_some(),
                "unreadable bundled file {expected}"
            );
        }

        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("security-audit");
        assert!(copy_bundled_into("security-audit", &dest).unwrap());
        let script = dest.join("scripts/audit-surface-scan.sh");
        assert!(script.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_ne!(
                std::fs::metadata(&script).unwrap().permissions().mode() & 0o111,
                0
            );
        }

        let report = crate::review_static::static_review(&dest);
        assert_eq!(
            report.verdict, "Ready",
            "static review findings: {:?}",
            report.findings
        );
        assert!(
            report.findings.is_empty(),
            "expected zero static review findings, got: {:?}",
            report.findings
        );
    }

    #[test]
    fn security_review_skill_ships_the_pentest_checklist_for_target_runs() {
        let checklist = bundled_file("security-review", "references/pentest-checklist.md")
            .expect("pentest checklist bundled");
        // Every lane of the Security Review design, each with its live-testing limit.
        let lanes: Vec<&str> = checklist.split("\n### L").skip(1).collect();
        assert_eq!(lanes.len(), 6, "lanes L1-L6");
        for (n, lane) in lanes.iter().enumerate() {
            assert!(
                lane.starts_with(&(n + 1).to_string()),
                "lane order: L{lane}"
            );
            assert!(
                lane.contains("Live testing allowed:"),
                "L{lane} has no limit"
            );
        }
        for item in [
            "idor",
            "broken_function_level_authorization",
            "brand_id",
            "mass_assignment",
            "authentication_jwt",
            "weak_password_detection",
            "oauth",
            "sql_injection",
            "nosql_injection",
            "query_language_injection",
            "ssti",
            "rce",
            "argument_injection",
            "header_injection",
            "xss",
            "xxe",
            "prototype_pollution",
            "ssrf",
            "path_traversal_lfi_rfi",
            "open_redirect",
            "insecure_deserialization",
            "insecure_file_uploads",
            "semantic_confusion",
            "information_disclosure",
            "csrf",
            "graphql",
            "dependency_cve_scanning",
            "business_logic",
            "race_conditions",
            "llm_prompt_injection",
            "agentic_system_security",
            "api_spec_testing",
            "source_aware_discovery",
            "Zip Slip",
            "Host header",
            "X-Forwarded-For",
        ] {
            assert!(checklist.contains(item), "checklist misses {item}");
        }
        // Provider independence: the authorization context and the declined-lane record.
        assert!(checklist.contains("## 1. Authorization context"));
        assert!(checklist.contains("declined:"));
        let closure = bundled_file("security-review", "references/closure-and-severity.md")
            .expect("closure reference bundled");
        for state in [
            "Confirmed",
            "Ruled out",
            "Open proof gap",
            "questionable",
            "dismissed",
        ] {
            assert!(closure.contains(state), "closure misses {state}");
        }
        let notice = bundled_file("security-review", "NOTICE").expect("NOTICE bundled");
        assert!(notice.contains("usestrix/strix") && notice.contains("Apache License"));
        // The upstream commit the checklist was checked against is pinned, and
        // the checklist names the same commit.
        let sha = notice
            .lines()
            .find_map(|l| l.trim().strip_prefix("Upstream commit: "))
            .and_then(|l| l.split_whitespace().next())
            .expect("NOTICE pins the upstream commit");
        assert_eq!(sha.len(), 40, "{sha}");
        assert!(checklist.contains(&sha[..12]), "checklist names {sha}");

        // SKILL.md points at the checklist only for runs with targets.
        let body = bundled_body("security-review").expect("body");
        let cites: Vec<&str> = body
            .lines()
            .filter(|l| l.contains("pentest-checklist.md"))
            .collect();
        assert!(!cites.is_empty(), "SKILL.md never cites the checklist");
        assert!(
            cites.iter().all(|l| l.contains("with targets")),
            "{cites:?}"
        );

        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("security-review");
        assert!(copy_bundled_into("security-review", &dest).unwrap());
        // Ratchet: the checklist adds no static-review finding (no missing
        // citation, no dead path, no length or prohibition debt) beyond the
        // skill's pre-existing debt listed here.
        let debt = [
            "NO_EVALS",
            "NO_EXAMPLES",
            "NO_WORKFLOW",
            "RISKY_SCRIPT_PATTERN",
            "MISSING_BOUNDARIES",
            "NO_CONCRETE_IO_EXAMPLE",
            "NO_README",
        ];
        let report = crate::review_static::static_review(&dest);
        let new: Vec<_> = report
            .findings
            .iter()
            .filter(|f| !debt.contains(&f.code.as_str()))
            .collect();
        assert!(new.is_empty(), "new static-review findings: {new:?}");
    }

    #[test]
    fn bundled_development_commit_pr_skills_present() {
        let all = list_bundled();
        for name in ["commit-message", "pull-request", "d2-diagram"] {
            let s = all
                .iter()
                .find(|s| s.name == name)
                .unwrap_or_else(|| panic!("{name} not bundled"));
            assert_eq!(s.category, "development", "{name} wrong category");
            assert!(!s.description.is_empty(), "{name} missing description");
        }
        // d2-diagram must trigger on generic "work on a diagram" asks and defer
        // Canvas-scene work to otto-canvas (the two skills split that boundary).
        let d2 = all.iter().find(|s| s.name == "d2-diagram").unwrap();
        assert!(
            d2.description.contains("diagram"),
            "d2-diagram trigger wording"
        );
        assert!(
            d2.description.contains("otto-canvas"),
            "d2-diagram canvas deferral"
        );
    }

    #[test]
    fn otto_debug_skill_is_bundled_and_opt_in() {
        let s = list_bundled()
            .into_iter()
            .find(|s| s.name == "otto-debug")
            .expect("otto-debug bundled");
        assert_eq!(s.category, "development");
        assert!(s.version >= 1);
        // It triggers only on an explicit ask, and names what it is not for.
        assert!(
            s.description.contains("explicitly asks"),
            "{}",
            s.description
        );
        assert!(s.description.contains("Do not use"), "{}", s.description);
        let body = bundled_body("otto-debug").expect("body");
        // Every tool it names exists in the UI-command catalog.
        let catalog: serde_json::Value =
            serde_json::from_str(include_str!("../../../docs/contracts/ui-commands.json")).unwrap();
        let names: Vec<&str> = catalog["commands"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|c| c["name"].as_str())
            .collect();
        for tool in [
            "ide_debug_start",
            "ide_debug_control",
            "ide_debug_inspect",
            "ide_debug_evaluate",
            "ide_debug_request",
        ] {
            assert!(body.contains(tool), "{tool} not explained");
            assert!(names.contains(&tool), "{tool} not in the catalog");
        }
        // Explain each stop briefly and hand the turn back.
        assert!(body.contains("at most 3 sentences") && body.contains("end"));
    }

    #[test]
    fn reviewer_skills_are_complete_packages() {
        let names = [
            "vault-docs-review",
            "vault-api-review",
            "vault-data-review",
            "vault-runtime-review",
            "vault-evidence-review",
        ];
        let all = list_bundled();
        for name in names {
            let skill = all
                .iter()
                .find(|skill| skill.name == name)
                .unwrap_or_else(|| panic!("{name} not bundled"));
            assert_eq!(skill.category, "development", "{name} wrong category");
            let files = bundled_files(name);
            assert!(
                files.iter().any(|path| path == "SKILL.md"),
                "{name} missing SKILL.md"
            );
            assert!(
                files.iter().any(|path| path.starts_with("references/")),
                "{name} missing checklist"
            );
            assert!(
                files.iter().any(|path| path.starts_with("examples/")),
                "{name} missing example"
            );
            assert!(
                files.iter().any(|path| path == "evals/evals.json"),
                "{name} missing evals"
            );
            let body = bundled_body(name).expect("reviewer body");
            assert!(
                body.contains("JSON"),
                "{name} missing JSON finding contract"
            );
            assert!(body.contains("[]"), "{name} missing clean verdict contract");
        }
    }

    #[test]
    fn install_commit_message_skill_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::new(dir.path());
        assert!(install_into(&lib, "commit-message").unwrap());
        // The full multi-file tree lands, and the helper script is executable.
        assert!(dir.path().join("skills/commit-message/SKILL.md").exists());
        assert!(dir
            .path()
            .join("skills/commit-message/references/commit-conventions.md")
            .exists());
        let script = dir
            .path()
            .join("skills/commit-message/scripts/prepare-commit-context.sh");
        assert!(script.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert!(std::fs::metadata(&script).unwrap().permissions().mode() & 0o111 != 0);
        }
    }

    #[test]
    fn install_and_state_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::new(dir.path());

        assert_eq!(
            install_state(&lib, "grill"),
            Some(InstallState::NotInstalled)
        );
        assert!(install_into(&lib, "grill").unwrap());

        // SKILL.md + references + scripts copied; script is executable.
        let md = dir.path().join("skills/grill/SKILL.md");
        assert!(md.exists());
        let script = dir.path().join("skills/grill/scripts/scope-change.sh");
        assert!(script.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert!(std::fs::metadata(&script).unwrap().permissions().mode() & 0o111 != 0);
        }

        let v = bundled_version("grill").unwrap();
        assert_eq!(
            install_state(&lib, "grill"),
            Some(InstallState::UpToDate { installed: v })
        );
        assert!(!install_into(&lib, "not-a-skill").unwrap());
    }

    /// An edit that keeps `version:` is still "modified" (the recorded tree
    /// hash no longer matches), and putting the bundled text back clears it.
    #[test]
    fn edit_without_version_bump_reads_as_modified() {
        let dir = tempfile::tempdir().unwrap();
        let lib = Library::new(dir.path());
        let v = bundled_version("grill").unwrap();
        assert!(install_into(&lib, "grill").unwrap());
        assert_eq!(
            install_state(&lib, "grill"),
            Some(InstallState::UpToDate { installed: v })
        );
        let md = dir.path().join("skills/grill/SKILL.md");
        let original = std::fs::read_to_string(&md).unwrap();
        std::fs::write(&md, format!("{original}\nMy own house rule.\n")).unwrap();
        assert_eq!(
            install_state(&lib, "grill"),
            Some(InstallState::Modified {
                installed: v,
                bundled: v
            })
        );
        // A new file counts too; editor temp files (hidden) do not.
        std::fs::write(&md, &original).unwrap();
        assert_eq!(
            install_state(&lib, "grill"),
            Some(InstallState::UpToDate { installed: v })
        );
        std::fs::write(dir.path().join("skills/grill/.SKILL.md.otto-tmp-1"), "x").unwrap();
        assert_eq!(
            install_state(&lib, "grill"),
            Some(InstallState::UpToDate { installed: v })
        );
        std::fs::write(dir.path().join("skills/grill/extra.md"), "x").unwrap();
        assert!(matches!(
            install_state(&lib, "grill"),
            Some(InstallState::Modified { .. })
        ));
    }

    /// A replace that fails midway leaves the previous tree whole, with no
    /// hidden temp dirs left behind; a successful one swaps the tree.
    #[test]
    fn replace_tree_is_atomic_on_failure() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("skills/grill");
        std::fs::create_dir_all(dest.join("references")).unwrap();
        std::fs::write(dest.join("SKILL.md"), "previous").unwrap();
        std::fs::write(dest.join("references/r.md"), "ref").unwrap();

        let err = replace_tree(&dest, |tmp| {
            std::fs::create_dir_all(tmp)?;
            std::fs::write(tmp.join("SKILL.md"), "half")?;
            Err(io::Error::other("disk full"))
        })
        .unwrap_err();
        assert_eq!(err.to_string(), "disk full");
        assert_eq!(
            std::fs::read_to_string(dest.join("SKILL.md")).unwrap(),
            "previous"
        );
        assert!(dest.join("references/r.md").is_file());
        let names: Vec<String> = std::fs::read_dir(dir.path().join("skills"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["grill".to_string()]);

        replace_tree(&dest, |tmp| {
            std::fs::create_dir_all(tmp)?;
            std::fs::write(tmp.join("SKILL.md"), "next")
        })
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(dest.join("SKILL.md")).unwrap(),
            "next"
        );
        assert!(!dest.join("references").exists(), "old tree dropped");
    }

    #[test]
    fn bundled_skill_tree_materializes_all_files() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("skills-reviewer");
        assert!(copy_bundled_into("skills-reviewer", &dest).unwrap());
        assert!(dest.join("SKILL.md").is_file());
        assert!(dest.join("references/review-rubric.md").is_file());
        assert!(dest.join("scripts/skill_review.py").is_file());
        assert!(dest.join("examples/excellent-skill/SKILL.md").is_file());
        assert!(!copy_bundled_into("../skills-reviewer", &dest).unwrap());
        assert!(!copy_bundled_into("/skills-reviewer", &dest).unwrap());
    }

    #[test]
    fn bundled_skill_tree_rejects_symlink_destination() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside");
        std::fs::create_dir(&outside).unwrap();
        let dest = dir.path().join("skill-link");
        #[cfg(unix)]
        std::os::unix::fs::symlink(&outside, &dest).unwrap();

        #[cfg(unix)]
        {
            let err = copy_bundled_into("skills-reviewer", &dest).unwrap_err();
            assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
            assert!(!outside.join("SKILL.md").exists());
        }
    }

    #[test]
    fn bundled_skill_tree_preserves_executable_scripts() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("commit-message");
        assert!(copy_bundled_into("commit-message", &dest).unwrap());
        let script = dest.join("scripts/prepare-commit-context.sh");
        assert!(script.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_ne!(
                std::fs::metadata(script).unwrap().permissions().mode() & 0o111,
                0
            );
        }
    }
}
