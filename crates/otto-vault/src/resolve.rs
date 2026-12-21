//! Link-target resolution with Obsidian's "shortest path" semantics plus
//! OKF's `/`-bundle-absolute form:
//!
//! 1. `/abs/from/root.md` — vault-root-relative (leading `/`).
//! 2. `rel/to/src.md` or `../up.md` — relative to the linking note's folder.
//! 3. `root/relative.md` — relative to the vault root (Obsidian's canonical
//!    wikilink form is the full vault path without extension).
//! 4. `Basename` — unique basename anywhere in the vault (case-insensitive,
//!    `.md` optional). Ambiguous basenames do NOT resolve (surfaced as
//!    unresolved rather than silently picking one).

use std::borrow::Cow;
use std::collections::HashMap;

use crate::parse::{is_otto_uri_prefix, parse_otto_uri};
use crate::types::{OttoUri, OttoUriKind};

/// Resolution outcome for an `otto://...` cross-module or cross-vault URI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ResolvedOttoTarget {
    /// Resolves to a note/asset inside the current vault.
    LocalNote {
        path: String,
        fragment: Option<String>,
    },
    /// Valid cross-module or cross-vault `otto://` reference (Design Hall,
    /// Memory, Product Story, Canvas, or another Vault).
    External(OttoUri),
}

#[inline]
fn to_lower_cow(s: &str) -> Cow<'_, str> {
    if s.bytes().all(|b| b.is_ascii() && !b.is_ascii_uppercase()) {
        Cow::Borrowed(s)
    } else {
        Cow::Owned(s.to_lowercase())
    }
}

/// A snapshot of every addressable file in a vault (notes + attachments),
/// built once per scan / rename pass.
#[derive(Default, Clone)]
pub struct ResolveIndex {
    /// lowercased rel path → actual rel path
    by_path: HashMap<String, String>,
    /// lowercased basename (with extension) → actual rel paths
    by_basename: HashMap<String, Vec<String>>,
}

impl ResolveIndex {
    pub fn new(paths: impl IntoIterator<Item = String>) -> Self {
        let iter = paths.into_iter();
        let cap = iter.size_hint().0;
        let mut ix = Self {
            by_path: HashMap::with_capacity(cap),
            by_basename: HashMap::with_capacity(cap),
        };
        for p in iter {
            ix.insert_fresh(p);
        }
        ix
    }

    fn insert_fresh(&mut self, path: String) {
        let lower = path.to_lowercase();
        if self.by_path.contains_key(&lower) {
            self.insert(path);
            return;
        }
        if let Some(base) = lower.rsplit('/').next() {
            if let Some(v) = self.by_basename.get_mut(base) {
                v.push(path.clone());
            } else {
                self.by_basename
                    .insert(base.to_string(), vec![path.clone()]);
            }
        }
        self.by_path.insert(lower, path);
    }

    pub fn insert(&mut self, path: String) {
        self.remove(&path);
        let lower = path.to_lowercase();
        if let Some(base) = lower.rsplit('/').next() {
            if let Some(v) = self.by_basename.get_mut(base) {
                v.push(path.clone());
            } else {
                self.by_basename
                    .insert(base.to_string(), vec![path.clone()]);
            }
        }
        self.by_path.insert(lower, path);
    }

    pub fn remove(&mut self, path: &str) {
        let lower = path.to_lowercase();
        if let Some(base) = lower.rsplit('/').next() {
            if let Some(paths) = self.by_basename.get_mut(base) {
                paths.retain(|p| p != path);
                if paths.is_empty() {
                    self.by_basename.remove(base);
                }
            }
        }
        if self.by_path.get(&lower).is_some_and(|p| p == path) {
            self.by_path.remove(&lower);
            if let Some(base) = lower.rsplit('/').next() {
                let lower_is_ascii = lower.is_ascii();
                if let Some(other) = self.by_basename.get(base).into_iter().flatten().find(|p| {
                    if lower_is_ascii && p.is_ascii() {
                        p.eq_ignore_ascii_case(&lower)
                    } else {
                        p.to_lowercase() == lower
                    }
                }) {
                    self.by_path.insert(lower, other.clone());
                }
            }
        }
    }

    fn lookup_path_with_overlay(
        &self,
        extra: Option<(&str, &str, &str)>,
        rel: &str,
    ) -> Option<String> {
        let lower = to_lower_cow(rel);
        if let Some((extra_path, extra_lower, _)) = extra {
            if lower.as_ref() == extra_lower {
                return Some(extra_path.to_string());
            }
        }
        self.by_path.get(lower.as_ref()).cloned()
    }

    /// Unique-basename lookup with an optional overlaid path; ambiguous → None.
    fn lookup_basename_with_overlay(
        &self,
        extra: Option<(&str, &str, &str)>,
        base: &str,
    ) -> Option<String> {
        let lower = to_lower_cow(base);
        if let Some((extra_path, _, extra_base)) = extra {
            if lower.as_ref() == extra_base {
                return match self.by_basename.get(lower.as_ref()) {
                    None => Some(extra_path.to_string()),
                    Some(v) if v.is_empty() || (v.len() == 1 && v[0] == extra_path) => {
                        Some(extra_path.to_string())
                    }
                    Some(_) => None,
                };
            }
        }
        match self.by_basename.get(lower.as_ref()) {
            Some(v) if v.len() == 1 => Some(v[0].clone()),
            _ => None,
        }
    }

    /// Resolve `raw` as linked from `src_path` (a vault-relative note path).
    pub fn resolve(&self, src_path: &str, raw: &str) -> Option<String> {
        self.resolve_inner(None, None, src_path, raw)
    }

    /// Resolve `raw` knowing the current `vault_id`, so same-vault
    /// `otto://vault/<vault_id>/<path>` URIs resolve directly to `dst_path`.
    pub fn resolve_for_vault(&self, vault_id: i64, src_path: &str, raw: &str) -> Option<String> {
        self.resolve_inner(Some(vault_id), None, src_path, raw)
    }

    /// Resolve an `otto://` URI either to a local note in `current_vault_id`
    /// or to a validated external `OttoUri` (Memory, Design, Story, Canvas, or
    /// another Vault). Returns `None` for malformed URIs or broken local
    /// `otto://vault/...` paths.
    pub fn resolve_otto_uri(
        &self,
        src_path: &str,
        raw: &str,
        current_vault_id: Option<i64>,
    ) -> Option<ResolvedOttoTarget> {
        let uri = parse_otto_uri(raw)?;
        if uri.kind == OttoUriKind::Vault {
            let same_vault = match (uri.vault_id, current_vault_id) {
                (None, _) => true,
                (Some(target_vid), Some(cur_vid)) => target_vid == cur_vid,
                (Some(_), None) => false,
            };
            if same_vault {
                let rel = uri.path.as_deref()?;
                let resolved = self.resolve_inner(current_vault_id, None, src_path, rel)?;
                return Some(ResolvedOttoTarget::LocalNote {
                    path: resolved,
                    fragment: uri.fragment,
                });
            }
        }
        Some(ResolvedOttoTarget::External(uri))
    }

    /// Resolve `raw` as if `extra_path` had been inserted into `self`, without
    /// cloning the entire index.
    pub fn resolve_with_overlay(
        &self,
        extra_path: &str,
        src_path: &str,
        raw: &str,
    ) -> Option<String> {
        let extra_lower = to_lower_cow(extra_path);
        let extra_base = extra_lower
            .rsplit('/')
            .next()
            .unwrap_or(extra_lower.as_ref());
        self.resolve_inner(
            None,
            Some((extra_path, extra_lower.as_ref(), extra_base)),
            src_path,
            raw,
        )
    }

    /// Resolve `raw` for `vault_id` as if `extra_path` had been inserted.
    pub fn resolve_for_vault_with_overlay(
        &self,
        vault_id: i64,
        extra_path: &str,
        src_path: &str,
        raw: &str,
    ) -> Option<String> {
        let extra_lower = to_lower_cow(extra_path);
        let extra_base = extra_lower
            .rsplit('/')
            .next()
            .unwrap_or(extra_lower.as_ref());
        self.resolve_inner(
            Some(vault_id),
            Some((extra_path, extra_lower.as_ref(), extra_base)),
            src_path,
            raw,
        )
    }

    fn resolve_inner(
        &self,
        current_vault_id: Option<i64>,
        extra: Option<(&str, &str, &str)>,
        src_path: &str,
        raw: &str,
    ) -> Option<String> {
        let raw = raw.trim();
        if raw.is_empty() {
            return None;
        }
        let owned_vault_target: String;
        let raw = if is_otto_uri_prefix(raw) {
            let uri = parse_otto_uri(raw)?;
            if uri.kind != OttoUriKind::Vault {
                return None;
            }
            let same_vault = match (uri.vault_id, current_vault_id) {
                (None, _) => true,
                (Some(target_vid), Some(cur_vid)) => target_vid == cur_vid,
                (Some(_), None) => false,
            };
            if !same_vault {
                return None;
            }
            owned_vault_target = uri.path?;
            owned_vault_target.as_str()
        } else {
            raw
        };
        // A dot does not make an extension: `[[Release 1.2]]` names
        // `Release 1.2.md`. Only an explicit `.md` skips the implied suffix;
        // other dotted names try the exact file first (attachments), then
        // the note.
        let base = raw.rsplit('/').next().unwrap_or(raw);
        let with_md: String;
        let (candidates, count): ([&str; 2], usize) = if crate::scan::is_markdown_path(base) {
            ([raw, ""], 1)
        } else {
            with_md = format!("{raw}.md");
            if base.contains('.') {
                ([raw, with_md.as_str()], 2)
            } else {
                ([with_md.as_str(), raw], 2)
            }
        };
        let src_dir = src_path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");

        for &cand in &candidates[..count] {
            // 1) `/`-absolute → vault-root-relative.
            if let Some(stripped) = cand.strip_prefix('/') {
                if let Some(hit) = self.lookup_path_with_overlay(extra, stripped) {
                    return Some(hit);
                }
                continue;
            }
            // 2) Relative to the source note's folder (and dot-segment
            // normalization for root-level notes like `./services/auth.md`).
            let needs_norm = !src_dir.is_empty()
                || cand
                    .split('/')
                    .any(|s| s.is_empty() || s == "." || s == "..");
            if needs_norm {
                if let Some(joined) = join_normalize(src_dir, cand) {
                    if let Some(hit) = self.lookup_path_with_overlay(extra, &joined) {
                        return Some(hit);
                    }
                }
            }
            // 3) Vault-root-relative (Obsidian canonical wikilink).
            if let Some(hit) = self.lookup_path_with_overlay(extra, cand) {
                return Some(hit);
            }
            // 4) Unique basename anywhere.
            if !cand.contains('/') {
                if let Some(hit) = self.lookup_basename_with_overlay(extra, cand) {
                    return Some(hit);
                }
            }
        }
        None
    }

    /// Return all candidate paths matching an unqualified (or partial) wikilink
    /// basename when resolution is ambiguous (≥ 2 matches).
    pub fn ambiguous_candidates(&self, raw: &str) -> Vec<String> {
        let raw = raw.trim().split('#').next().unwrap_or("").trim();
        if raw.is_empty() || raw.contains('/') {
            return Vec::new();
        }
        let key = if crate::scan::is_markdown_path(raw) {
            raw.to_lowercase()
        } else {
            format!("{}.md", raw.to_lowercase())
        };
        let mut out = self.by_basename.get(&key).cloned().unwrap_or_default();
        if out.len() <= 1 && raw.contains('.') && !crate::scan::is_markdown_path(raw) {
            out = self
                .by_basename
                .get(&raw.to_lowercase())
                .cloned()
                .unwrap_or_default();
        }
        if out.len() <= 1 {
            return Vec::new();
        }
        out.sort();
        out.dedup();
        out
    }

    /// Rank ambiguous wikilink candidates by project affinity relative to
    /// `src_path` (OT-31.05): same folder > same project/service metadata >
    /// same top-level project folder + shared path prefix > shorter path.
    pub fn rank_ambiguous_candidates(
        &self,
        src_path: &str,
        raw: &str,
        note_projects: &HashMap<String, String>,
    ) -> Vec<crate::types::AmbiguousCandidate> {
        let candidates = self.ambiguous_candidates(raw);
        if candidates.len() < 2 {
            return Vec::new();
        }
        let src_dir = src_path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
        let src_top = src_path
            .split_once('/')
            .map(|(top, _)| top)
            .unwrap_or("")
            .to_lowercase();
        let src_project = note_projects
            .get(src_path)
            .map(|p| p.trim().to_lowercase())
            .filter(|p| !p.is_empty())
            .unwrap_or_else(|| src_top.clone());
        let src_segs: Vec<&str> = src_dir.split('/').filter(|s| !s.is_empty()).collect();

        let mut ranked: Vec<crate::types::AmbiguousCandidate> = candidates
            .into_iter()
            .map(|cand| {
                let cand_dir = cand.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
                let cand_top = cand
                    .split_once('/')
                    .map(|(top, _)| top)
                    .unwrap_or("")
                    .to_lowercase();
                let cand_project = note_projects
                    .get(&cand)
                    .map(|p| p.trim().to_string())
                    .filter(|p| !p.is_empty())
                    .unwrap_or_else(|| {
                        if cand_top.is_empty() {
                            "root".into()
                        } else {
                            cand.split_once('/')
                                .map(|(t, _)| t)
                                .unwrap_or("root")
                                .into()
                        }
                    });
                let cand_segs: Vec<&str> = cand_dir.split('/').filter(|s| !s.is_empty()).collect();
                let shared_prefix = src_segs
                    .iter()
                    .zip(cand_segs.iter())
                    .take_while(|(a, b)| a.eq_ignore_ascii_case(b))
                    .count();

                let mut score: i32 = 0;
                let mut reasons: Vec<String> = Vec::new();
                if !src_dir.is_empty() && cand_dir.eq_ignore_ascii_case(src_dir) {
                    score += 100;
                    reasons.push("same folder".into());
                }
                if !src_project.is_empty() && cand_project.to_lowercase() == src_project {
                    score += 75;
                    reasons.push(format!("same project ({cand_project})"));
                } else if !src_top.is_empty() && cand_top == src_top {
                    score += 60;
                    reasons.push(format!("same top-level folder ({cand_top})"));
                }
                if shared_prefix > 0 {
                    score += (shared_prefix as i32) * 15;
                    reasons.push(format!("{shared_prefix} shared folder level(s)"));
                }
                // Mild preference for shallower paths when all else is equal.
                score -= cand_segs.len() as i32;
                let stem = cand
                    .strip_suffix(".md")
                    .or_else(|| cand.strip_suffix(".MD"))
                    .unwrap_or(&cand);
                let base_label = raw.trim().strip_suffix(".md").unwrap_or(raw.trim());
                let qualified_wikilink = if !cand.contains('/') {
                    format!("[[/{stem}|{base_label}]]")
                } else if stem.eq_ignore_ascii_case(base_label) {
                    format!("[[{stem}]]")
                } else {
                    format!("[[{stem}|{base_label}]]")
                };
                crate::types::AmbiguousCandidate {
                    path: cand,
                    project: cand_project,
                    qualified_wikilink,
                    rank_score: score,
                    reason: if reasons.is_empty() {
                        "other project".into()
                    } else {
                        reasons.join(", ")
                    },
                }
            })
            .collect();
        ranked.sort_by(|a, b| {
            b.rank_score
                .cmp(&a.rank_score)
                .then_with(|| a.path.cmp(&b.path))
        });
        ranked
    }
}

/// Join `dir` + `rel`, normalizing `.` / `..` — returns None if it escapes the
/// vault root.
pub fn join_normalize(dir: &str, rel: &str) -> Option<String> {
    let mut parts: Vec<&str> = if dir.is_empty() {
        Vec::new()
    } else {
        dir.split('/').collect()
    };
    for seg in rel.split('/') {
        match seg {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            s => parts.push(s),
        }
    }
    Some(parts.join("/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ix() -> ResolveIndex {
        ResolveIndex::new(
            [
                "index.md",
                "services/auth-api.md",
                "services/orders-api.md",
                "tables/Customers.md",
                "notes/deep/Unique Note.md",
                "a/dup.md",
                "b/dup.md",
                "assets/img.png",
            ]
            .into_iter()
            .map(String::from),
        )
    }

    #[test]
    fn absolute_form() {
        assert_eq!(
            ix().resolve("services/auth-api.md", "/tables/customers.md"),
            Some("tables/Customers.md".into())
        );
    }

    #[test]
    fn relative_form() {
        assert_eq!(
            ix().resolve("services/auth-api.md", "orders-api.md"),
            Some("services/orders-api.md".into())
        );
        assert_eq!(
            ix().resolve("services/auth-api.md", "../tables/Customers.md"),
            Some("tables/Customers.md".into())
        );
        assert_eq!(
            ix().resolve("services/auth-api.md", "../../escape.md"),
            None
        );
    }

    #[test]
    fn root_relative_wikilink_without_ext() {
        assert_eq!(
            ix().resolve("index.md", "services/auth-api"),
            Some("services/auth-api.md".into())
        );
    }

    #[test]
    fn unique_basename_case_insensitive() {
        assert_eq!(
            ix().resolve("index.md", "unique note"),
            Some("notes/deep/Unique Note.md".into())
        );
        assert_eq!(
            ix().resolve("index.md", "customers"),
            Some("tables/Customers.md".into())
        );
    }

    #[test]
    fn ambiguous_basename_unresolved() {
        assert_eq!(ix().resolve("index.md", "dup"), None);
    }

    #[test]
    fn dotted_note_names_resolve() {
        let ix = ResolveIndex::new(
            ["releases/Release 1.2.md", "assets/v1.2.png"]
                .into_iter()
                .map(String::from),
        );
        assert_eq!(
            ix.resolve("index.md", "Release 1.2"),
            Some("releases/Release 1.2.md".into())
        );
        assert_eq!(
            ix.resolve("index.md", "releases/Release 1.2"),
            Some("releases/Release 1.2.md".into())
        );
        assert_eq!(
            ix.resolve("index.md", "v1.2.png"),
            Some("assets/v1.2.png".into())
        );
    }

    #[test]
    fn attachment_with_extension() {
        assert_eq!(
            ix().resolve("index.md", "img.png"),
            Some("assets/img.png".into())
        );
    }

    #[test]
    fn root_note_dot_segment_links_normalize() {
        assert_eq!(
            ix().resolve("index.md", "./services/auth-api.md"),
            Some("services/auth-api.md".into())
        );
        assert_eq!(
            ix().resolve("index.md", "./services/auth-api"),
            Some("services/auth-api.md".into())
        );
        assert_eq!(
            ix().resolve("index.md", "services/../tables/Customers.md"),
            Some("tables/Customers.md".into())
        );
        assert_eq!(ix().resolve("index.md", "../services/auth-api.md"), None);
    }

    #[test]
    fn perf_guard_resolve_avoids_redundant_allocations_and_handles_bulk_links() {
        let paths: Vec<String> = (0..500)
            .map(|i| format!("dir{}/note_{i}.md", i % 20))
            .collect();
        let ix = ResolveIndex::new(paths);
        let t0 = std::time::Instant::now();
        let mut hits = 0usize;
        for i in 0..5_000 {
            let target = format!("dir{}/note_{}.md", i % 20, i % 500);
            if ix.resolve("index.md", &target).is_some() {
                hits += 1;
            }
        }
        assert_eq!(hits, 5_000);
        assert!(
            t0.elapsed() < std::time::Duration::from_millis(500),
            "5k resolves took {:?}",
            t0.elapsed()
        );
    }

    #[test]
    fn otto_uri_resolution_handles_local_vault_and_external_sources() {
        let index = ix();
        // Same-vault without explicit vault id resolves directly to the local note.
        assert_eq!(
            index.resolve("index.md", "otto://vault/services/auth-api.md"),
            Some("services/auth-api.md".into())
        );
        // Same-vault with matching vault id resolves via resolve_for_vault & resolve_otto_uri.
        assert_eq!(
            index.resolve_for_vault(5, "index.md", "otto://vault/5/services/auth-api.md"),
            Some("services/auth-api.md".into())
        );
        assert_eq!(
            index.resolve_otto_uri(
                "index.md",
                "otto://vault/5/services/auth-api.md#Tokens",
                Some(5)
            ),
            Some(ResolvedOttoTarget::LocalNote {
                path: "services/auth-api.md".into(),
                fragment: Some("Tokens".into()),
            })
        );
        // Cross-vault URI stays external rather than resolving into this vault.
        assert_eq!(
            index.resolve_for_vault(5, "index.md", "otto://vault/9/services/auth-api.md"),
            None
        );
        assert!(matches!(
            index.resolve_otto_uri("index.md", "otto://vault/9/services/auth-api.md", Some(5)),
            Some(ResolvedOttoTarget::External(u)) if u.kind == OttoUriKind::Vault && u.vault_id == Some(9)
        ));
        // Memory and Design URIs resolve as valid external targets.
        assert!(matches!(
            index.resolve_otto_uri("index.md", "otto://memory/mem-42", Some(5)),
            Some(ResolvedOttoTarget::External(u)) if u.kind == OttoUriKind::Memory && u.id == "mem-42"
        ));
        assert!(matches!(
            index.resolve_otto_uri("index.md", "otto://design/art-7@approved#hero", Some(5)),
            Some(ResolvedOttoTarget::External(u))
                if u.kind == OttoUriKind::Design && u.selector.as_deref() == Some("approved")
        ));
        // Broken local vault target returns None.
        assert_eq!(
            index.resolve_otto_uri("index.md", "otto://vault/5/missing.md", Some(5)),
            None
        );
        // Malformed design selector returns None.
        assert_eq!(
            index.resolve_otto_uri("index.md", "otto://design/art-7@bogus", Some(5)),
            None
        );
    }
}
