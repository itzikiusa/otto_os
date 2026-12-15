//! Read-only access to on-disk **provider-global** skills — the ones the coding
//! CLIs discover from `~/.claude/skills`, `~/.codex/skills`, `~/.gemini/skills`
//! (agy's home is `~/.gemini` — see [`crate::user_skills`]) and Muse Code's
//! `$XDG_CONFIG_HOME/muse/skills` (default `~/.config/muse/skills`).
//!
//! The Skills Lab surfaces these alongside the Otto library + bundled catalog so
//! a user can view and review a skill that lives in a provider's dir (installed
//! by Otto, authored by hand, or shipped by the CLI). Otto never *edits* them
//! here — that stays the provider's / the user's job — it only reads them.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use otto_core::api::{ProviderSkillContent, ProviderSkillInfo, SkillFileContentResp};

use crate::library::{
    collect_files, is_binary, is_safe_segment, parse_category, parse_description, safe_rel,
};

/// Largest single provider-skill file returned to the viewer (2 MiB).
const MAX_FILE_BYTES: usize = 2 * 1024 * 1024;
/// Bound on cached `(provider, root)` directories so temporary test roots never
/// accumulate unboundedly.
const MAX_CACHED_ROOTS: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
    dev_ino: Option<(u64, u64)>,
}

impl FileStamp {
    fn of(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        #[cfg(unix)]
        let dev_ino = {
            use std::os::unix::fs::MetadataExt;
            Some((meta.dev(), meta.ino()))
        };
        #[cfg(not(unix))]
        let dev_ino = None;
        Some(Self {
            modified: meta.modified().ok(),
            len: meta.len(),
            dev_ino,
        })
    }
}

#[derive(Clone)]
struct CachedSkillEntry {
    name: String,
    skill_md: PathBuf,
    stamp: Option<FileStamp>,
    info: Option<ProviderSkillInfo>,
}

#[derive(Clone)]
struct CachedRoot {
    dir_stamp: FileStamp,
    entries: Vec<CachedSkillEntry>,
}

fn root_cache() -> &'static Mutex<HashMap<(String, PathBuf), CachedRoot>> {
    static CACHE: OnceLock<Mutex<HashMap<(String, PathBuf), CachedRoot>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn read_skill_info(provider: &str, name: &str, skill_md: &Path) -> Option<ProviderSkillInfo> {
    let body = std::fs::read_to_string(skill_md).ok()?;
    let c = parse_category(&body);
    Some(ProviderSkillInfo {
        provider: provider.to_string(),
        name: name.to_string(),
        category: if c.is_empty() {
            "provider".to_string()
        } else {
            c
        },
        description: parse_description(&body),
        body_hash: otto_core::text::skill_body_hash(&body),
    })
}

fn list_root_cached(provider: &str, root: &Path) -> Vec<ProviderSkillInfo> {
    let key = (provider.to_string(), root.to_path_buf());
    let Some(dir_stamp) = FileStamp::of(root) else {
        root_cache()
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&key);
        return Vec::new();
    };
    let prev = root_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&key)
        .cloned();

    let updated = match prev {
        Some(mut cached) if cached.dir_stamp == dir_stamp => {
            let mut changed = false;
            for entry in &mut cached.entries {
                let cur_stamp = FileStamp::of(&entry.skill_md);
                if cur_stamp != entry.stamp {
                    changed = true;
                    entry.info = cur_stamp
                        .and_then(|_| read_skill_info(provider, &entry.name, &entry.skill_md));
                    entry.stamp = cur_stamp;
                }
            }
            if !changed {
                return cached.entries.into_iter().filter_map(|e| e.info).collect();
            }
            cached
        }
        prev => {
            let Ok(read_dir) = std::fs::read_dir(root) else {
                return Vec::new();
            };
            let mut prev_by_name: HashMap<String, CachedSkillEntry> = prev
                .map(|c| c.entries.into_iter().map(|e| (e.name.clone(), e)).collect())
                .unwrap_or_default();
            let mut entries = Vec::new();
            for e in read_dir.flatten() {
                let path = e.path();
                if !path.is_dir() {
                    continue;
                }
                let name = e.file_name().to_string_lossy().into_owned();
                if !is_safe_segment(&name) {
                    continue;
                }
                let skill_md = path.join("SKILL.md");
                let stamp = FileStamp::of(&skill_md);
                if let Some(old) = prev_by_name.remove(&name) {
                    if old.stamp == stamp {
                        entries.push(old);
                        continue;
                    }
                }
                let info = stamp.and_then(|_| read_skill_info(provider, &name, &skill_md));
                entries.push(CachedSkillEntry {
                    name,
                    skill_md,
                    stamp,
                    info,
                });
            }
            CachedRoot { dir_stamp, entries }
        }
    };

    let out: Vec<ProviderSkillInfo> = updated
        .entries
        .iter()
        .filter_map(|e| e.info.clone())
        .collect();
    let mut cache = root_cache().lock().unwrap_or_else(|p| p.into_inner());
    if cache.len() >= MAX_CACHED_ROOTS && !cache.contains_key(&key) {
        if let Some(old) = cache.keys().next().cloned() {
            cache.remove(&old);
        }
    }
    cache.insert(key, updated);
    out
}

/// The providers whose skills dir we enumerate (see [`provider_root`]).
pub const PROVIDERS: [&str; 4] = ["claude", "codex", "agy", "muse"];

/// The provider's skills dir, only for a recognized provider: `~/.claude/skills`,
/// `$CODEX_HOME/skills` (default `~/.codex`), and `~/.gemini/skills` for agy —
/// where Otto installs agy skills. It used to read `~/.agy/skills`, a dir
/// nothing writes, so agy skills never showed up in the Skills Lab. Uses `$HOME` directly to avoid a `dirs` dependency, mirroring
/// [`crate::user_skills`].
pub fn provider_root(provider: &str) -> Option<PathBuf> {
    if !PROVIDERS.contains(&provider) {
        return None;
    }
    let home = std::env::var("HOME")
        .ok()
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)?;
    if provider == "codex" {
        let base = std::env::var("CODEX_HOME")
            .ok()
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".codex"));
        Some(base.join("skills"))
    } else if provider == "agy" {
        Some(home.join(".gemini").join("skills"))
    } else if provider == "muse" {
        // Where `muse skills install` puts a user skill. (Muse also reads
        // ~/.claude/skills and ~/.codex/skills, so Otto installs nothing
        // here — see `user_skills`.)
        let base = std::env::var("XDG_CONFIG_HOME")
            .ok()
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"));
        Some(base.join("muse").join("skills"))
    } else {
        Some(home.join(format!(".{provider}")).join("skills"))
    }
}

/// Absolute dir of a provider skill (need not exist); `None` for unsafe input.
pub fn skill_dir(provider: &str, name: &str) -> Option<PathBuf> {
    if !is_safe_segment(name) {
        return None;
    }
    Some(provider_root(provider)?.join(name))
}

/// Every provider skill across all providers, sorted by `(provider, name)`.
pub fn list() -> Vec<ProviderSkillInfo> {
    list_from(
        PROVIDERS
            .iter()
            .filter_map(|p| Some((*p, provider_root(p)?))),
    )
}

/// [`list`] over explicit `(provider, skills root)` pairs, using the per-root
/// `(dir_mtime, file_mtime)` cache so warm calls avoid `read_dir`, file reads,
/// frontmatter parsing, and SHA-256 hashing.
fn list_from<'a>(roots: impl Iterator<Item = (&'a str, PathBuf)>) -> Vec<ProviderSkillInfo> {
    let mut out = Vec::new();
    for (provider, root) in roots {
        out.extend(list_root_cached(provider, &root));
    }
    out.sort_by(|a, b| (a.provider.as_str(), a.name.as_str()).cmp(&(&b.provider, &b.name)));
    out
}

/// A provider skill's SKILL.md body + its file tree.
pub fn content(provider: &str, name: &str) -> Option<ProviderSkillContent> {
    let dir = skill_dir(provider, name)?;
    let body = std::fs::read_to_string(dir.join("SKILL.md")).ok()?;
    let mut files = Vec::new();
    collect_files(&dir, &dir, &mut files);
    files.sort_by(|a, b| a.path.cmp(&b.path));
    Some(ProviderSkillContent {
        provider: provider.to_string(),
        name: name.to_string(),
        category: {
            let c = parse_category(&body);
            if c.is_empty() {
                "provider".to_string()
            } else {
                c
            }
        },
        description: parse_description(&body),
        body,
        files,
    })
}

/// Read one file inside a provider skill (path-safe, symlink-safe, size-capped).
pub fn read_file(provider: &str, name: &str, rel: &str) -> Option<SkillFileContentResp> {
    let dir = skill_dir(provider, name)?;
    read_file_in(&dir, rel)
}

/// Inner bounded, symlink-rejecting file reader rooted at `dir`.
fn read_file_in(dir: &std::path::Path, rel: &str) -> Option<SkillFileContentResp> {
    use std::io::Read as _;

    let rel_path = safe_rel(rel)?;
    // Reject any symlink component along `rel` inside `dir` before opening.
    let mut cur = dir.to_path_buf();
    for comp in rel_path.components() {
        cur.push(comp);
        let meta = std::fs::symlink_metadata(&cur).ok()?;
        if meta.file_type().is_symlink() {
            return None;
        }
    }
    // Verify canonical confinement under canonical `dir` as belt-and-braces.
    let canon_dir = dir.canonicalize().ok()?;
    let target = otto_core::paths::confine_join(&canon_dir, rel)?;
    let canon_target = target.canonicalize().ok()?;
    if !canon_target.starts_with(&canon_dir) {
        return None;
    }
    let file = std::fs::File::open(&canon_target).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut buf = Vec::new();
    file.take((MAX_FILE_BYTES + 1) as u64)
        .read_to_end(&mut buf)
        .ok()?;
    buf.truncate(MAX_FILE_BYTES);
    Some(SkillFileContentResp {
        path: rel.to_string(),
        content: String::from_utf8_lossy(&buf).into_owned(),
        binary: is_binary(&buf),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_providers_resolve() {
        // Unknown providers never resolve (no fs access needed).
        assert!(provider_root("gemini").is_none());
        assert!(provider_root("../etc").is_none());
        assert!(skill_dir("gemini", "x").is_none());
        // Known providers resolve to a ".../skills" root.
        for p in PROVIDERS {
            if let Some(root) = provider_root(p) {
                assert!(root.ends_with("skills"), "{p} root should end in skills");
            }
        }
        // agy lives under ~/.gemini (where user_skills installs it).
        if let Some(root) = provider_root("agy") {
            assert!(root.ends_with(".gemini/skills"), "{root:?}");
        }
        if let Some(root) = provider_root("muse") {
            assert!(root.ends_with("muse/skills"), "{root:?}");
        }
    }

    #[test]
    fn list_carries_the_normalised_body_hash() {
        let tmp = tempfile::TempDir::new().unwrap();
        let skill = tmp.path().join("my-skill");
        std::fs::create_dir_all(&skill).unwrap();
        std::fs::write(
            skill.join("SKILL.md"),
            "---\r\ndescription: d  \r\n---\r\n# Body\r\n",
        )
        .unwrap();
        let listed = list_from([("claude", tmp.path().to_path_buf())].into_iter());
        assert_eq!(listed.len(), 1);
        // The same text as the library holds it (LF, no trailing space).
        assert_eq!(
            listed[0].body_hash,
            otto_core::text::skill_body_hash("---\ndescription: d\n---\n# Body\n")
        );
    }

    #[test]
    fn skill_dir_rejects_unsafe_names() {
        // A known provider + unsafe name never escapes the skills root.
        assert!(skill_dir("claude", "../evil").is_none());
        assert!(skill_dir("claude", "a/b").is_none());
        assert!(skill_dir("claude", "").is_none());
        // A safe name resolves under ~/.claude/skills.
        if let Some(dir) = skill_dir("claude", "my-skill") {
            assert!(dir.ends_with(".claude/skills/my-skill"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn read_file_rejects_symlink_escape() {
        let tmp = tempfile::TempDir::new().unwrap();
        let skill = tmp.path().join("my-skill");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(skill.join("nested")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();

        let secret = outside.join("secret.txt");
        std::fs::write(&secret, "top-secret").unwrap();
        std::fs::write(skill.join("SKILL.md"), "# ok").unwrap();

        // Direct file symlink escaping the skill dir.
        std::os::unix::fs::symlink(&secret, skill.join("escape.txt")).unwrap();
        // Directory symlink escaping the skill dir.
        std::os::unix::fs::symlink(&outside, skill.join("linked_dir")).unwrap();
        // Even an intra-skill symlink is rejected.
        std::os::unix::fs::symlink(skill.join("SKILL.md"), skill.join("alias.md")).unwrap();

        assert_eq!(read_file_in(&skill, "SKILL.md").unwrap().content, "# ok");
        assert!(read_file_in(&skill, "escape.txt").is_none());
        assert!(read_file_in(&skill, "linked_dir/secret.txt").is_none());
        assert!(read_file_in(&skill, "alias.md").is_none());
        assert!(read_file_in(&skill, "../outside/secret.txt").is_none());
    }

    #[test]
    fn read_file_bounds_read_to_max_file_bytes() {
        let tmp = tempfile::TempDir::new().unwrap();
        let skill = tmp.path().join("big-skill");
        std::fs::create_dir_all(&skill).unwrap();

        // Write more than MAX_FILE_BYTES and verify read_file_in caps at MAX_FILE_BYTES.
        let oversized = vec![b'a'; MAX_FILE_BYTES + 4096];
        std::fs::write(skill.join("big.txt"), &oversized).unwrap();

        let resp = read_file_in(&skill, "big.txt").expect("bounded read succeeds");
        assert_eq!(resp.path, "big.txt");
        assert_eq!(resp.content.len(), MAX_FILE_BYTES);
        assert!(!resp.binary);
    }

    #[test]
    fn list_cache_hits_when_unchanged_and_invalidates_on_edit_or_add() {
        let tmp = tempfile::TempDir::new().unwrap();
        let s1 = tmp.path().join("alpha");
        std::fs::create_dir_all(&s1).unwrap();
        std::fs::write(s1.join("SKILL.md"), "---\ndescription: v1\n---\n# Body 1\n").unwrap();

        let first = list_from([("claude", tmp.path().to_path_buf())].into_iter());
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].description, "v1");

        // Warm hit returns identical data.
        let second = list_from([("claude", tmp.path().to_path_buf())].into_iter());
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].body_hash, first[0].body_hash);

        // In-place edit (different length & mtime) invalidates the single entry.
        std::fs::write(
            s1.join("SKILL.md"),
            "---\ndescription: v2-updated\n---\n# Body 2 longer\n",
        )
        .unwrap();
        let edited = list_from([("claude", tmp.path().to_path_buf())].into_iter());
        assert_eq!(edited.len(), 1);
        assert_eq!(edited[0].description, "v2-updated");
        assert_ne!(edited[0].body_hash, first[0].body_hash);

        // Adding a second skill updates the cached root cleanly.
        let s2 = tmp.path().join("beta");
        std::fs::create_dir_all(&s2).unwrap();
        std::fs::write(s2.join("SKILL.md"), "---\ndescription: b\n---\n# B\n").unwrap();
        let added = list_from([("claude", tmp.path().to_path_buf())].into_iter());
        assert_eq!(added.len(), 2);
        assert_eq!(added[1].name, "beta");
    }
}
