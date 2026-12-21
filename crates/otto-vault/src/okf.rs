//! OKF (Open Knowledge Format) v0.1/v0.2 conformance — the deterministic checker
//! ("never eyeball conformance") plus per-directory `index.md` generation.
//!
//! Rules follow the public validator taxonomy over SPEC.md §9:
//!   E1 no/unparseable frontmatter · E2 missing/empty `type` · E3 reserved-file
//!   structure (index.md frontmatter — only the bundle-root index may carry
//!   one, and only `okf_version`; log.md frontmatter) · W1 missing title or
//!   description · W2 broken internal link · W3 no content-change timestamp · W4 directory
//!   without index.md · W5 log `##` headings not ISO `YYYY-MM-DD`.
//! Warnings never fail a bundle (permissive consumption is intentional).

use sha2::{Digest, Sha256};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use otto_core::{Error, Result};

use crate::engine::VaultEngine;
use crate::parse::{
    extract_note_paragraphs, is_otto_uri_prefix, parse_okf_sources, parse_okf_verifications,
    parse_otto_uri,
};
use crate::types::{
    Heading, ImpactReport, ImpactedClaim, ImpactedDoc, OkfFinding, OkfReport, OkfSourceClaim,
    OttoUriKind,
};

fn is_iso_date(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 10
        && b[4] == b'-'
        && b[7] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| matches!(i, 4 | 7) || c.is_ascii_digit())
}

/// Optional families remain advisory: malformed metadata never makes otherwise
/// valid knowledge unreadable. Trust declarations are not authenticated proofs.
fn optional_metadata_warnings(fm: &serde_json::Value) -> Vec<String> {
    let mut warnings = Vec::new();
    let nonempty = |v: Option<&serde_json::Value>| {
        v.and_then(|v| v.as_str())
            .is_some_and(|s| !s.trim().is_empty())
    };
    let datetime = |v: Option<&serde_json::Value>| {
        v.and_then(|v| v.as_str())
            .is_some_and(|s| chrono::DateTime::parse_from_rfc3339(s).is_ok())
    };
    if let Some(generated) = fm.get("generated") {
        if !nonempty(generated.get("by")) || !datetime(generated.get("at")) {
            warnings.push(
                "`generated` should carry nonempty `by` and an offset-bearing ISO datetime `at`"
                    .into(),
            );
        }
    }
    if let Some(verified) = fm.get("verified") {
        let events: Vec<&serde_json::Value> = match verified {
            serde_json::Value::Array(events) => events.iter().collect(),
            serde_json::Value::Object(_) => vec![verified],
            _ => vec![],
        };
        if (!verified.is_array() && !verified.is_object())
            || events
                .iter()
                .any(|event| !nonempty(event.get("by")) || !datetime(event.get("at")))
        {
            warnings.push(
                "`verified` should be a {by, at} mapping or list of verification mappings".into(),
            );
        }
    }
    if let Some(sources) = fm.get("sources") {
        if sources
            .as_array()
            .is_none_or(|entries| entries.iter().any(|entry| !nonempty(entry.get("resource"))))
        {
            warnings.push("`sources` should be a list of mappings with a nonempty `resource` (path, URI or scope descriptor)".into());
        } else if let Some(entries) = sources.as_array() {
            for entry in entries {
                if let Some(res) = entry.get("resource").and_then(|v| v.as_str()) {
                    if is_otto_uri_prefix(res) && parse_otto_uri(res).is_none() {
                        warnings.push(format!("`sources` contains malformed otto:// URI `{res}`"));
                    }
                }
            }
        }
    }
    if let Some(status) = fm.get("status") {
        if !matches!(status.as_str(), Some("draft" | "stable" | "deprecated")) {
            warnings.push(
                "recommended lifecycle `status` values are draft, stable or deprecated".into(),
            );
        }
    }
    if fm.get("stale_after").is_some() && !datetime(fm.get("stale_after")) {
        warnings.push("`stale_after` should be an absolute ISO datetime with a UTC offset".into());
    }
    warnings
}

impl VaultEngine {
    pub async fn okf_validate(self: &Arc<Self>, ws: &str, id: i64) -> Result<OkfReport> {
        self.get_scoped(ws, id).await?;
        self.ensure_fresh(id);
        let mut errors: Vec<OkfFinding> = Vec::new();
        let mut warnings: Vec<OkfFinding> = Vec::new();
        let mut dirs_with_notes: BTreeSet<String> = BTreeSet::new();
        let mut dirs_with_index: BTreeSet<String> = BTreeSet::new();

        const OKF_BATCH: i64 = 500;
        let mut after = String::new();
        let mut checked_notes: i64 = 0;
        loop {
            let rows = self.store().okf_rows_batch(id, &after, OKF_BATCH).await?;
            let Some(last) = rows.last() else {
                break;
            };
            after = last.path.clone();
            let batch_len = rows.len() as i64;
            checked_notes += batch_len;
            let full_batch = batch_len == OKF_BATCH;
            let (b_err, b_warn, b_notes_dirs, b_index_dirs) = tokio::task::spawn_blocking(move || {
                let mut b_err = Vec::new();
                let mut b_warn = Vec::new();
                let mut b_notes_dirs = BTreeSet::new();
                let mut b_index_dirs = BTreeSet::new();
                for r in &rows {
                    let dir = r
                        .path
                        .rsplit_once('/')
                        .map(|(d, _)| d.to_string())
                        .unwrap_or_default();
                    let base = r.path.rsplit('/').next().unwrap_or(&r.path);

                    if r.reserved {
                        if base.eq_ignore_ascii_case("index.md") {
                            b_index_dirs.insert(dir);
                            if r.has_frontmatter {
                                let root_index = !r.path.contains('/');
                                let only_okf_version = root_index
                                    && !r.parse_error
                                    && serde_json::from_str::<serde_json::Value>(
                                        &r.frontmatter_json,
                                    )
                                    .ok()
                                    .and_then(|v| {
                                        v.as_object()
                                            .map(|o| o.keys().all(|k| k == "okf_version"))
                                    })
                                    .unwrap_or(false);
                                if !root_index || !only_okf_version || r.parse_error {
                                    b_err.push(OkfFinding {
                                        rule: "E3".into(),
                                        path: r.path.clone(),
                                        message: if root_index {
                                            "root index.md frontmatter may only carry okf_version"
                                                .into()
                                        } else {
                                            "index.md must not have frontmatter".into()
                                        },
                                    });
                                }
                            }
                        } else {
                            // log.md
                            if r.has_frontmatter {
                                b_err.push(OkfFinding {
                                    rule: "E3".into(),
                                    path: r.path.clone(),
                                    message: "log.md must not have frontmatter".into(),
                                });
                            }
                            let headings: Vec<Heading> =
                                serde_json::from_str(&r.headings_json).unwrap_or_default();
                            for h in headings.iter().filter(|h| h.level == 2) {
                                if !is_iso_date(h.text.trim()) {
                                    b_warn.push(OkfFinding {
                                        rule: "W5".into(),
                                        path: r.path.clone(),
                                        message: format!(
                                            "log heading `## {}` is not an ISO date (YYYY-MM-DD)",
                                            h.text.trim()
                                        ),
                                    });
                                }
                            }
                        }
                        continue;
                    }

                    b_notes_dirs.insert(dir);
                    // E1 — parseable YAML frontmatter mapping is REQUIRED on concepts.
                    if !r.has_frontmatter || r.parse_error {
                        b_err.push(OkfFinding {
                            rule: "E1".into(),
                            path: r.path.clone(),
                            message: if r.has_frontmatter {
                                "frontmatter is not parseable YAML".into()
                            } else {
                                "missing YAML frontmatter block".into()
                            },
                        });
                        continue; // E2/W* are noise on a file that already fails E1
                    }
                    // E2 — non-empty `type`.
                    if r.okf_type
                        .as_deref()
                        .map(str::trim)
                        .unwrap_or("")
                        .is_empty()
                    {
                        b_err.push(OkfFinding {
                            rule: "E2".into(),
                            path: r.path.clone(),
                            message: "missing required frontmatter field `type`".into(),
                        });
                    }
                    // W1 — recommended title/description (never `resource`).
                    let fm: serde_json::Value =
                        serde_json::from_str(&r.frontmatter_json).unwrap_or(serde_json::Value::Null);
                    let has = |k: &str| {
                        fm.get(k)
                            .and_then(|v| v.as_str())
                            .map(|s| !s.trim().is_empty())
                            .unwrap_or(false)
                    };
                    if !has("title") || !has("description") {
                        b_warn.push(OkfFinding {
                            rule: "W1".into(),
                            path: r.path.clone(),
                            message: "missing recommended `title` and/or `description`".into(),
                        });
                    }
                    // v0.2 generated.at takes precedence; timestamp is a v0.1 fallback.
                    let changed_at = if fm.get("generated").is_some() {
                        fm.get("generated").and_then(|v| v.get("at"))
                    } else {
                        fm.get("timestamp")
                    };
                    if changed_at
                        .and_then(serde_json::Value::as_str)
                        .is_none_or(|s| s.trim().is_empty())
                    {
                        b_warn.push(OkfFinding {
                            rule: "W3".into(),
                            path: r.path.clone(),
                            message:
                                "missing `generated.at` (or legacy `timestamp`) for the last content change"
                                    .into(),
                        });
                    }
                    for message in optional_metadata_warnings(&fm) {
                        b_warn.push(OkfFinding {
                            rule: "W6".into(),
                            path: r.path.clone(),
                            message,
                        });
                    }
                }
                (b_err, b_warn, b_notes_dirs, b_index_dirs)
            })
            .await
            .map_err(|e| Error::Internal(format!("OKF validation task: {e}")))?;
            errors.extend(b_err);
            warnings.extend(b_warn);
            dirs_with_notes.extend(b_notes_dirs);
            dirs_with_index.extend(b_index_dirs);
            if !full_batch {
                break;
            }
        }

        // W2 — broken internal links (permitted, worth noting).
        // Valid cross-module `otto://` URIs (design, memory, story, canvas, or
        // another vault) are not broken local links; malformed `otto://` URIs
        // and dangling same-vault `otto://vault/...` URIs still surface as W2.
        for (src, raw) in self.store().all_ghost_edges(id).await? {
            if is_otto_uri_prefix(&raw) {
                match parse_otto_uri(&raw) {
                    Some(uri)
                        if uri.kind != OttoUriKind::Vault
                            || uri.vault_id.is_some_and(|vid| vid != id) =>
                    {
                        continue;
                    }
                    Some(_) => {
                        warnings.push(OkfFinding {
                            rule: "W2".into(),
                            path: src,
                            message: format!("broken otto://vault link → `{raw}`"),
                        });
                    }
                    None => {
                        warnings.push(OkfFinding {
                            rule: "W2".into(),
                            path: src,
                            message: format!("malformed otto:// URI → `{raw}`"),
                        });
                    }
                }
                continue;
            }
            warnings.push(OkfFinding {
                rule: "W2".into(),
                path: src,
                message: format!("broken link → `{raw}` (may be not-yet-written knowledge)"),
            });
        }

        // W4 — every directory holding concepts should have an index.md.
        for d in &dirs_with_notes {
            if !dirs_with_index.contains(d) {
                warnings.push(OkfFinding {
                    rule: "W4".into(),
                    path: if d.is_empty() { "/".into() } else { d.clone() },
                    message: "directory has no index.md (progressive disclosure)".into(),
                });
            }
        }

        Ok(OkfReport {
            conformant: errors.is_empty(),
            errors,
            warnings,
            checked_notes,
        })
    }

    /// Regenerate `index.md` in every directory that contains concepts:
    /// heading-grouped bullet lists carrying each concept's one-sentence
    /// frontmatter description (SPEC §6). Root index keeps `okf_version`.
    /// Returns the number of index files written.
    pub async fn okf_indexes(self: &Arc<Self>, ws: &str, id: i64) -> Result<usize> {
        let v = self.get_scoped(ws, id).await?;
        // Load all non-reserved concepts ONCE (ordered by path) and partition
        // them by directory + parent→child dir map in O(N + D) instead of
        // issuing N+1 `dir_notes` queries and O(D²) directory scans.
        let concepts = self.store().all_concept_notes(id).await?;
        // Existing bundles keep their declared version, including future ones.
        // Regenerating an index is not consent to migrate or downgrade a bundle.
        let root = tokio::fs::read_to_string(std::path::Path::new(&v.root_path).join("index.md"))
            .await
            .ok();
        let version = root
            .as_deref()
            .map(crate::parse::parse_note)
            .and_then(|n| n.frontmatter.get("okf_version").cloned())
            .filter(|v| v.is_string() || v.is_number())
            .unwrap_or_else(|| serde_json::json!("0.2"));
        let mut notes_by_dir: HashMap<String, Vec<(String, String, Option<String>)>> =
            HashMap::new();
        let mut dirs: BTreeSet<String> = BTreeSet::new();
        for (p, title, desc) in concepts {
            let dir = p
                .rsplit_once('/')
                .map(|(d, _)| d.to_string())
                .unwrap_or_default();
            dirs.insert(dir.clone());
            notes_by_dir.entry(dir).or_default().push((p, title, desc));
        }
        // Parent dirs of concept dirs also get an index (subdirectory bullets).
        let mut all_dirs: BTreeSet<String> = BTreeSet::new();
        for d in &dirs {
            all_dirs.insert(String::new());
            let mut cur = String::new();
            for seg in d.split('/').filter(|s| !s.is_empty()) {
                cur = if cur.is_empty() {
                    seg.to_string()
                } else {
                    format!("{cur}/{seg}")
                };
                all_dirs.insert(cur.clone());
            }
        }
        let mut subdirs_by_dir: HashMap<&str, BTreeSet<&str>> =
            HashMap::with_capacity(all_dirs.len());
        for d in &all_dirs {
            if d.is_empty() {
                continue;
            }
            let parent = d.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
            subdirs_by_dir.entry(parent).or_default().insert(d.as_str());
        }

        let empty_notes: Vec<(String, String, Option<String>)> = Vec::new();
        let empty_dirs: BTreeSet<&str> = BTreeSet::new();
        let mut written = 0usize;
        for dir in &all_dirs {
            let rel = if dir.is_empty() {
                "index.md".to_string()
            } else {
                format!("{dir}/index.md")
            };
            // Capture the before-image before building the replacement. Normal
            // writes below compare this hash and retain a recoverable revision.
            // A generated index must not bypass the writer's durability seam.
            Self::abs_guarded(&v.root_path, &rel)?;
            let (parent, name) = Self::text_parent(&v.root_path, &rel)?;
            let before = Self::text_file_bytes(&parent, &name).await?;
            let expected = before
                .as_deref()
                .map(|b| hex::encode(Sha256::digest(b)))
                .unwrap_or_default();
            let child_notes = notes_by_dir.get(dir).unwrap_or(&empty_notes);
            let child_dirs = subdirs_by_dir.get(dir.as_str()).unwrap_or(&empty_dirs);
            if child_notes.is_empty() && child_dirs.is_empty() {
                continue;
            }
            use std::fmt::Write as _;
            let mut md = String::with_capacity(64 + child_notes.len() * 80 + child_dirs.len() * 48);
            let is_root = dir.is_empty();
            if is_root {
                let _ = write!(md, "---\nokf_version: {version}\n---\n\n");
            }
            let dir_title = if is_root {
                v.name.as_str()
            } else {
                dir.rsplit('/').next().unwrap_or(dir)
            };
            let _ = writeln!(md, "# {dir_title}");
            if !child_notes.is_empty() {
                md.push('\n');
                for (p, title, desc) in child_notes {
                    let fname = p.rsplit('/').next().unwrap_or(p);
                    let d = desc.as_deref().unwrap_or("");
                    let _ = write!(
                        md,
                        "* [{title}]({})",
                        crate::parse::percent_encode_spaces(fname)
                    );
                    if !d.is_empty() {
                        md.push_str(" - ");
                        md.push_str(d);
                    }
                    md.push('\n');
                }
            }
            if !child_dirs.is_empty() {
                md.push_str("\n# Subdirectories\n\n");
                for d in child_dirs {
                    let name = d.rsplit('/').next().unwrap_or(d);
                    let _ = writeln!(md, "* [{name}]({name}/index.md)");
                }
            }
            if before.as_deref() == Some(md.as_bytes()) {
                continue;
            }
            #[cfg(test)]
            {
                let pause = self.okf_pause.lock().unwrap().take();
                if let Some((started, resume)) = pause {
                    let _ = started.send(());
                    let _ = resume.await;
                }
            }
            self.write_note(ws, id, &rel, &md, Some(&expected)).await?;
            written += 1;
        }
        Ok(written)
    }

    /// OT-31.01: map changed repository file paths to the exact Vault notes
    /// and specific documentation paragraphs/claims requiring review, leaving
    /// unrelated verified examples current.
    pub async fn impacted_docs_for_paths(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        changed_paths: &[String],
    ) -> Result<ImpactReport> {
        self.impacted_docs_for_changes(ws, id, changed_paths, &[])
            .await
    }

    /// Like [`Self::impacted_docs_for_paths`], with optional endpoint/symbol
    /// hints (e.g. `GET /api/orders`, `OrderResponse`) to narrow paragraph
    /// attribution inside multi-section documentation notes.
    pub async fn impacted_docs_for_changes(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        changed_paths: &[String],
        changed_symbols: &[String],
    ) -> Result<ImpactReport> {
        let v = self.get_scoped(ws, id).await?;
        self.ensure_fresh(id);

        let norm_paths: Vec<String> = changed_paths
            .iter()
            .map(|p| normalize_repo_path(p))
            .filter(|p| !p.is_empty())
            .collect();
        let norm_symbols: Vec<String> = changed_symbols
            .iter()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();

        if norm_paths.is_empty() && norm_symbols.is_empty() {
            return Ok(ImpactReport {
                changed_paths: norm_paths,
                changed_symbols: norm_symbols,
                checked_notes: 0,
                impacted_docs: Vec::new(),
                unaffected_verified_notes: 0,
            });
        }

        // Pre-seed candidate note paths that mention changed file stems or
        // symbols in their body (catches inline `<!-- source: ... -->` or
        // backtick references even when frontmatter `sources[]` omits them).
        let mut body_candidates: BTreeSet<String> = BTreeSet::new();
        if self.fts_ready().await {
            let mut terms: Vec<String> = Vec::new();
            for p in &norm_paths {
                if let Some(base) = p.rsplit('/').next() {
                    let stem = base.split('.').next().unwrap_or(base);
                    if stem.len() >= 3 {
                        terms.push(stem.to_string());
                    }
                }
            }
            for sym in &norm_symbols {
                if sym.len() >= 3 {
                    terms.push(sym.clone());
                }
            }
            for term in terms.into_iter().take(12) {
                let expr = crate::engine::fts_expr(&term);
                if expr.is_empty() {
                    continue;
                }
                if let Ok(hits) = self
                    .store()
                    .search_filtered(
                        id,
                        crate::store::SearchMode::Fts(&expr),
                        &crate::store::SearchFilters::default(),
                        200,
                    )
                    .await
                {
                    for (path, _, _, _, _) in hits {
                        body_candidates.insert(path);
                    }
                }
            }
        }

        const BATCH: i64 = 500;
        let mut after = String::new();
        let mut checked_notes = 0usize;
        let mut unaffected_verified_notes = 0usize;
        let mut impacted_docs: Vec<ImpactedDoc> = Vec::new();

        loop {
            let rows = self.store().okf_claim_rows_batch(id, &after, BATCH).await?;
            let Some(last) = rows.last() else {
                break;
            };
            after = last.path.clone();
            let full_batch = rows.len() as i64 == BATCH;

            for row in rows {
                if row.reserved {
                    continue;
                }
                checked_notes += 1;
                let fm: serde_json::Value =
                    serde_json::from_str(&row.frontmatter_json).unwrap_or(serde_json::Value::Null);
                let sources = parse_okf_sources(&fm);
                let verified = parse_okf_verifications(&fm);

                let fm_matches = sources.iter().any(|src| {
                    norm_paths
                        .iter()
                        .any(|cp| source_matches_changed_path(&src.resource, cp))
                });
                let candidate = fm_matches || body_candidates.contains(&row.path);
                if !candidate {
                    if !verified.is_empty() {
                        unaffected_verified_notes += 1;
                    }
                    continue;
                }

                let raw = match crate::search_index::read_body(&v.root_path, &row.path) {
                    Some(raw) => raw,
                    None => continue,
                };
                if let Some(doc) = trace_note_impact(
                    &row.path,
                    &row.title,
                    row.okf_type.as_deref(),
                    &raw,
                    &fm,
                    &norm_paths,
                    &norm_symbols,
                ) {
                    impacted_docs.push(doc);
                } else if !verified.is_empty() {
                    unaffected_verified_notes += 1;
                }
            }

            if !full_batch {
                break;
            }
        }

        impacted_docs.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(ImpactReport {
            changed_paths: norm_paths,
            changed_symbols: norm_symbols,
            checked_notes,
            impacted_docs,
            unaffected_verified_notes,
        })
    }
}

/// Normalize a repository file path or source resource descriptor for matching.
pub fn normalize_repo_path(raw: &str) -> String {
    let mut s = raw.trim().replace('\\', "/");
    for prefix in ["file://", "repo://", "repo:"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.to_string();
        }
    }
    if let Some((head, _)) = s.split_once('#') {
        s = head.to_string();
    }
    // Strip trailing `:line` / `:line-line` suffix (e.g. `src/orders.rs:42`).
    if let Some((head, tail)) = s.rsplit_once(':') {
        if !head.is_empty()
            && !tail.is_empty()
            && tail.bytes().all(|b| b.is_ascii_digit() || b == b'-')
        {
            s = head.to_string();
        }
    }
    while let Some(rest) = s.strip_prefix("./") {
        s = rest.to_string();
    }
    while let Some(rest) = s.strip_prefix('/') {
        s = rest.to_string();
    }
    s.trim().to_string()
}

fn glob_match(pattern: &str, text: &str) -> bool {
    let p: Vec<&str> = pattern.split('/').filter(|s| !s.is_empty()).collect();
    let t: Vec<&str> = text.split('/').filter(|s| !s.is_empty()).collect();
    fn seg_match(pat: &str, seg: &str) -> bool {
        let pb = pat.as_bytes();
        let sb = seg.as_bytes();
        let (mut pi, mut si) = (0usize, 0usize);
        let (mut star_p, mut star_s) = (None, 0usize);
        while si < sb.len() {
            if pi < pb.len() && (pb[pi] == b'?' || pb[pi] == sb[si]) {
                pi += 1;
                si += 1;
            } else if pi < pb.len() && pb[pi] == b'*' {
                star_p = Some(pi);
                pi += 1;
                star_s = si;
            } else if let Some(sp) = star_p {
                pi = sp + 1;
                star_s += 1;
                si = star_s;
            } else {
                return false;
            }
        }
        while pi < pb.len() && pb[pi] == b'*' {
            pi += 1;
        }
        pi == pb.len()
    }
    fn rec(p: &[&str], t: &[&str]) -> bool {
        match (p.first(), t.first()) {
            (None, None) => true,
            (Some(&"**"), _) => rec(&p[1..], t) || (!t.is_empty() && rec(p, &t[1..])),
            (Some(pat), Some(seg)) => seg_match(pat, seg) && rec(&p[1..], &t[1..]),
            _ => false,
        }
    }
    rec(&p, &t)
}

/// True when an OKF `sources[].resource` descriptor covers `changed_path`.
pub fn source_matches_changed_path(resource: &str, changed_path: &str) -> bool {
    if resource.trim().starts_with("http://")
        || resource.trim().starts_with("https://")
        || is_otto_uri_prefix(resource)
    {
        return false;
    }
    let res = normalize_repo_path(resource);
    let ch = normalize_repo_path(changed_path);
    if res.is_empty() || ch.is_empty() {
        return false;
    }
    if res == ch {
        return true;
    }
    if (res.contains('*') || res.contains('?')) && glob_match(&res, &ch) {
        return true;
    }
    let dir = res.trim_end_matches('/');
    if !dir.is_empty() && ch.starts_with(dir) && ch.as_bytes().get(dir.len()) == Some(&b'/') {
        return true;
    }
    // Path-boundary suffix match (e.g. `routes/orders.rs` matches
    // `crates/otto-server/src/routes/orders.rs`, never `preorders.rs`).
    if (res.contains('/') || res.contains('.'))
        && ch.ends_with(&res)
        && ch.len() > res.len()
        && ch.as_bytes()[ch.len() - res.len() - 1] == b'/'
    {
        return true;
    }
    false
}

fn resource_anchor(resource: &str) -> Option<&str> {
    resource
        .split_once('#')
        .map(|(_, a)| a.trim())
        .filter(|a| !a.is_empty() && !a.starts_with('L'))
}

fn heading_matches(heading: Option<&str>, target: &str) -> bool {
    let Some(h) = heading else {
        return false;
    };
    let h_norm = h.trim().to_ascii_lowercase();
    let t_norm = target.trim().trim_start_matches('#').to_ascii_lowercase();
    if h_norm == t_norm {
        return true;
    }
    let slug = |s: &str| {
        s.chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect::<String>()
            .trim_matches('-')
            .to_string()
    };
    !t_norm.is_empty() && slug(&h_norm) == slug(&t_norm)
}

fn summarize_excerpt(text: &str) -> String {
    let compact: String = text
        .lines()
        .filter(|l| !l.trim_start().starts_with("<!--") && !l.trim_start().starts_with("%%"))
        .collect::<Vec<_>>()
        .join(" ");
    let trimmed = compact.split_whitespace().collect::<Vec<_>>().join(" ");
    if trimmed.chars().count() <= 180 {
        trimmed
    } else {
        let mut s: String = trimmed.chars().take(179).collect();
        s.push('…');
        s
    }
}

/// Trace changed repository paths/symbols down to the specific affected
/// paragraphs inside one Vault note, leaving unrelated verified sections and
/// examples marked unaffected/current.
pub fn trace_note_impact(
    path: &str,
    title: &str,
    okf_type: Option<&str>,
    raw_note: &str,
    fm: &serde_json::Value,
    changed_paths: &[String],
    changed_symbols: &[String],
) -> Option<ImpactedDoc> {
    let sources = parse_okf_sources(fm);
    let verified = parse_okf_verifications(fm);
    let paragraphs = extract_note_paragraphs(raw_note);

    let mut matched_paths_set: BTreeSet<String> = BTreeSet::new();
    let mut matched_sources: Vec<OkfSourceClaim> = Vec::new();
    let mut matched_section_scopes: Vec<(String, Vec<String>, String)> = Vec::new();
    let mut note_wide_sources: Vec<(String, Vec<String>)> = Vec::new();

    for src in &sources {
        let hits: Vec<String> = changed_paths
            .iter()
            .filter(|cp| source_matches_changed_path(&src.resource, cp))
            .cloned()
            .collect();
        if hits.is_empty() {
            continue;
        }
        for h in &hits {
            matched_paths_set.insert(h.clone());
        }
        matched_sources.push(src.clone());
        if let Some(sec) = src
            .section
            .as_deref()
            .or_else(|| resource_anchor(&src.resource))
        {
            matched_section_scopes.push((sec.to_string(), hits, src.resource.clone()));
        } else {
            note_wide_sources.push((src.resource.clone(), hits));
        }
    }

    // Track sections explicitly backed by OTHER (unchanged) sources so they
    // stay unaffected even when another section of the same note changes.
    let unrelated_sections: Vec<String> = sources
        .iter()
        .filter(|src| {
            !changed_paths
                .iter()
                .any(|cp| source_matches_changed_path(&src.resource, cp))
        })
        .filter_map(|src| {
            src.section
                .clone()
                .or_else(|| resource_anchor(&src.resource).map(str::to_string))
        })
        .collect();

    let mut affected_claims: Vec<ImpactedClaim> = Vec::new();
    let mut affected_indices: BTreeSet<usize> = BTreeSet::new();

    // Pass 1: Direct paragraph-level attribution (section-scoped frontmatter
    // source, inline paragraph source citation, or explicit symbol mention).
    for p in &paragraphs {
        let mut p_paths: BTreeSet<String> = BTreeSet::new();
        let mut p_sources: BTreeSet<String> = BTreeSet::new();
        let mut reasons: Vec<&'static str> = Vec::new();

        for (sec, hits, res) in &matched_section_scopes {
            if heading_matches(p.heading.as_deref(), sec) {
                for h in hits {
                    p_paths.insert(h.clone());
                }
                p_sources.insert(res.clone());
                if !reasons.contains(&"section-scoped source match") {
                    reasons.push("section-scoped source match");
                }
            }
        }

        for r in &p.source_refs {
            for cp in changed_paths {
                if source_matches_changed_path(r, cp) {
                    p_paths.insert(cp.clone());
                    matched_paths_set.insert(cp.clone());
                    p_sources.insert(r.clone());
                    if !reasons.contains(&"paragraph source reference") {
                        reasons.push("paragraph source reference");
                    }
                }
            }
        }

        if !changed_symbols.is_empty() {
            let p_lower = p.text.to_ascii_lowercase();
            let h_lower = p.heading.as_deref().unwrap_or("").to_ascii_lowercase();
            for sym in changed_symbols {
                let sl = sym.to_ascii_lowercase();
                if p_lower.contains(&sl) || h_lower.contains(&sl) {
                    for (_, hits) in &note_wide_sources {
                        for h in hits {
                            p_paths.insert(h.clone());
                        }
                    }
                    for cp in changed_paths {
                        if p_paths.is_empty() {
                            p_paths.insert(cp.clone());
                        }
                    }
                    p_sources.insert(sym.clone());
                    if !reasons.contains(&"endpoint/symbol mention") {
                        reasons.push("endpoint/symbol mention");
                    }
                }
            }
        }

        if !reasons.is_empty() {
            affected_indices.insert(p.paragraph_index);
            affected_claims.push(ImpactedClaim {
                heading: p.heading.clone(),
                paragraph_index: p.paragraph_index,
                start_line: p.start_line,
                end_line: p.end_line,
                excerpt: summarize_excerpt(&p.text),
                matched_paths: p_paths.into_iter().collect(),
                matched_sources: p_sources.into_iter().collect(),
                needs_review: true,
                reason: reasons.join("; "),
            });
        }
    }

    // Pass 2: If a note-wide `sources[]` entry matched (no `section` scope)
    // and Pass 1 did not narrow it to specific paragraphs, flag the non-example
    // claim paragraphs (excluding sections owned by unrelated unchanged sources
    // and leaving unrelated verified examples current!).
    if affected_claims.is_empty() && !note_wide_sources.is_empty() {
        let wide_paths: Vec<String> = note_wide_sources
            .iter()
            .flat_map(|(_, hits)| hits.iter().cloned())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        let wide_srcs: Vec<String> = note_wide_sources.iter().map(|(r, _)| r.clone()).collect();

        for p in &paragraphs {
            let owned_by_unrelated_source = unrelated_sections
                .iter()
                .any(|sec| heading_matches(p.heading.as_deref(), sec))
                || (!p.source_refs.is_empty()
                    && p.source_refs.iter().all(|r| {
                        !changed_paths
                            .iter()
                            .any(|cp| source_matches_changed_path(r, cp))
                    }));
            let is_unrelated_verified_example = p.is_example && !verified.is_empty();
            if owned_by_unrelated_source || is_unrelated_verified_example {
                continue;
            }
            affected_indices.insert(p.paragraph_index);
            affected_claims.push(ImpactedClaim {
                heading: p.heading.clone(),
                paragraph_index: p.paragraph_index,
                start_line: p.start_line,
                end_line: p.end_line,
                excerpt: summarize_excerpt(&p.text),
                matched_paths: wide_paths.clone(),
                matched_sources: wide_srcs.clone(),
                needs_review: true,
                reason: "frontmatter source match".into(),
            });
        }
    }

    if matched_paths_set.is_empty() && affected_claims.is_empty() {
        return None;
    }

    // Collect headings/sections that are BOTH completely unaffected (not even
    // partially impacted) AND explicitly covered by a `verified` scope.
    let affected_headings: std::collections::HashSet<String> = paragraphs
        .iter()
        .filter(|p| affected_indices.contains(&p.paragraph_index))
        .filter_map(|p| p.heading.as_deref().map(|h| h.trim().to_ascii_lowercase()))
        .collect();

    let mut unaffected_set: BTreeSet<String> = BTreeSet::new();
    if !verified.is_empty() {
        for p in &paragraphs {
            if affected_indices.contains(&p.paragraph_index) {
                continue;
            }
            if let Some(ref h) = p.heading {
                if affected_headings.contains(&h.trim().to_ascii_lowercase()) {
                    continue;
                }
            }
            let covered_by_verification = verified.iter().any(|v| {
                match v.scope.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                    None => true,
                    Some(scope) => heading_matches(p.heading.as_deref(), scope),
                }
            });
            if !covered_by_verification {
                continue;
            }
            let label = p
                .heading
                .clone()
                .unwrap_or_else(|| format!("Paragraph {}", p.paragraph_index + 1));
            unaffected_set.insert(label);
        }
    }

    let latest_verified_at = verified.iter().map(|v| v.at.clone()).max();

    Some(ImpactedDoc {
        path: path.to_string(),
        title: title.to_string(),
        okf_type: okf_type.map(str::to_string),
        matched_paths: matched_paths_set.into_iter().collect(),
        matched_sources,
        verified,
        latest_verified_at,
        affected_claims,
        unaffected_verified_sections: unaffected_set.into_iter().collect(),
    })
}

#[cfg(test)]
mod impact_tests {
    use super::*;

    #[test]
    fn source_path_matcher_handles_exact_dir_glob_and_suffix_safely() {
        assert!(source_matches_changed_path(
            "crates/otto-server/src/routes/orders.rs",
            "crates/otto-server/src/routes/orders.rs"
        ));
        assert!(source_matches_changed_path(
            "./crates/otto-server/src/routes/orders.rs#L12-L40",
            "crates/otto-server/src/routes/orders.rs"
        ));
        assert!(source_matches_changed_path(
            "crates/otto-server/src/routes/",
            "crates/otto-server/src/routes/orders.rs"
        ));
        assert!(source_matches_changed_path(
            "crates/**/orders.rs",
            "crates/otto-server/src/routes/orders.rs"
        ));
        assert!(source_matches_changed_path(
            "routes/orders.rs",
            "crates/otto-server/src/routes/orders.rs"
        ));
        // Must NOT false-positive on partial filename prefix (`orders.rs` != `preorders.rs`).
        assert!(!source_matches_changed_path(
            "orders.rs",
            "crates/otto-server/src/routes/preorders.rs"
        ));
        assert!(!source_matches_changed_path(
            "https://example.com/orders.rs",
            "crates/otto-server/src/routes/orders.rs"
        ));
    }

    /// OT-31.01 verify: Change a single endpoint response. Identify the
    /// affected paragraphs and leave unrelated verified examples current.
    #[tokio::test]
    async fn single_endpoint_change_identifies_affected_paragraphs_and_leaves_verified_examples_current(
    ) {
        let e = Arc::new(VaultEngine::new(otto_state::db::test_pool().await));
        let dir = tempfile::tempdir().unwrap();

        std::fs::create_dir_all(dir.path().join("api")).unwrap();
        std::fs::write(
            dir.path().join("api/orders.md"),
            r#"---
type: Reference
title: Orders & Health API
description: Endpoint contracts for orders and health checks.
generated:
  by: agent:docs
  at: 2026-04-01T10:00:00Z
sources:
  - resource: crates/otto-server/src/routes/orders.rs
    section: Order Response Payload
    claim: Returns order_id, total_cents, and currency.
  - resource: crates/otto-server/src/routes/health.rs
    section: Health Check Examples
verified:
  - by: human:alice
    at: 2026-04-01T11:00:00Z
    scope: Health Check Examples
---
## Order Response Payload
`GET /api/v1/orders/{id}` returns `order_id`, `total_cents`, and `currency`.

## Health Check Examples
```json
{"status": "healthy", "uptime_secs": 42}
```
"#,
        )
        .unwrap();

        std::fs::write(
            dir.path().join("api/auth.md"),
            r#"---
type: Reference
title: Auth API
description: Token endpoints.
generated:
  by: agent:docs
  at: 2026-04-01T10:00:00Z
sources:
  - resource: crates/otto-server/src/routes/auth.rs
verified:
  - by: human:bob
    at: 2026-04-01T12:00:00Z
---
## Login Example
```json
{"token": "jwt"}
```
"#,
        )
        .unwrap();

        let id = e
            .store()
            .create_vault("ws", "Docs", dir.path().to_str().unwrap(), true)
            .await
            .unwrap();
        e.scan(id).await.unwrap();

        let report = e
            .impacted_docs_for_paths(
                "ws",
                id,
                &["crates/otto-server/src/routes/orders.rs".to_string()],
            )
            .await
            .unwrap();

        assert_eq!(report.checked_notes, 2);
        assert_eq!(
            report.unaffected_verified_notes, 1,
            "auth.md remains current"
        );
        assert_eq!(report.impacted_docs.len(), 1);

        let doc = &report.impacted_docs[0];
        assert_eq!(doc.path, "api/orders.md");
        assert_eq!(doc.affected_claims.len(), 1);
        assert_eq!(
            doc.affected_claims[0].heading.as_deref(),
            Some("Order Response Payload")
        );
        assert!(doc.affected_claims[0].needs_review);
        assert!(doc.affected_claims[0].excerpt.contains("total_cents"));
        assert_eq!(
            doc.unaffected_verified_sections,
            vec!["Health Check Examples".to_string()],
            "unrelated verified example stays current"
        );
    }

    #[tokio::test]
    async fn okf_validate_accepts_valid_otto_uris_and_flags_malformed_ones() {
        let e = Arc::new(VaultEngine::new(otto_state::db::test_pool().await));
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("index.md"),
            "---\nokf_version: '0.2'\n---\n# Docs\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("adr.md"),
            r#"---
type: Decision
title: Auth ADR
description: Links to design and memory.
generated:
  by: human:alice
  at: 2026-04-01T10:00:00Z
sources:
  - resource: otto://design/art-7@approved
  - resource: otto://design/bad@bogus
---
See [Design](otto://design/art-7@approved#hero), [Memory](otto://memory/mem-1), and [Bad](otto://design/bad@bogus).
"#,
        )
        .unwrap();
        let id = e
            .store()
            .create_vault("ws", "Docs", dir.path().to_str().unwrap(), true)
            .await
            .unwrap();
        e.scan(id).await.unwrap();
        let report = e.okf_validate("ws", id).await.unwrap();
        let w2: Vec<&str> = report
            .warnings
            .iter()
            .filter(|w| w.rule == "W2")
            .map(|w| w.message.as_str())
            .collect();
        assert!(
            !w2.iter()
                .any(|m| m.contains("art-7") || m.contains("mem-1")),
            "valid otto:// links must not trigger W2: {w2:?}"
        );
        assert!(
            w2.iter()
                .any(|m| m.contains("malformed otto:// URI") && m.contains("bad@bogus")),
            "malformed otto:// link must trigger W2: {w2:?}"
        );
        assert!(
            report
                .warnings
                .iter()
                .any(|w| w.rule == "W6" && w.message.contains("bad@bogus")),
            "malformed otto:// source must trigger W6"
        );
    }

    /// OT-31.01 regression: an unverified sibling heading (`Notes`) and a
    /// partially affected heading must NOT appear in `unaffected_verified_sections`.
    #[tokio::test]
    async fn unaffected_verified_sections_excludes_unverified_siblings_and_partially_affected_headings(
    ) {
        let e = Arc::new(VaultEngine::new(otto_state::db::test_pool().await));
        let dir = tempfile::tempdir().unwrap();

        std::fs::create_dir_all(dir.path().join("api")).unwrap();
        std::fs::write(
            dir.path().join("api/orders.md"),
            r#"---
type: Reference
title: Orders & Health API
description: Endpoint contracts.
sources:
  - resource: crates/otto-server/src/routes/health.rs
    section: Health Check Examples
verified:
  - by: human:alice
    at: 2026-04-01T11:00:00Z
    scope: Health Check Examples
  - by: human:alice
    at: 2026-04-01T11:00:00Z
    scope: Order Response Payload
---
## Order Response Payload
<!-- source: crates/otto-server/src/routes/orders.rs -->
`GET /api/v1/orders/{id}` returns `order_id` and `total_cents`.

Pagination cursor defaults to 25 items per page.

## Notes
Unreviewed operational notes that were never verified.

## Health Check Examples
```json
{"status": "healthy"}
```
"#,
        )
        .unwrap();

        let id = e
            .store()
            .create_vault("ws", "Docs", dir.path().to_str().unwrap(), true)
            .await
            .unwrap();
        e.scan(id).await.unwrap();

        let report = e
            .impacted_docs_for_paths(
                "ws",
                id,
                &["crates/otto-server/src/routes/orders.rs".to_string()],
            )
            .await
            .unwrap();

        assert_eq!(report.impacted_docs.len(), 1);
        let doc = &report.impacted_docs[0];
        assert_eq!(doc.affected_claims.len(), 1);
        assert_eq!(
            doc.affected_claims[0].heading.as_deref(),
            Some("Order Response Payload")
        );
        // `Notes` is unverified; `Order Response Payload` is partially affected.
        // ONLY `Health Check Examples` is completely unaffected AND verified!
        assert_eq!(
            doc.unaffected_verified_sections,
            vec!["Health Check Examples".to_string()]
        );
    }
}
