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
use crate::types::{Heading, OkfFinding, OkfReport};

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
                    let base = r
                        .path
                        .rsplit('/')
                        .next()
                        .unwrap_or(&r.path)
                        .to_ascii_lowercase();

                    if r.reserved {
                        if base == "index.md" {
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
        for (src, raw) in self.store().all_ghost_edges(id).await? {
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
        let mut subdirs_by_dir: HashMap<String, BTreeSet<String>> = HashMap::new();
        for d in &all_dirs {
            if d.is_empty() {
                continue;
            }
            let parent = d
                .rsplit_once('/')
                .map(|(p, _)| p.to_string())
                .unwrap_or_default();
            subdirs_by_dir.entry(parent).or_default().insert(d.clone());
        }

        let empty_notes: Vec<(String, String, Option<String>)> = Vec::new();
        let empty_dirs: BTreeSet<String> = BTreeSet::new();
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
            let child_dirs = subdirs_by_dir.get(dir).unwrap_or(&empty_dirs);
            if child_notes.is_empty() && child_dirs.is_empty() {
                continue;
            }
            let mut md = String::new();
            let is_root = dir.is_empty();
            if is_root {
                md.push_str(&format!("---\nokf_version: {version}\n---\n\n"));
            }
            let dir_title = if is_root {
                v.name.clone()
            } else {
                dir.rsplit('/').next().unwrap_or(dir).to_string()
            };
            md.push_str(&format!("# {dir_title}\n"));
            if !child_notes.is_empty() {
                md.push('\n');
                for (p, title, desc) in child_notes {
                    let fname = p.rsplit('/').next().unwrap_or(p);
                    let d = desc.as_deref().unwrap_or("");
                    let tail = if d.is_empty() {
                        String::new()
                    } else {
                        format!(" - {d}")
                    };
                    md.push_str(&format!(
                        "* [{title}]({}){tail}\n",
                        crate::parse::percent_encode_spaces(fname)
                    ));
                }
            }
            if !child_dirs.is_empty() {
                md.push_str("\n# Subdirectories\n\n");
                for d in child_dirs {
                    let name = d.rsplit('/').next().unwrap_or(d);
                    md.push_str(&format!("* [{name}]({name}/index.md)\n"));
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
}
