//! Pure graph-payload assembly, node-table compaction, and string interning.
//! Split out of `engine.rs`.

use std::collections::{HashMap, HashSet};

use otto_core::{Error, Result};

use crate::engine::VaultEngine;
use crate::types::*;

/// `mode=full` graph default edge budget (override via `edge_budget`).
const DEFAULT_EDGE_BUDGET: usize = 2_000_000;

/// Pure graph assembly over rows already read (see [`VaultEngine::graph_build`]).
pub(crate) fn assemble_graph(
    notes: &[(String, String, Option<String>, bool)],
    edges_raw: &[(String, String)],
    tag_rows: &[(String, String)],
    ghost_rows: Vec<(String, String)>,
    o: &GraphOpts,
) -> Result<GraphPayload> {
    {
        let include_reserved = o.reserved;
        let orphans_ok = o.orphans.unwrap_or(true);

        let mut note_tags: HashMap<&str, Vec<String>> =
            HashMap::with_capacity(notes.len().min(tag_rows.len()));
        for (p, tag) in tag_rows {
            note_tags.entry(p.as_str()).or_default().push(tag.clone());
        }

        // Node table: notes first (borrowed `&str` keys avoid N path String clones).
        let mut index: HashMap<&str, u32> = HashMap::with_capacity(notes.len());
        let mut nodes = NodeTable::with_capacity(notes.len());
        for (p, t, ty, reserved) in notes {
            if *reserved && !include_reserved {
                continue;
            }
            let service = p
                .split_once('/')
                .map(|(d, _)| d.to_string())
                .unwrap_or_else(|| SERVICE_ROOT.into());
            let i = nodes.push(
                p.clone(),
                t.clone(),
                if *reserved { NODE_RESERVED } else { 0 },
                ty.clone().unwrap_or_default(),
                service,
                note_tags.remove(p.as_str()).unwrap_or_default(),
            );
            index.insert(p.as_str(), i);
        }

        let mut edge_list: Vec<(u32, u32)> = Vec::with_capacity(edges_raw.len());
        for (s, d) in edges_raw {
            let (Some(&si), Some(&di)) = (index.get(s.as_str()), index.get(d.as_str())) else {
                continue;
            };
            if si == di {
                continue;
            }
            edge_list.push((si, di));
        }

        // Ghost nodes for unresolved targets.
        if o.ghosts {
            let mut ghost_ix: HashMap<String, u32> = HashMap::new();
            for (src, raw) in ghost_rows {
                let Some(&si) = index.get(src.as_str()) else {
                    continue;
                };
                let trimmed = raw.trim();
                let key: std::borrow::Cow<'_, str> = if trimmed
                    .bytes()
                    .all(|b| b.is_ascii() && !b.is_ascii_uppercase())
                {
                    std::borrow::Cow::Borrowed(trimmed)
                } else {
                    std::borrow::Cow::Owned(trimmed.to_lowercase())
                };
                let gi = if let Some(&existing) = ghost_ix.get(key.as_ref()) {
                    existing
                } else {
                    let key_owned = key.into_owned();
                    let ghost_path = format!("ghost:{raw}");
                    let gi = nodes.push(
                        ghost_path,
                        raw,
                        NODE_GHOST,
                        TYPE_GHOST.into(),
                        SERVICE_GHOST.into(),
                        Vec::new(),
                    );
                    ghost_ix.insert(key_owned, gi);
                    gi
                };
                edge_list.push((si, gi));
            }
        }

        // Tag nodes (borrowed `&str` keys avoid T String clones).
        if o.tags {
            let mut tag_ix: HashMap<&str, u32> = HashMap::new();
            for (p, tag) in tag_rows {
                let Some(&si) = index.get(p.as_str()) else {
                    continue;
                };
                let ti = if let Some(&existing) = tag_ix.get(tag.as_str()) {
                    existing
                } else {
                    let ti = nodes.push(
                        format!("tag:{tag}"),
                        format!("#{tag}"),
                        NODE_TAG,
                        TYPE_TAG.into(),
                        SERVICE_TAGS.into(),
                        Vec::new(),
                    );
                    tag_ix.insert(tag.as_str(), ti);
                    ti
                };
                edge_list.push((si, ti));
            }
        }

        // Local mode: BFS from the focus.
        if o.mode == "local" {
            let focus = o
                .path
                .as_deref()
                .ok_or_else(|| Error::Invalid("local graph requires `path`".into()))?;
            let focus_rel = VaultEngine::check_rel(focus)?;
            let Some(&fi) = index.get(focus_rel.as_str()) else {
                return Err(Error::NotFound(format!("note {focus_rel}")));
            };
            let depth = o.depth.clamp(1, 3);
            let mut adj: Vec<Vec<u32>> = vec![Vec::new(); nodes.len()];
            for &(a, b) in &edge_list {
                if let Some(slot) = adj.get_mut(a as usize) {
                    slot.push(b);
                }
                if let Some(slot) = adj.get_mut(b as usize) {
                    slot.push(a);
                }
            }
            // Breadth-first and capped like the indexed walk (crate::local_graph).
            let mut order: Vec<u32> = vec![fi];
            let mut keep: HashSet<u32> = HashSet::from([fi]);
            let mut frontier = vec![fi];
            let mut truncated = false;
            let mut found = 1u64;
            for _ in 0..depth {
                if frontier.is_empty() || truncated {
                    break;
                }
                let mut ties: HashMap<u32, usize> = HashMap::new();
                for &n in &frontier {
                    if let Some(neighbors) = adj.get(n as usize) {
                        for &m in neighbors {
                            if !keep.contains(&m) {
                                *ties.entry(m).or_default() += 1;
                            }
                        }
                    }
                }
                found += ties.len() as u64;
                let room = crate::local_graph::MAX_NODES.saturating_sub(order.len());
                let (admitted, over) = crate::local_graph::admit_layer(ties, room);
                truncated |= over;
                for m in &admitted {
                    keep.insert(*m);
                    order.push(*m);
                }
                frontier = admitted;
            }
            let remap = nodes.retain(&keep);
            edge_list.retain(|(a, b)| keep.contains(a) && keep.contains(b));
            let total_edges = edge_list.len() as u64;
            let mut rank: HashMap<u32, usize> = HashMap::with_capacity(order.len());
            for (i, n) in order.iter().enumerate() {
                rank.insert(*n, i);
            }
            let (capped, dropped) = crate::local_graph::cap_edges(&rank, edge_list);
            truncated |= dropped;
            let mut edges: Vec<u32> = Vec::with_capacity(capped.len().saturating_mul(2));
            for (a, b) in &capped {
                if let (Some(&ra), Some(&rb)) = (remap.get(a), remap.get(b)) {
                    edges.push(ra);
                    edges.push(rb);
                }
            }
            let mut payload = finish_graph(nodes, edges, truncated, orphans_ok);
            if truncated {
                payload.total_nodes = Some(found);
                payload.total_edges = Some(total_edges);
            }
            return Ok(payload);
        }

        // Full mode: edge budget (degree-prioritized, deterministic).
        let budget = if o.edge_budget == 0 {
            DEFAULT_EDGE_BUDGET
        } else {
            o.edge_budget
        };
        let mut truncated = false;
        let total_edges = edge_list.len() as u64;
        if edge_list.len() > budget {
            truncated = true;
            let mut deg: Vec<u32> = vec![0; nodes.len()];
            for (a, b) in &edge_list {
                if let Some(d) = deg.get_mut(*a as usize) {
                    *d = d.saturating_add(1);
                }
                if let Some(d) = deg.get_mut(*b as usize) {
                    *d = d.saturating_add(1);
                }
            }
            edge_list.select_nth_unstable_by_key(budget, |(a, b)| {
                let da = deg.get(*a as usize).copied().unwrap_or(0);
                let db = deg.get(*b as usize).copied().unwrap_or(0);
                (std::cmp::Reverse(da.saturating_add(db)), *a, *b)
            });
            edge_list.truncate(budget);
        }
        let mut edges: Vec<u32> = Vec::with_capacity(edge_list.len().saturating_mul(2));
        for &(a, b) in &edge_list {
            edges.push(a);
            edges.push(b);
        }
        let mut payload = finish_graph(nodes, edges, truncated, orphans_ok);
        if truncated {
            payload.total_edges = Some(total_edges);
        }
        Ok(payload)
    }
}

/// The node table under construction — parallel arrays kept in lockstep so a
/// single `retain` can prune every attribute at once.
#[derive(Default)]
pub(crate) struct NodeTable {
    paths: Vec<String>,
    titles: Vec<String>,
    flags: Vec<u8>,
    /// Raw frontmatter `type` (`""` = untyped); normalized at wire time.
    type_raw: Vec<String>,
    service: Vec<String>,
    tags: Vec<Vec<String>>,
}

impl NodeTable {
    pub(crate) fn with_capacity(cap: usize) -> Self {
        Self {
            paths: Vec::with_capacity(cap),
            titles: Vec::with_capacity(cap),
            flags: Vec::with_capacity(cap),
            type_raw: Vec::with_capacity(cap),
            service: Vec::with_capacity(cap),
            tags: Vec::with_capacity(cap),
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.paths.len()
    }

    pub(crate) fn push(
        &mut self,
        path: String,
        title: String,
        flags: u8,
        type_raw: String,
        service: String,
        tags: Vec<String>,
    ) -> u32 {
        let i = self.paths.len() as u32;
        self.paths.push(path);
        self.titles.push(title);
        self.flags.push(flags);
        self.type_raw.push(type_raw);
        self.service.push(service);
        self.tags.push(tags);
        i
    }

    /// Keep only `keep` (order-preserving, in-place across all 6 parallel arrays
    /// using a dense mask instead of 5× HashMap-probing allocations); returns
    /// the old → new index map.
    pub(crate) fn retain(&mut self, keep: &HashSet<u32>) -> HashMap<u32, u32> {
        let len = self.paths.len();
        let mut mask = vec![false; len];
        let mut remap = HashMap::with_capacity(keep.len());
        let mut next = 0u32;
        for (i, slot) in mask.iter_mut().enumerate() {
            let id = i as u32;
            if keep.contains(&id) {
                *slot = true;
                remap.insert(id, next);
                next += 1;
            }
        }
        retain_by_mask(&mut self.paths, &mask);
        retain_by_mask(&mut self.titles, &mask);
        retain_by_mask(&mut self.flags, &mask);
        retain_by_mask(&mut self.type_raw, &mask);
        retain_by_mask(&mut self.service, &mask);
        retain_by_mask(&mut self.tags, &mask);
        remap
    }
}

/// Hash of everything the graph payload reads from one note: a re-index
/// whose signature is unchanged (a body-only edit) keeps the graph generation.
pub(crate) fn graph_sig(note: &crate::prepare::PreparedNote) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let row = &note.row;
    (&row.title, &row.okf_type, row.reserved, &row.tags_json).hash(&mut h);
    // Quick Switcher uses the same generation for its searchable strings.
    note.aliases.hash(&mut h);
    // Raw targets only: a destination changes solely when the resolver does
    // (a note added/removed or links reconciled), and those bump the graph
    // generation themselves. A scan-time row may also hold a destination
    // reconcile fixed later in SQL only, which must not read as a change.
    for link in &note.links {
        link.raw_target.hash(&mut h);
    }
    h.finish()
}

/// Hash of tags + every outgoing link attribute stored in SQLite so prose
/// autosaves can skip deleting and reinserting identical tag/link rows.
pub(crate) fn tags_links_sig(note: &crate::prepare::PreparedNote) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    note.row.tags_json.hash(&mut h);
    for link in &note.links {
        (
            &link.raw_target,
            &link.dst_path,
            &link.kind,
            &link.anchor,
            &link.alias,
        )
            .hash(&mut h);
    }
    h.finish()
}

/// Retain entries in place using a precomputed O(1) dense mask.
fn retain_by_mask<T>(v: &mut Vec<T>, mask: &[bool]) {
    let mut i = 0usize;
    v.retain(|_| {
        let keep = mask.get(i).copied().unwrap_or(false);
        i += 1;
        keep
    });
}

/// Intern a per-node string attribute into ids + a label table.
fn intern(values: &[String]) -> (Vec<u16>, Vec<String>) {
    let mut ids: HashMap<&str, u16> = HashMap::new();
    let mut labels: Vec<String> = Vec::new();
    let mut out = Vec::with_capacity(values.len());
    for v in values {
        let id = *ids.entry(v.as_str()).or_insert_with(|| {
            if let Ok(next_id) = u16::try_from(labels.len()) {
                labels.push(v.clone());
                next_id
            } else {
                u16::MAX
            }
        });
        out.push(id);
    }
    (out, labels)
}

/// Intern OKF types case-insensitively, so `Flow` and `flow` land in ONE bucket.
/// The label is the most frequent original casing (ties → lexicographically
/// smallest, keeping the payload deterministic across scans).
fn intern_types(values: &[String]) -> (Vec<u16>, Vec<String>) {
    let mut ids: HashMap<String, u16> = HashMap::new();
    let mut casings: Vec<HashMap<&str, usize>> = Vec::new();
    let mut out = Vec::with_capacity(values.len());
    let mut lower_buf = String::new();
    for v in values {
        let trimmed = v.trim();
        let display = if trimmed.is_empty() {
            TYPE_UNTYPED
        } else {
            trimmed
        };
        lower_buf.clear();
        if display.is_ascii() {
            lower_buf.reserve(display.len());
            for b in display.bytes() {
                lower_buf.push(b.to_ascii_lowercase() as char);
            }
        } else {
            lower_buf.extend(display.chars().flat_map(char::to_lowercase));
        }
        let id = if let Some(&existing) = ids.get(lower_buf.as_str()) {
            existing
        } else if let Ok(next_id) = u16::try_from(casings.len()) {
            casings.push(HashMap::new());
            ids.insert(lower_buf.clone(), next_id);
            next_id
        } else {
            u16::MAX
        };
        if let Some(bucket) = casings.get_mut(id as usize) {
            *bucket.entry(display).or_default() += 1;
        }
        out.push(id);
    }
    let labels = casings
        .iter()
        .map(|c| {
            c.iter()
                .max_by(|a, b| a.1.cmp(b.1).then_with(|| b.0.cmp(a.0)))
                .map(|(&s, _)| s.to_string())
                .unwrap_or_default()
        })
        .collect();
    (out, labels)
}

/// Flatten per-node tag lists into CSR: node `i` owns `ids[off[i]..off[i+1]]`.
fn intern_tags(per_node: &[Vec<String>]) -> (Vec<u32>, Vec<u16>, Vec<String>) {
    let mut ix: HashMap<&str, u16> = HashMap::new();
    let mut labels: Vec<String> = Vec::new();
    let total_tags: usize = per_node.iter().map(Vec::len).sum();
    let mut off: Vec<u32> = Vec::with_capacity(per_node.len() + 1);
    let mut ids: Vec<u16> = Vec::with_capacity(total_tags);
    off.push(0);
    for tags in per_node {
        for t in tags {
            let id = *ix.entry(t.as_str()).or_insert_with(|| {
                if let Ok(next_id) = u16::try_from(labels.len()) {
                    labels.push(t.clone());
                    next_id
                } else {
                    u16::MAX
                }
            });
            ids.push(id);
        }
        off.push(ids.len() as u32);
    }
    (off, ids, labels)
}

/// Drop orphans when asked, then compact the node attributes into id + label
/// tables for the wire.
pub(crate) fn finish_graph(
    mut nodes: NodeTable,
    edges: Vec<u32>,
    truncated: bool,
    orphans_ok: bool,
) -> GraphPayload {
    let edges = if orphans_ok {
        edges
    } else {
        let connected: HashSet<u32> = edges.iter().copied().collect();
        let remap = nodes.retain(&connected);
        edges.iter().map(|e| remap[e]).collect()
    };
    let (types, type_labels) = intern_types(&nodes.type_raw);
    let (services, service_labels) = intern(&nodes.service);
    let (tag_off, tag_ids, tag_labels) = intern_tags(&nodes.tags);
    GraphPayload {
        paths: nodes.paths,
        titles: nodes.titles,
        types,
        type_labels,
        services,
        service_labels,
        tag_off,
        tag_ids,
        tag_labels,
        flags: nodes.flags,
        edges,
        truncated,
        total_nodes: None,
        total_edges: None,
    }
}
