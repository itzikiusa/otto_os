//! Link refactoring, disambiguation, orphan readership, and typed graph ops:
//! - OT-31.04: Preview backlinks affected by moving a folder (non-mutating).
//! - OT-31.05: Rank ambiguous wikilinks by project and save a qualified link.
//! - OT-31.06: Show orphan notes with recent readership before archiving.
//! - OT-31.16: Report graph clusters disconnected by a recent move.
//! - OT-31.17: Limit graph expansion by relationship type.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::Arc;

use chrono::{Duration, Utc};
use otto_core::{Error, Result};

use crate::engine::{ends_with_md_ci, new_raw_for, resolving_raw, VaultEngine};
use crate::parse::{parse_note, rewrite_links};
use crate::resolve::ResolveIndex;
use crate::types::{
    AffectedBacklinkPreview, AmbiguousWikilink, DisconnectedClusterReport, FolderMovePreview,
    GraphExpandReq, GraphExpandResp, MoveClusterImpactReq, MovePreviewReq, OrphanReadershipEntry,
    QualifyWikilinkReq, QualifyWikilinkResp, RelationshipKind, TypedGraphEdge,
};

/// Compute the proposed rewritten target string when moving a link target from
/// `old_dst` to `new_dst` relative to `src_path`, sharing `engine::rename`'s
/// exact destination validation and fallback spelling (`new_raw_for` +
/// `resolving_raw`) so preview and actual rename always agree (OT-31.04).
pub fn compute_proposed_target(
    kind: &str,
    raw_target: &str,
    src_path: &str,
    new_dst: &str,
    ix_after: &ResolveIndex,
) -> String {
    let src_dir = src_path.rsplit_once('/').map(|(d, _)| d).unwrap_or("");
    let styled = new_raw_for(raw_target.trim(), kind, src_dir, new_dst);
    resolving_raw(ix_after, src_path, kind, styled, new_dst)
}

fn strip_md_ext(p: &str) -> &str {
    p.strip_suffix(".md")
        .or_else(|| p.strip_suffix(".MD"))
        .unwrap_or(p)
}

fn extract_context_for_target(content: &str, raw_target: &str) -> String {
    for line in content.lines() {
        if line.contains(raw_target) {
            return line.trim().chars().take(160).collect();
        }
    }
    String::new()
}

fn extract_project_map(rows: &[(String, String, String, bool)]) -> HashMap<String, String> {
    let mut map = HashMap::with_capacity(rows.len());
    for (path, _, fm_json, _) in rows {
        let fm: serde_json::Value =
            serde_json::from_str(fm_json).unwrap_or(serde_json::Value::Null);
        let project = fm
            .get("project")
            .or_else(|| fm.get("service"))
            .or_else(|| fm.get("package"))
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| path.split_once('/').map(|(top, _)| top.to_string()));
        if let Some(p) = project {
            map.insert(path.clone(), p);
        }
    }
    map
}

/// Pure connected-components helper over an undirected graph of note paths.
pub fn connected_components(nodes: &[String], edges: &[(String, String)]) -> Vec<Vec<String>> {
    let node_set: HashSet<&str> = nodes.iter().map(String::as_str).collect();
    let mut adj: HashMap<&str, Vec<&str>> = HashMap::with_capacity(nodes.len());
    for n in nodes {
        adj.insert(n.as_str(), Vec::new());
    }
    for (a, b) in edges {
        if a == b || !node_set.contains(a.as_str()) || !node_set.contains(b.as_str()) {
            continue;
        }
        adj.entry(a.as_str()).or_default().push(b.as_str());
        adj.entry(b.as_str()).or_default().push(a.as_str());
    }
    let mut visited: HashSet<&str> = HashSet::with_capacity(nodes.len());
    let mut components: Vec<Vec<String>> = Vec::new();
    let mut sorted_nodes: Vec<&str> = nodes.iter().map(String::as_str).collect();
    sorted_nodes.sort_unstable();
    for start in sorted_nodes {
        if !visited.insert(start) {
            continue;
        }
        let mut comp = Vec::new();
        let mut q = VecDeque::new();
        q.push_back(start);
        while let Some(u) = q.pop_front() {
            comp.push(u.to_string());
            if let Some(nbrs) = adj.get(u) {
                for &v in nbrs {
                    if visited.insert(v) {
                        q.push_back(v);
                    }
                }
            }
        }
        comp.sort();
        components.push(comp);
    }
    components.sort_by(|a, b| b.len().cmp(&a.len()).then_with(|| a.cmp(b)));
    components
}

fn parse_frontmatter_targets(v: Option<&serde_json::Value>) -> Vec<String> {
    let mut out = Vec::new();
    let mut push = |raw: &str| {
        let trimmed = raw.trim();
        let inner = trimmed
            .strip_prefix("[[")
            .and_then(|s| s.strip_suffix("]]"))
            .unwrap_or(trimmed);
        let target = inner
            .split('|')
            .next()
            .unwrap_or(inner)
            .split('#')
            .next()
            .unwrap_or("")
            .trim();
        if !target.is_empty() {
            out.push(target.to_string());
        }
    };
    match v {
        Some(serde_json::Value::String(s)) => push(s),
        Some(serde_json::Value::Array(items)) => {
            for item in items {
                if let Some(s) = item.as_str() {
                    push(s);
                } else if let Some(obj) = item.as_object() {
                    if let Some(r) = obj
                        .get("resource")
                        .or_else(|| obj.get("path"))
                        .or_else(|| obj.get("target"))
                        .and_then(|x| x.as_str())
                    {
                        push(r);
                    }
                }
            }
        }
        _ => {}
    }
    out
}

impl VaultEngine {
    /// OT-31.04 — Preview all backlinks and internal relative links affected by
    /// moving a folder or note, without mutating any files on disk.
    pub async fn preview_folder_move(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        req: &MovePreviewReq,
    ) -> Result<FolderMovePreview> {
        let v = self.get_scoped(ws, id).await?;
        self.ensure_fresh(id);
        let from_rel = Self::check_rel(&req.from)?;
        let to_rel = Self::check_rel(&req.to)?;
        if from_rel == to_rel {
            return Err(Error::Invalid("from and to are the same path".into()));
        }
        let from_abs = Self::abs_guarded(&v.root_path, &from_rel)?;
        let is_dir = from_abs.is_dir();
        if !from_abs.exists() {
            return Err(Error::NotFound(from_rel));
        }

        let notes = self.store().all_note_frontmatters(id).await?;
        let links = self.store().all_links_with_kind(id).await?;
        let root = v.root_path.clone();

        tokio::task::spawn_blocking(move || {
            let titles: HashMap<String, String> = notes
                .iter()
                .map(|(p, t, _, _)| (p.clone(), t.clone()))
                .collect();
            let all_paths: Vec<String> = notes.iter().map(|(p, _, _, _)| p.clone()).collect();
            let ix_before = ResolveIndex::new(all_paths.clone());

            let mut moved_map: BTreeMap<String, String> = BTreeMap::new();
            if is_dir {
                let prefix = format!("{from_rel}/");
                for p in &all_paths {
                    if let Some(rest) = p.strip_prefix(&prefix) {
                        moved_map.insert(p.clone(), format!("{to_rel}/{rest}"));
                    }
                }
            } else {
                moved_map.insert(from_rel.clone(), to_rel.clone());
            }

            let mut ix_after = ix_before.clone();
            for (old, new) in &moved_map {
                ix_after.remove(old);
                ix_after.insert(new.clone());
            }

            let mut affected_backlinks = Vec::new();
            let mut internal_rewrites = Vec::new();
            let mut missing_targets = BTreeSet::new();

            for (src_path, raw_target, dst_path, kind) in &links {
                let is_moved_src = moved_map.contains_key(src_path);
                let target_moved_to = dst_path.as_ref().and_then(|d| moved_map.get(d));

                if !is_moved_src {
                    // External note pointing into the moved folder/note.
                    if let Some(new_dst) = target_moved_to {
                        let proposed =
                            compute_proposed_target(kind, raw_target, src_path, new_dst, &ix_after);
                        let new_resolved = ix_after.resolve(src_path, &proposed);
                        let missing = new_resolved.as_deref() != Some(new_dst.as_str());
                        if missing {
                            missing_targets.insert(raw_target.clone());
                        }
                        let raw_file = std::fs::read_to_string(Path::new(&root).join(src_path))
                            .unwrap_or_default();
                        affected_backlinks.push(AffectedBacklinkPreview {
                            source_path: src_path.clone(),
                            source_title: titles
                                .get(src_path)
                                .cloned()
                                .unwrap_or_else(|| src_path.clone()),
                            raw_target: raw_target.clone(),
                            current_resolved: dst_path.clone(),
                            proposed_target: proposed,
                            new_resolved,
                            kind: kind.clone(),
                            missing_target: missing,
                            context: extract_context_for_target(&raw_file, raw_target),
                        });
                    }
                } else if let Some(new_src) = moved_map.get(src_path) {
                    // Link inside a moved note: check if target moved OR relative path shifts.
                    let desired_dst = dst_path
                        .as_ref()
                        .map(|d| moved_map.get(d).cloned().unwrap_or_else(|| d.clone()));
                    let resolved_without_rewrite = ix_after.resolve(new_src, raw_target);
                    if desired_dst.is_none() {
                        missing_targets.insert(raw_target.clone());
                        let raw_file = std::fs::read_to_string(Path::new(&root).join(src_path))
                            .unwrap_or_default();
                        internal_rewrites.push(AffectedBacklinkPreview {
                            source_path: src_path.clone(),
                            source_title: titles
                                .get(src_path)
                                .cloned()
                                .unwrap_or_else(|| src_path.clone()),
                            raw_target: raw_target.clone(),
                            current_resolved: None,
                            proposed_target: raw_target.clone(),
                            new_resolved: None,
                            kind: kind.clone(),
                            missing_target: true,
                            context: extract_context_for_target(&raw_file, raw_target),
                        });
                    } else if let Some(ref want) = desired_dst {
                        if resolved_without_rewrite.as_deref() != Some(want.as_str()) {
                            let proposed =
                                compute_proposed_target(kind, raw_target, new_src, want, &ix_after);
                            let new_resolved = ix_after.resolve(new_src, &proposed);
                            let missing = new_resolved.as_deref() != Some(want.as_str());
                            if missing {
                                missing_targets.insert(raw_target.clone());
                            }
                            let raw_file = std::fs::read_to_string(Path::new(&root).join(src_path))
                                .unwrap_or_default();
                            internal_rewrites.push(AffectedBacklinkPreview {
                                source_path: src_path.clone(),
                                source_title: titles
                                    .get(src_path)
                                    .cloned()
                                    .unwrap_or_else(|| src_path.clone()),
                                raw_target: raw_target.clone(),
                                current_resolved: dst_path.clone(),
                                proposed_target: proposed,
                                new_resolved,
                                kind: kind.clone(),
                                missing_target: missing,
                                context: extract_context_for_target(&raw_file, raw_target),
                            });
                        }
                    }
                }
            }

            Ok(FolderMovePreview {
                from: from_rel,
                to: to_rel,
                is_dir,
                moved_notes: moved_map.into_iter().collect(),
                affected_backlinks,
                internal_rewrites,
                missing_targets: missing_targets.into_iter().collect(),
            })
        })
        .await
        .map_err(|e| Error::Internal(format!("preview folder move task: {e}")))?
    }

    /// OT-31.05 — Find all ambiguous wikilinks in `path` (or the whole vault
    /// when `path` is None/empty) and rank candidate paths by project affinity.
    pub async fn find_ambiguous_wikilinks(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        path: Option<&str>,
    ) -> Result<Vec<AmbiguousWikilink>> {
        let v = self.get_scoped(ws, id).await?;
        self.ensure_fresh(id);
        let filter_path = match path.filter(|p| !p.trim().is_empty()) {
            Some(p) => Some(Self::check_rel(p)?),
            None => None,
        };
        let notes = self.store().all_note_frontmatters(id).await?;
        let root = v.root_path.clone();

        tokio::task::spawn_blocking(move || {
            let all_paths: Vec<String> = notes.iter().map(|(p, _, _, _)| p.clone()).collect();
            let ix = ResolveIndex::new(all_paths);
            let project_map = extract_project_map(&notes);
            let mut results = Vec::new();
            for (note_path, _, _, reserved) in &notes {
                if *reserved {
                    continue;
                }
                if let Some(ref only) = filter_path {
                    if note_path != only {
                        continue;
                    }
                }
                let Ok(raw) = std::fs::read_to_string(Path::new(&root).join(note_path)) else {
                    continue;
                };
                let parsed = parse_note(&raw);
                let mut seen_raw = HashSet::new();
                for link in parsed.links {
                    if link.kind != "wiki" && link.kind != "embed" {
                        continue;
                    }
                    // Check for multiple basename candidates BEFORE suppressing
                    // resolved links: a same-folder match still resolves in
                    // `ResolveIndex`, yet remains an ambiguous bare wikilink
                    // that the author should be able to disambiguate/qualify
                    // with same-folder affinity ranked first (OT-31.05).
                    let key = link.raw_target.trim().to_lowercase();
                    if !seen_raw.insert(key) {
                        continue;
                    }
                    let candidates =
                        ix.rank_ambiguous_candidates(note_path, &link.raw_target, &project_map);
                    if candidates.len() >= 2 {
                        results.push(AmbiguousWikilink {
                            src_path: note_path.clone(),
                            raw_target: link.raw_target,
                            anchor: link.anchor,
                            alias: link.alias,
                            candidates,
                        });
                    }
                }
            }
            results
        })
        .await
        .map_err(|e| Error::Internal(format!("ambiguous wikilinks task: {e}")))
    }

    /// OT-31.05 — Rewrite an ambiguous wikilink in `req.path` to a qualified
    /// path, preserving note content and history.
    pub async fn qualify_wikilink(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        req: &QualifyWikilinkReq,
    ) -> Result<QualifyWikilinkResp> {
        let note = self.note(ws, id, &req.path).await?;
        let chosen_rel = Self::check_rel(&req.chosen_path)?;
        let notes = self.store().all_note_frontmatters(id).await?;
        let ix = ResolveIndex::new(notes.into_iter().map(|(p, _, _, _)| p));
        let base_stem = strip_md_ext(&chosen_rel).to_string();
        // Ensure the stored qualified target actually resolves to `chosen_rel`
        // AND is no longer ambiguous on reload. For a vault-root target that
        // collides with another folder's same-basename note (e.g. `Auth.md` vs
        // `project/Auth.md`), bare `Auth` remains ambiguous; `/Auth` explicitly
        // pins the vault-root note (OT-31.05).
        let qualified_stem =
            if !chosen_rel.contains('/') && ix.ambiguous_candidates(&base_stem).len() >= 2 {
                let root_abs = format!("/{base_stem}");
                if ix.resolve(&note.meta.path, &root_abs).as_deref() == Some(chosen_rel.as_str()) {
                    root_abs
                } else {
                    resolving_raw(&ix, &note.meta.path, "wiki", base_stem, &chosen_rel)
                }
            } else {
                resolving_raw(&ix, &note.meta.path, "wiki", base_stem, &chosen_rel)
            };
        let target_lc = req.raw_target.trim().to_lowercase();
        let mut rewritten = 0usize;
        let updated = rewrite_links(&note.raw, |kind, raw| {
            if (kind == "wiki" || kind == "embed") && raw.trim().to_lowercase() == target_lc {
                rewritten += 1;
                Some(qualified_stem.clone())
            } else {
                None
            }
        });
        if rewritten == 0 {
            return Err(Error::Invalid(format!(
                "wikilink `{}` not found in {}",
                req.raw_target, req.path
            )));
        }
        let guard_hash = req.if_hash.as_deref().or(Some(note.meta.hash.as_str()));
        let saved = self
            .write_note_opts(ws, id, &note.meta.path, &updated, guard_hash, false)
            .await?;
        let resolved_path = ix.resolve(&note.meta.path, &qualified_stem);
        let missing_target = resolved_path.as_deref() != Some(chosen_rel.as_str());
        Ok(QualifyWikilinkResp {
            path: note.meta.path,
            qualified_target: qualified_stem,
            resolved_path,
            missing_target,
            hash: saved.hash,
            links_rewritten: rewritten,
        })
    }

    /// OT-31.06 — Record a readership view event for a note.
    pub async fn record_note_read(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        path: &str,
        at: Option<&str>,
    ) -> Result<()> {
        self.get_scoped(ws, id).await?;
        let rel = Self::check_rel(path)?;
        self.store().record_note_read(id, &rel, at).await
    }

    /// OT-31.06 — List orphan notes (zero incoming links) enriched with recent
    /// readership telemetry so active orphans are flagged before archiving.
    pub async fn list_orphans_with_readership(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        recent_days: i64,
    ) -> Result<Vec<OrphanReadershipEntry>> {
        self.get_scoped(ws, id).await?;
        self.ensure_fresh(id);
        let days = recent_days.clamp(1, 365);
        let cutoff = (Utc::now() - Duration::days(days)).to_rfc3339();
        let orphans = self.store().orphan_notes(id).await?;
        let stats = self.store().note_read_stats(id, &cutoff).await?;
        let mut out: Vec<OrphanReadershipEntry> = orphans
            .into_iter()
            .map(|(path, title, fm_json)| {
                let (mut total_reads, mut recent_reads, mut last_read_at) =
                    stats.get(&path).cloned().unwrap_or((0, 0, None));
                // Also honor explicit frontmatter readership metadata if recorded.
                if let Ok(fm) = serde_json::from_str::<serde_json::Value>(&fm_json) {
                    if let Some(uw) = fm.get("usage_window") {
                        if let Some(r) = uw.get("recent_reads").and_then(|v| v.as_i64()) {
                            recent_reads = recent_reads.max(r);
                            total_reads = total_reads.max(r);
                        }
                        if last_read_at.is_none() {
                            last_read_at = uw
                                .get("last_read_at")
                                .and_then(|v| v.as_str())
                                .map(str::to_string);
                        }
                    }
                }
                let archive_caution = recent_reads > 0;
                let recommendation = if archive_caution {
                    format!(
                        "Review before archiving: read {recent_reads} time(s) in the last {days}d"
                    )
                } else {
                    format!("No reads in the last {days}d — safe candidate to archive")
                };
                OrphanReadershipEntry {
                    path,
                    title,
                    total_reads,
                    recent_reads,
                    last_read_at,
                    archive_caution,
                    recommendation,
                }
            })
            .collect();
        out.sort_by(|a, b| {
            b.recent_reads
                .cmp(&a.recent_reads)
                .then_with(|| b.total_reads.cmp(&a.total_reads))
                .then_with(|| a.path.cmp(&b.path))
        });
        Ok(out)
    }

    /// OT-31.16 — Detect graph clusters disconnected by moving/renaming a note
    /// or folder. Supports BOTH:
    /// - Post-move inspection (after an external rename + rescan): compares an
    ///   explicit `previous_snapshot`, the pre-scan graph snapshot captured by
    ///   `VaultEngine`, or reconstructed pre-move paths against the actual
    ///   post-move graph.
    /// - Pre-move simulation (before renaming on disk): compares the current
    ///   graph against the simulated post-move graph.
    pub async fn analyze_move_cluster_impact(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        req: &MoveClusterImpactReq,
    ) -> Result<DisconnectedClusterReport> {
        let v = self.get_scoped(ws, id).await?;
        self.ensure_fresh(id);
        let from_rel = Self::check_rel(&req.from)?;
        let to_rel = Self::check_rel(&req.to)?;
        let notes = self.store().all_note_frontmatters(id).await?;
        let links = self.store().all_links_with_kind(id).await?;
        let is_dir = Self::abs_guarded(&v.root_path, &from_rel)
            .map(|p| p.is_dir())
            .unwrap_or_else(|_| !ends_with_md_ci(&from_rel))
            || Self::abs_guarded(&v.root_path, &to_rel)
                .map(|p| p.is_dir())
                .unwrap_or(false);
        let rewrite = req.rewrite_links;
        let explicit_prev = req.previous_snapshot.clone();
        let captured_prev = self
            .prev_graph_snapshots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&id)
            .cloned();

        tokio::task::spawn_blocking(move || {
            let note_paths: Vec<String> = notes
                .iter()
                .filter(|(_, _, _, reserved)| !*reserved)
                .map(|(p, _, _, _)| p.clone())
                .collect();

            let from_prefix = format!("{from_rel}/");
            let to_prefix = format!("{to_rel}/");
            let has_from_now = if is_dir {
                note_paths.iter().any(|p| p.starts_with(&from_prefix))
            } else {
                note_paths.iter().any(|p| p == &from_rel)
            };
            let has_to_now = if is_dir {
                note_paths.iter().any(|p| p.starts_with(&to_prefix))
            } else {
                note_paths.iter().any(|p| p == &to_rel)
            };
            let post_move_actual = explicit_prev.is_some() || (!has_from_now && has_to_now);

            let (comps_before, comps_after, broken_edges, moved_map) = if post_move_actual {
                // Build `moved_map`: old_path -> new_path for nodes currently under `to_rel`.
                let mut moved_map: HashMap<String, String> = HashMap::new();
                if is_dir {
                    for p in &note_paths {
                        if let Some(rest) = p.strip_prefix(&to_prefix) {
                            moved_map.insert(format!("{from_rel}/{rest}"), p.clone());
                        }
                    }
                } else {
                    moved_map.insert(from_rel.clone(), to_rel.clone());
                }

                // Actual post-move graph from the current DB state.
                let mut edges_after = Vec::new();
                let mut broken_edges = Vec::new();
                for (src, raw_target, dst, _) in &links {
                    if let Some(d) = dst {
                        edges_after.push((src.clone(), d.clone()));
                    } else {
                        broken_edges.push((src.clone(), raw_target.clone()));
                    }
                }
                let comps_after = connected_components(&note_paths, &edges_after);

                // Obtain pre-move graph: prefer explicit snapshot, then captured
                // pre-scan snapshot (if it contains `from`), else reconstruct
                // pre-move paths by mapping `to` back to `from` and resolving.
                let (before_nodes, before_edges) = if let Some(snap) = explicit_prev {
                    (snap.nodes, snap.edges)
                } else if let Some((cap_nodes, cap_edges)) = captured_prev.filter(|(ns, _)| {
                    if is_dir {
                        ns.iter().any(|p| p.starts_with(&from_prefix))
                    } else {
                        ns.iter().any(|p| p == &from_rel)
                    }
                }) {
                    (cap_nodes, cap_edges)
                } else {
                    let rev_map: HashMap<&str, &str> = moved_map
                        .iter()
                        .map(|(old, new)| (new.as_str(), old.as_str()))
                        .collect();
                    let pre_nodes: Vec<String> = note_paths
                        .iter()
                        .map(|p| {
                            rev_map
                                .get(p.as_str())
                                .map(|o| (*o).to_string())
                                .unwrap_or_else(|| p.clone())
                        })
                        .collect();
                    let ix_pre = ResolveIndex::new(pre_nodes.clone());
                    let mut pre_edges = Vec::new();
                    for (src, raw_target, _, _) in &links {
                        let pre_src = rev_map
                            .get(src.as_str())
                            .map(|o| (*o).to_string())
                            .unwrap_or_else(|| src.clone());
                        if let Some(pre_dst) = ix_pre.resolve(&pre_src, raw_target) {
                            pre_edges.push((pre_src, pre_dst));
                        }
                    }
                    (pre_nodes, pre_edges)
                };
                let comps_before = connected_components(&before_nodes, &before_edges);
                (comps_before, comps_after, broken_edges, moved_map)
            } else {
                // Pre-move simulation on the current vault graph.
                let mut moved_map: HashMap<String, String> = HashMap::new();
                if is_dir {
                    for p in &note_paths {
                        if let Some(rest) = p.strip_prefix(&from_prefix) {
                            moved_map.insert(p.clone(), format!("{to_rel}/{rest}"));
                        }
                    }
                } else {
                    moved_map.insert(from_rel.clone(), to_rel.clone());
                }

                let edges_before: Vec<(String, String)> = links
                    .iter()
                    .filter_map(|(src, _, dst, _)| dst.as_ref().map(|d| (src.clone(), d.clone())))
                    .collect();
                let comps_before = connected_components(&note_paths, &edges_before);

                let after_nodes: Vec<String> = note_paths
                    .iter()
                    .map(|p| moved_map.get(p).cloned().unwrap_or_else(|| p.clone()))
                    .collect();
                let ix_after = ResolveIndex::new(after_nodes.clone());

                let mut edges_after = Vec::new();
                let mut broken_edges = Vec::new();
                for (src, raw_target, dst, _) in &links {
                    let new_src = moved_map.get(src).cloned().unwrap_or_else(|| src.clone());
                    if rewrite {
                        if let Some(old_dst) = dst {
                            let new_dst = moved_map
                                .get(old_dst)
                                .cloned()
                                .unwrap_or_else(|| old_dst.clone());
                            edges_after.push((new_src, new_dst));
                        } else {
                            broken_edges.push((new_src, raw_target.clone()));
                        }
                    } else if let Some(resolved) = ix_after.resolve(&new_src, raw_target) {
                        edges_after.push((new_src, resolved));
                    } else {
                        broken_edges.push((new_src, raw_target.clone()));
                    }
                }
                let comps_after = connected_components(&after_nodes, &edges_after);
                (comps_before, comps_after, broken_edges, moved_map)
            };

            // Identify clusters that were formerly connected to another node
            // and became separated into smaller components.
            let mut before_comp_of: HashMap<String, usize> = HashMap::new();
            for (ci, comp) in comps_before.iter().enumerate() {
                for n in comp {
                    let mapped = moved_map.get(n).cloned().unwrap_or_else(|| n.clone());
                    before_comp_of.insert(mapped, ci);
                }
            }
            let mut by_orig_comp: HashMap<usize, Vec<Vec<String>>> = HashMap::new();
            for comp in &comps_after {
                if let Some(first) = comp.first() {
                    if let Some(&orig) = before_comp_of.get(first) {
                        by_orig_comp.entry(orig).or_default().push(comp.clone());
                    }
                }
            }
            let mut newly_disconnected = Vec::new();
            for (_, split_comps) in by_orig_comp {
                if split_comps.len() > 1 {
                    for c in split_comps {
                        newly_disconnected.push(c);
                    }
                }
            }
            newly_disconnected.sort();

            DisconnectedClusterReport {
                from: from_rel,
                to: to_rel,
                components_before: comps_before.len(),
                components_after: comps_after.len(),
                newly_disconnected_clusters: newly_disconnected,
                broken_edges,
            }
        })
        .await
        .map_err(|e| Error::Internal(format!("move cluster impact task: {e}")))
    }

    /// OT-31.17 — Expand the local knowledge graph from `focus_path`, strictly
    /// traversing only edges whose [`RelationshipKind`] is in `relationships`.
    pub async fn expand_graph_by_relationship(
        self: &Arc<Self>,
        ws: &str,
        id: i64,
        req: &GraphExpandReq,
    ) -> Result<GraphExpandResp> {
        self.get_scoped(ws, id).await?;
        self.ensure_fresh(id);
        let focus = Self::check_rel(&req.focus_path)?;
        let depth = req.depth.clamp(1, 4);
        let notes = self.store().all_note_frontmatters(id).await?;
        let links = self.store().all_links_with_kind(id).await?;
        let allowed: HashSet<RelationshipKind> = req.relationships.iter().copied().collect();
        let allowed_list = req.relationships.clone();

        tokio::task::spawn_blocking(move || {
            let all_paths: Vec<String> = notes.iter().map(|(p, _, _, _)| p.clone()).collect();
            if !all_paths.iter().any(|p| p == &focus) {
                return Err(Error::NotFound(format!("note {focus}")));
            }
            let ix = ResolveIndex::new(all_paths);

            let mut all_edges: Vec<TypedGraphEdge> = Vec::new();
            for (src, raw_target, dst, kind) in &links {
                let rel_kind = match kind.as_str() {
                    "embed" => RelationshipKind::Embed,
                    "md" => RelationshipKind::Md,
                    _ => RelationshipKind::Wiki,
                };
                if let Some(d) = dst {
                    all_edges.push(TypedGraphEdge {
                        from: src.clone(),
                        to: d.clone(),
                        relationship: rel_kind,
                        resolved: true,
                    });
                } else {
                    all_edges.push(TypedGraphEdge {
                        from: src.clone(),
                        to: format!("missing:{raw_target}"),
                        relationship: rel_kind,
                        resolved: false,
                    });
                }
            }

            // Semantic frontmatter relationships: supersedes, incident/runbook, source, tag.
            for (path, _, fm_json, _) in &notes {
                let Ok(fm) = serde_json::from_str::<serde_json::Value>(fm_json) else {
                    continue;
                };
                for target in parse_frontmatter_targets(fm.get("superseded_by"))
                    .into_iter()
                    .chain(parse_frontmatter_targets(fm.get("supersedes")))
                {
                    if let Some(dst) = ix.resolve(path, &target) {
                        all_edges.push(TypedGraphEdge {
                            from: path.clone(),
                            to: dst,
                            relationship: RelationshipKind::Supersedes,
                            resolved: true,
                        });
                    }
                }
                for target in parse_frontmatter_targets(fm.get("runbook_step"))
                    .into_iter()
                    .chain(parse_frontmatter_targets(fm.get("incidents")))
                {
                    if let Some(dst) = ix.resolve(path, &target) {
                        all_edges.push(TypedGraphEdge {
                            from: path.clone(),
                            to: dst,
                            relationship: RelationshipKind::Incident,
                            resolved: true,
                        });
                    }
                }
                for target in parse_frontmatter_targets(fm.get("sources")) {
                    all_edges.push(TypedGraphEdge {
                        from: path.clone(),
                        to: ix
                            .resolve(path, &target)
                            .unwrap_or_else(|| format!("source:{target}")),
                        relationship: RelationshipKind::Source,
                        resolved: true,
                    });
                }
                if let Some(tags) = fm.get("tags").and_then(|v| v.as_array()) {
                    for t in tags.iter().filter_map(|v| v.as_str()) {
                        let tag = t.trim().trim_start_matches('#');
                        if !tag.is_empty() {
                            all_edges.push(TypedGraphEdge {
                                from: path.clone(),
                                to: format!("tag:{tag}"),
                                relationship: RelationshipKind::Tag,
                                resolved: true,
                            });
                        }
                    }
                }
            }

            let filter_match = |k: RelationshipKind| allowed.is_empty() || allowed.contains(&k);
            let mut visited: BTreeSet<String> = BTreeSet::from([focus.clone()]);
            let mut frontier: Vec<String> = vec![focus.clone()];
            let mut kept_edges: Vec<TypedGraphEdge> = Vec::new();
            let mut seen_edges: HashSet<(String, String, RelationshipKind)> = HashSet::new();

            for _ in 0..depth {
                if frontier.is_empty() {
                    break;
                }
                let fset: HashSet<&str> = frontier.iter().map(String::as_str).collect();
                let mut next = Vec::new();
                for edge in &all_edges {
                    if !filter_match(edge.relationship) {
                        continue;
                    }
                    let hits_from = fset.contains(edge.from.as_str());
                    let hits_to = fset.contains(edge.to.as_str());
                    if !hits_from && !hits_to {
                        continue;
                    }
                    let key = (edge.from.clone(), edge.to.clone(), edge.relationship);
                    if seen_edges.insert(key) {
                        kept_edges.push(edge.clone());
                    }
                    if hits_from && visited.insert(edge.to.clone()) {
                        next.push(edge.to.clone());
                    }
                    if hits_to && visited.insert(edge.from.clone()) {
                        next.push(edge.from.clone());
                    }
                }
                frontier = next;
            }

            Ok(GraphExpandResp {
                focus_path: focus,
                depth,
                allowed_relationships: allowed_list,
                nodes: visited.into_iter().collect(),
                edges: kept_edges,
            })
        })
        .await
        .map_err(|e| Error::Internal(format!("graph expand task: {e}")))?
    }
}
