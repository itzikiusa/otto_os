//! Native, zero-external-dependency multi-ecosystem lockfile dependency-path DAG.
//!
//! Parses lockfiles across **6 major ecosystems**:
//! 1. **Cargo** (`Cargo.lock` v3 & v4)
//! 2. **npm** (`package-lock.json` v2 & v3, plus v1 fallback)
//! 3. **pnpm** (`pnpm-lock.yaml` v6 & v9)
//! 4. **Yarn** (`yarn.lock` Classic v1 & Berry v2/v3/v4)
//! 5. **Go** (`go.mod` & `go.sum`)
//! 6. **Python** (`requirements*.txt`, `poetry.lock`, `uv.lock`)
//!
//! For every SCA vulnerability finding (`Check::Vulnerability`), resolves the
//! shortest installation path (`root -> direct@ver -> ... -> vulnerable@ver`),
//! exact 1-based lockfile line number, and direct-parent upgrade guidance,
//! enriching `Finding.reachability` (preserving existing `ReachState::Called`
//! call-graph proofs from `govulncheck`) and `Finding.fix` without changing the
//! serialized `Finding` JSON schema.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::time::Instant;

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::report::text;
use crate::{Check, Finding, ReachState, ReachStep, Reachability};

const MAX_LOCKFILE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_CHAIN_STEPS: usize = 24;
const MAX_FIX_LEN: usize = 600;

/// Supported SCA lockfile ecosystems.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LockfileEcosystem {
    Cargo,
    Npm,
    Pnpm,
    Yarn,
    Go,
    Python,
}

/// A single package vertex in a lockfile dependency DAG.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageNode {
    pub id: usize,
    pub name: String,
    pub version: String,
    /// Exact 1-based line number of the package entry in the lockfile (when known).
    pub line: Option<u64>,
    /// True for workspace/project root packages.
    pub is_root: bool,
    /// True for direct dependencies of a root package.
    pub is_direct: bool,
}

impl PackageNode {
    pub fn label(&self) -> String {
        if self.version.is_empty() {
            self.name.clone()
        } else {
            format!("{}@{}", self.name, self.version)
        }
    }
}

/// Shortest resolved installation path from a project/workspace root to a target package.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyPath {
    /// Ordered hops from root -> direct dependency -> ... -> target package.
    pub nodes: Vec<PackageNode>,
    /// Human-readable `Introduced through` chain (`root@ver -> parent@ver -> pkg@ver`).
    pub chain_label: String,
    /// The direct dependency that introduces the vulnerable transitive package (`None` if direct).
    pub direct_parent: Option<PackageNode>,
    /// Exact 1-based line number of the target package in the lockfile.
    pub target_line: Option<u64>,
    /// Whether the target is directly required by a root (as opposed to transitive / indirect).
    pub is_direct: bool,
}

/// A distinct packaged copy of a dependency resolved in a lockfile graph,
/// together with its lockfile location and all root-to-copy dependency paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackagedCopy {
    pub node: PackageNode,
    /// Ecosystem-specific install path inside the lockfile (e.g. `node_modules/pkg-b/node_modules/lodash`).
    pub packaged_location: Option<String>,
    /// Distinct simple dependency paths reaching this exact packaged copy.
    pub paths: Vec<DependencyPath>,
}

/// Summary metrics returned by [`enrich_sca_findings`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScaEnrichStats {
    pub lockfiles_parsed: usize,
    pub findings_enriched: usize,
    pub lines_backfilled: usize,
    pub elapsed_us: u64,
}

/// Parsed dependency graph for a single lockfile.
#[derive(Debug, Clone)]
pub struct LockfileGraph {
    pub ecosystem: LockfileEcosystem,
    pub lockfile_rel_path: String,
    pub nodes: Vec<PackageNode>,
    pub edges: Vec<Vec<usize>>,
    pub roots: Vec<usize>,
    by_name: HashMap<String, Vec<usize>>,
    install_locations: Vec<Option<String>>,
}

impl LockfileGraph {
    fn new(ecosystem: LockfileEcosystem, lockfile_rel_path: &str) -> Self {
        Self {
            ecosystem,
            lockfile_rel_path: lockfile_rel_path.to_owned(),
            nodes: Vec::new(),
            edges: Vec::new(),
            roots: Vec::new(),
            by_name: HashMap::new(),
            install_locations: Vec::new(),
        }
    }

    fn normalize_key(ecosystem: LockfileEcosystem, name: &str) -> String {
        let trimmed = name.trim();
        match ecosystem {
            LockfileEcosystem::Python => normalize_pep503(trimmed),
            _ => trimmed.to_ascii_lowercase(),
        }
    }

    fn add_node(
        &mut self,
        name: String,
        version: String,
        line: Option<u64>,
        is_root: bool,
        is_direct: bool,
    ) -> usize {
        let id = self.nodes.len();
        let key = Self::normalize_key(self.ecosystem, &name);
        self.nodes.push(PackageNode {
            id,
            name,
            version,
            line,
            is_root,
            is_direct,
        });
        self.edges.push(Vec::new());
        self.install_locations.push(None);
        if !key.is_empty() {
            self.by_name.entry(key).or_default().push(id);
        }
        if is_root {
            self.roots.push(id);
        }
        id
    }

    fn add_edge(&mut self, from: usize, to: usize) {
        if from == to || from >= self.edges.len() || to >= self.edges.len() {
            return;
        }
        let adj = &mut self.edges[from];
        if !adj.contains(&to) {
            adj.push(to);
        }
    }

    /// Marks non-root immediate neighbors of all root nodes as `is_direct = true`.
    fn finalize_direct_flags(&mut self) {
        let mut direct_ids = Vec::new();
        for &r in &self.roots {
            if let Some(adj) = self.edges.get(r) {
                for &child in adj {
                    if !self.nodes[child].is_root {
                        direct_ids.push(child);
                    }
                }
            }
        }
        for id in direct_ids {
            self.nodes[id].is_direct = true;
        }
    }

    /// When a lockfile has no explicit workspace root entry (e.g. Yarn classic, `poetry.lock`),
    /// attaches a synthetic `root` vertex to all in-degree-0 packages (or all packages if cyclic).
    fn attach_synthetic_root_if_empty(&mut self, root_name: &str) {
        if !self.roots.is_empty() || self.nodes.is_empty() {
            return;
        }
        let mut in_deg = vec![0usize; self.nodes.len()];
        for adj in &self.edges {
            for &to in adj {
                in_deg[to] += 1;
            }
        }
        let mut top_level: Vec<usize> = in_deg
            .iter()
            .enumerate()
            .filter_map(|(id, &deg)| (deg == 0).then_some(id))
            .collect();
        if top_level.is_empty() {
            top_level = (0..self.nodes.len()).collect();
        }
        let root_id = self.add_node(root_name.to_owned(), String::new(), None, true, false);
        for id in top_level {
            self.add_edge(root_id, id);
            self.nodes[id].is_direct = true;
        }
    }

    /// Look up matching candidate node IDs for `(pkg_name, installed_version)`.
    fn find_target_nodes(&self, pkg_name: &str, version: Option<&str>) -> Vec<usize> {
        let key = Self::normalize_key(self.ecosystem, pkg_name);
        let candidates = self.by_name.get(&key).or_else(|| {
            if self.ecosystem == LockfileEcosystem::Cargo {
                // Cargo allows `_` / `-` equivalence in some scanner outputs.
                let alt = if key.contains('-') {
                    key.replace('-', "_")
                } else {
                    key.replace('_', "-")
                };
                self.by_name.get(&alt)
            } else {
                None
            }
        });
        let Some(ids) = candidates else {
            return Vec::new();
        };
        if let Some(ver) = version.map(str::trim).filter(|v| !v.is_empty()) {
            let norm_ver = ver.strip_prefix('v').unwrap_or(ver);
            let exact: Vec<usize> = ids
                .iter()
                .copied()
                .filter(|&id| {
                    let nv = self.nodes[id].version.trim();
                    let nv_norm = nv.strip_prefix('v').unwrap_or(nv);
                    nv == ver || nv_norm == norm_ver
                })
                .collect();
            if !exact.is_empty() {
                return exact;
            }
        }
        ids.clone()
    }

    /// Computes the shortest installation path from any root node to `pkg_name`
    /// (preferring exact `version` match when provided).
    pub fn shortest_path(&self, pkg_name: &str, version: Option<&str>) -> Option<DependencyPath> {
        let targets = self.find_target_nodes(pkg_name, version);
        if targets.is_empty() {
            return None;
        }
        let target_set: HashSet<usize> = targets.iter().copied().collect();

        // BFS from all root nodes simultaneously to find the shortest path from
        // the closest workspace/project root to any matching target node.
        let mut parent: Vec<Option<usize>> = vec![None; self.nodes.len()];
        let mut visited: Vec<bool> = vec![false; self.nodes.len()];
        let mut queue: VecDeque<usize> = VecDeque::new();

        for &r in &self.roots {
            if r < self.nodes.len() && !visited[r] {
                visited[r] = true;
                if target_set.contains(&r) {
                    let node = self.nodes[r].clone();
                    let label = node.label();
                    let target_line = node.line;
                    return Some(DependencyPath {
                        nodes: vec![node],
                        chain_label: label,
                        direct_parent: None,
                        target_line,
                        is_direct: true,
                    });
                }
                queue.push_back(r);
            }
        }

        let mut reached: Option<usize> = None;
        while let Some(cur) = queue.pop_front() {
            for &next in &self.edges[cur] {
                if !visited[next] {
                    visited[next] = true;
                    parent[next] = Some(cur);
                    if target_set.contains(&next) {
                        reached = Some(next);
                        break;
                    }
                    queue.push_back(next);
                }
            }
            if reached.is_some() {
                break;
            }
        }

        if let Some(target_id) = reached {
            let mut chain_ids = Vec::new();
            let mut cur = Some(target_id);
            while let Some(id) = cur {
                chain_ids.push(id);
                cur = parent[id];
            }
            chain_ids.reverse();

            // If the chain traverses multiple workspace roots (e.g. rootA -> rootB -> dep),
            // trim leading workspace roots so the chain starts at the closest owning root.
            let start_idx = chain_ids
                .iter()
                .rposition(|&id| self.nodes[id].is_root)
                .unwrap_or(0);
            let trimmed_ids = &chain_ids[start_idx..];
            let nodes: Vec<PackageNode> = trimmed_ids
                .iter()
                .map(|&id| self.nodes[id].clone())
                .collect();

            let target_node = nodes.last().expect("non-empty path");
            let target_line = target_node.line;
            let direct_parent = if nodes.len() >= 3 {
                nodes
                    .iter()
                    .take(nodes.len() - 1)
                    .find(|n| !n.is_root)
                    .cloned()
            } else {
                None
            };
            let is_direct = direct_parent.is_none() && target_node.is_direct;

            let chain_label =
                if self.ecosystem == LockfileEcosystem::Go && !is_direct && nodes.len() == 2 {
                    format!("{} -> (indirect) -> {}", nodes[0].label(), nodes[1].label())
                } else {
                    nodes
                        .iter()
                        .map(PackageNode::label)
                        .collect::<Vec<_>>()
                        .join(" -> ")
                };

            return Some(DependencyPath {
                nodes,
                chain_label,
                direct_parent,
                target_line,
                is_direct,
            });
        }

        // Package exists in the lockfile but was unreachable from any root (e.g.
        // orphan/dev-only/incomplete lockfile). Still return its exact line number!
        let fallback_id = targets[0];
        let node = self.nodes[fallback_id].clone();
        let label = node.label();
        let target_line = node.line;
        let is_direct = node.is_direct;
        Some(DependencyPath {
            nodes: vec![node],
            chain_label: label,
            direct_parent: None,
            target_line,
            is_direct,
        })
    }

    /// Return every packaged copy of `pkg_name` present in this lockfile graph,
    /// along with up to `max_paths_per_copy` distinct simple installation paths
    /// from workspace roots to each copy.
    pub fn packaged_copies(&self, pkg_name: &str, max_paths_per_copy: usize) -> Vec<PackagedCopy> {
        let targets = self.find_target_nodes(pkg_name, None);
        if targets.is_empty() {
            return Vec::new();
        }
        let max_paths = max_paths_per_copy.max(1);

        // Build reverse adjacency list so we can enumerate all simple root->target
        // paths cleanly without scanning irrelevant branches of large lockfiles.
        let mut reverse_edges: Vec<Vec<usize>> = vec![Vec::new(); self.nodes.len()];
        for (from, adj) in self.edges.iter().enumerate() {
            for &to in adj {
                if to < reverse_edges.len() {
                    reverse_edges[to].push(from);
                }
            }
        }
        let root_set: HashSet<usize> = self.roots.iter().copied().collect();

        let mut copies = Vec::with_capacity(targets.len());
        for target_id in targets {
            let mut chains: Vec<Vec<usize>> = Vec::new();
            let mut stack: Vec<(usize, Vec<usize>)> = vec![(target_id, vec![target_id])];
            while let Some((cur, path_rev)) = stack.pop() {
                if chains.len() >= max_paths {
                    break;
                }
                if root_set.contains(&cur) {
                    let mut fwd = path_rev;
                    fwd.reverse();
                    chains.push(fwd);
                    continue;
                }
                if path_rev.len() >= MAX_CHAIN_STEPS {
                    continue;
                }
                for &prev in &reverse_edges[cur] {
                    if !path_rev.contains(&prev) {
                        let mut next_path = path_rev.clone();
                        next_path.push(prev);
                        stack.push((prev, next_path));
                    }
                }
            }

            let mut paths = Vec::new();
            let mut seen_labels = HashSet::new();
            for chain_ids in chains {
                let start_idx = chain_ids
                    .iter()
                    .rposition(|&id| self.nodes[id].is_root)
                    .unwrap_or(0);
                let trimmed = &chain_ids[start_idx..];
                let nodes: Vec<PackageNode> =
                    trimmed.iter().map(|&id| self.nodes[id].clone()).collect();
                if nodes.is_empty() {
                    continue;
                }
                let target_node = nodes.last().expect("non-empty path");
                let target_line = target_node.line;
                let direct_parent = if nodes.len() >= 3 {
                    nodes
                        .iter()
                        .take(nodes.len() - 1)
                        .find(|n| !n.is_root)
                        .cloned()
                } else {
                    None
                };
                let is_direct = direct_parent.is_none() && target_node.is_direct;
                let chain_label =
                    if self.ecosystem == LockfileEcosystem::Go && !is_direct && nodes.len() == 2 {
                        format!("{} -> (indirect) -> {}", nodes[0].label(), nodes[1].label())
                    } else {
                        nodes
                            .iter()
                            .map(PackageNode::label)
                            .collect::<Vec<_>>()
                            .join(" -> ")
                    };
                if seen_labels.insert(chain_label.clone()) {
                    paths.push(DependencyPath {
                        nodes,
                        chain_label,
                        direct_parent,
                        target_line,
                        is_direct,
                    });
                }
            }
            paths.sort_by(|a, b| {
                a.nodes
                    .len()
                    .cmp(&b.nodes.len())
                    .then_with(|| a.chain_label.cmp(&b.chain_label))
            });
            if paths.is_empty() {
                let node = self.nodes[target_id].clone();
                let chain_label = node.label();
                let target_line = node.line;
                let is_direct = node.is_direct;
                paths.push(DependencyPath {
                    nodes: vec![node],
                    chain_label,
                    direct_parent: None,
                    target_line,
                    is_direct,
                });
            }

            copies.push(PackagedCopy {
                node: self.nodes[target_id].clone(),
                packaged_location: self.install_locations.get(target_id).cloned().flatten(),
                paths,
            });
        }

        copies.sort_by(|a, b| {
            a.node
                .version
                .cmp(&b.node.version)
                .then_with(|| a.packaged_location.cmp(&b.packaged_location))
                .then_with(|| a.node.line.cmp(&b.node.line))
        });
        copies
    }

    /// Deterministic SHA-256 digest of the canonicalized dependency graph
    /// (ecosystem, lockfile path, sorted package nodes with versions and
    /// install locations, and sorted dependency edges).
    pub fn canonical_graph_digest(&self) -> String {
        let node_desc = |id: usize| -> String {
            let n = &self.nodes[id];
            let loc = self
                .install_locations
                .get(id)
                .and_then(|o| o.as_deref())
                .unwrap_or("");
            format!(
                "{}|{}|{}|{}|{}",
                n.name.to_ascii_lowercase(),
                n.version,
                loc,
                u8::from(n.is_root),
                u8::from(n.is_direct)
            )
        };
        let mut node_rows: Vec<String> = (0..self.nodes.len()).map(node_desc).collect();
        node_rows.sort();
        let mut edge_rows: Vec<String> = Vec::new();
        for (from, adj) in self.edges.iter().enumerate() {
            let f = node_desc(from);
            for &to in adj {
                edge_rows.push(format!("{f}=>{}", node_desc(to)));
            }
        }
        edge_rows.sort();

        let mut hasher = Sha256::new();
        hasher.update(
            format!("{:?}\0{}\0nodes\0", self.ecosystem, self.lockfile_rel_path).as_bytes(),
        );
        for row in &node_rows {
            hasher.update(row.as_bytes());
            hasher.update(b"\n");
        }
        hasher.update(b"edges\0");
        for row in &edge_rows {
            hasher.update(row.as_bytes());
            hasher.update(b"\n");
        }
        hex::encode(hasher.finalize())
    }

    // -----------------------------------------------------------------------
    // 1. Cargo.lock (v3 & v4)
    // -----------------------------------------------------------------------

    /// Parse `Cargo.lock` (v3 & v4) in a single linear pass with exact 1-based line numbers.
    pub fn parse_cargo_lock(rel_path: &str, content: &str) -> Self {
        let mut graph = Self::new(LockfileEcosystem::Cargo, rel_path);

        struct RawPkg {
            name: String,
            version: String,
            has_source: bool,
            line: u64,
            deps: Vec<String>,
        }

        let mut raw_pkgs: Vec<RawPkg> = Vec::new();
        let mut current: Option<RawPkg> = None;
        let mut in_deps = false;

        for (idx, raw_line) in content.lines().enumerate() {
            let line_no = idx as u64 + 1;
            let trimmed = raw_line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if trimmed == "[[package]]" {
                if let Some(pkg) = current.take() {
                    if !pkg.name.is_empty() {
                        raw_pkgs.push(pkg);
                    }
                }
                current = Some(RawPkg {
                    name: String::new(),
                    version: String::new(),
                    has_source: false,
                    line: line_no,
                    deps: Vec::new(),
                });
                in_deps = false;
                continue;
            }
            let Some(pkg) = current.as_mut() else {
                continue;
            };
            if in_deps {
                if let Some(before_close) = trimmed.strip_suffix(']') {
                    extract_quoted_strings(before_close, &mut pkg.deps);
                    in_deps = false;
                } else if trimmed == "]" {
                    in_deps = false;
                } else {
                    extract_quoted_strings(trimmed, &mut pkg.deps);
                }
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("name = ") {
                if let Some(val) = unquote_toml_str(rest) {
                    pkg.name = val.to_owned();
                    pkg.line = line_no;
                }
            } else if let Some(rest) = trimmed.strip_prefix("version = ") {
                if let Some(val) = unquote_toml_str(rest) {
                    pkg.version = val.to_owned();
                }
            } else if trimmed.starts_with("source = ") {
                pkg.has_source = true;
            } else if let Some(rest) = trimmed.strip_prefix("dependencies = [") {
                if let Some(inner) = rest.strip_suffix(']') {
                    extract_quoted_strings(inner, &mut pkg.deps);
                } else {
                    extract_quoted_strings(rest, &mut pkg.deps);
                    in_deps = true;
                }
            }
        }
        if let Some(pkg) = current.take() {
            if !pkg.name.is_empty() {
                raw_pkgs.push(pkg);
            }
        }

        // Map (name, version) -> node_id and name -> Vec<node_id> for edge resolution.
        let mut by_name_ver: HashMap<(String, String), usize> =
            HashMap::with_capacity(raw_pkgs.len());
        for pkg in &raw_pkgs {
            let is_root = !pkg.has_source;
            let id = graph.add_node(
                pkg.name.clone(),
                pkg.version.clone(),
                Some(pkg.line),
                is_root,
                false,
            );
            by_name_ver.insert((pkg.name.to_ascii_lowercase(), pkg.version.clone()), id);
        }

        for (from_id, pkg) in raw_pkgs.iter().enumerate() {
            for dep_spec in &pkg.deps {
                // Formats: `"serde"`, `"syn 2.0.10"`, `"syn 2.0.10 (registry+...)"`
                let mut parts = dep_spec.split_whitespace();
                let Some(dep_name) = parts.next() else {
                    continue;
                };
                let dep_ver = parts.next().filter(|p| !p.starts_with('('));
                let target_id = dep_ver
                    .and_then(|v| {
                        by_name_ver
                            .get(&(dep_name.to_ascii_lowercase(), v.to_owned()))
                            .copied()
                    })
                    .or_else(|| {
                        graph
                            .by_name
                            .get(&dep_name.to_ascii_lowercase())
                            .and_then(|v| v.first().copied())
                    });
                if let Some(to_id) = target_id {
                    graph.add_edge(from_id, to_id);
                }
            }
        }

        if graph.roots.is_empty() {
            graph.attach_synthetic_root_if_empty("workspace");
        } else {
            graph.finalize_direct_flags();
        }
        graph
    }

    // -----------------------------------------------------------------------
    // 2. package-lock.json (v2 & v3, plus v1 fallback)
    // -----------------------------------------------------------------------

    /// Parse `package-lock.json` (v2 & v3, plus v1 fallback) with exact 1-based line numbers.
    pub fn parse_package_lock_json(rel_path: &str, content: &str) -> Self {
        let mut graph = Self::new(LockfileEcosystem::Npm, rel_path);
        let Ok(root_val) = serde_json::from_str::<Value>(content) else {
            return graph;
        };

        // Fast 1-pass line index for `"packages"` object keys (`""` and `"node_modules/..."`).
        let line_map = index_package_lock_lines(content);

        if let Some(packages) = root_val.get("packages").and_then(Value::as_object) {
            let mut key_to_id: HashMap<String, usize> = HashMap::with_capacity(packages.len());
            let mut entries: Vec<(&str, &serde_json::Map<String, Value>)> =
                Vec::with_capacity(packages.len());

            let default_root_name = root_val
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("root");
            let default_root_ver = root_val
                .get("version")
                .and_then(Value::as_str)
                .unwrap_or("");

            for (pkg_key, pkg_val) in packages {
                let Some(obj) = pkg_val.as_object() else {
                    continue;
                };
                let is_node_mod =
                    pkg_key.starts_with("node_modules/") || pkg_key.contains("/node_modules/");
                let is_root = pkg_key.is_empty() || !is_node_mod;
                let name = if pkg_key.is_empty() {
                    obj.get("name")
                        .and_then(Value::as_str)
                        .unwrap_or(default_root_name)
                        .to_owned()
                } else if is_node_mod {
                    extract_npm_pkg_name_from_key(pkg_key)
                } else {
                    obj.get("name")
                        .and_then(Value::as_str)
                        .unwrap_or(pkg_key.as_str())
                        .to_owned()
                };
                let version = obj
                    .get("version")
                    .and_then(Value::as_str)
                    .unwrap_or(if pkg_key.is_empty() {
                        default_root_ver
                    } else {
                        ""
                    })
                    .to_owned();
                let line = line_map.get(pkg_key.as_str()).copied();
                let id = graph.add_node(name, version, line, is_root, false);
                if !pkg_key.is_empty() {
                    graph.install_locations[id] = Some(pkg_key.clone());
                }
                key_to_id.insert(pkg_key.clone(), id);
                entries.push((pkg_key.as_str(), obj));
            }

            // Connect edges following Node's hoisted/nested node_modules resolution algorithm.
            for (pkg_key, obj) in entries {
                let Some(&from_id) = key_to_id.get(pkg_key) else {
                    continue;
                };
                for field in [
                    "dependencies",
                    "devDependencies",
                    "optionalDependencies",
                    "peerDependencies",
                ] {
                    let Some(deps) = obj.get(field).and_then(Value::as_object) else {
                        continue;
                    };
                    for (dep_name, dep_spec_val) in deps {
                        let target_id =
                            resolve_npm_dep_key(pkg_key, dep_name, &key_to_id).or_else(|| {
                                // Handle npm alias specs like `"@typescript/native": "npm:typescript@7.1.2"`.
                                let spec = dep_spec_val.as_str()?;
                                let alias_rest = spec.strip_prefix("npm:")?;
                                let real_name = split_npm_spec_name(alias_rest);
                                resolve_npm_dep_key(pkg_key, real_name, &key_to_id)
                            });
                        if let Some(to_id) = target_id {
                            graph.add_edge(from_id, to_id);
                        }
                    }
                }
            }

            graph.finalize_direct_flags();
            return graph;
        }

        // Fallback: npm lockfile v1 (`dependencies` tree).
        if let Some(deps) = root_val.get("dependencies").and_then(Value::as_object) {
            let root_name = root_val
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("root")
                .to_owned();
            let root_ver = root_val
                .get("version")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned();
            let root_id = graph.add_node(root_name, root_ver, Some(1), true, false);
            let mut top_ids: HashMap<String, usize> = HashMap::new();
            for (name, val) in deps {
                let ver = val
                    .get("version")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let line = line_map.get(name.as_str()).copied();
                let id = graph.add_node(name.clone(), ver, line, false, false);
                top_ids.insert(name.clone(), id);
            }
            let mut has_parent: HashSet<usize> = HashSet::new();
            for (name, val) in deps {
                let Some(&from_id) = top_ids.get(name) else {
                    continue;
                };
                if let Some(reqs) = val.get("requires").and_then(Value::as_object) {
                    for req_name in reqs.keys() {
                        if let Some(&to_id) = top_ids.get(req_name) {
                            graph.add_edge(from_id, to_id);
                            has_parent.insert(to_id);
                        }
                    }
                }
            }
            for &id in top_ids.values() {
                if !has_parent.contains(&id) {
                    graph.add_edge(root_id, id);
                }
            }
            graph.finalize_direct_flags();
        }
        graph
    }

    // -----------------------------------------------------------------------
    // 3. pnpm-lock.yaml (v6 & v9)
    // -----------------------------------------------------------------------

    /// Parse `pnpm-lock.yaml` (v6 & v9) with exact 1-based line numbers.
    pub fn parse_pnpm_lock_yaml(rel_path: &str, content: &str) -> Self {
        let mut graph = Self::new(LockfileEcosystem::Pnpm, rel_path);

        #[derive(Clone, Copy, PartialEq, Eq)]
        enum TopSection {
            None,
            Importers,
            RootDeps,
            Packages,
            Snapshots,
        }

        #[derive(Default)]
        struct PnpmPkg {
            key: String,
            name: String,
            version: String,
            line: u64,
            deps: Vec<(String, String)>,
        }

        struct PnpmImporter {
            name: String,
            line: u64,
            deps: Vec<(String, String)>,
        }

        let mut section = TopSection::None;
        let mut importers: Vec<PnpmImporter> = Vec::new();
        let mut root_deps: Vec<(String, String)> = Vec::new();
        let mut packages: HashMap<String, PnpmPkg> = HashMap::new();
        let mut package_order: Vec<String> = Vec::new();

        let mut cur_importer: Option<usize> = None;
        let mut cur_pkg_key: Option<String> = None;
        let mut in_dep_subblock = false;
        let mut dep_subblock_indent = 0usize;
        let mut cur_importer_dep_name: Option<String> = None;
        let mut cur_importer_dep_indent = 0usize;

        for (idx, raw_line) in content.lines().enumerate() {
            let line_no = idx as u64 + 1;
            let trimmed = raw_line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let indent = leading_spaces(raw_line);

            // Top-level YAML section headers (indent 0).
            if indent == 0 {
                cur_importer = None;
                cur_pkg_key = None;
                in_dep_subblock = false;
                cur_importer_dep_name = None;
                let key = trimmed.trim_end_matches(':').trim_matches(['\'', '"']);
                section = match key {
                    "importers" => TopSection::Importers,
                    "dependencies" | "devDependencies" | "optionalDependencies" => {
                        TopSection::RootDeps
                    }
                    "packages" => TopSection::Packages,
                    "snapshots" => TopSection::Snapshots,
                    _ => TopSection::None,
                };
                continue;
            }

            match section {
                TopSection::RootDeps => {
                    if indent == 2 {
                        cur_importer_dep_name = None;
                        if let Some((k, v)) = split_yaml_key_val(trimmed) {
                            let dep_name = unquote_yaml(k).to_owned();
                            let dep_val = unquote_yaml(v);
                            if !dep_val.is_empty() {
                                root_deps.push((dep_name, dep_val.to_owned()));
                            } else {
                                cur_importer_dep_name = Some(dep_name);
                                cur_importer_dep_indent = indent;
                            }
                        }
                    } else if indent > cur_importer_dep_indent {
                        if let Some(ref dep_name) = cur_importer_dep_name {
                            if let Some((k, v)) = split_yaml_key_val(trimmed) {
                                if k == "version" {
                                    root_deps.push((dep_name.clone(), unquote_yaml(v).to_owned()));
                                }
                            }
                        }
                    }
                }
                TopSection::Importers => {
                    if indent == 2 {
                        in_dep_subblock = false;
                        cur_importer_dep_name = None;
                        let imp_name = unquote_yaml(trimmed.trim_end_matches(':')).to_owned();
                        let imp_idx = importers.len();
                        importers.push(PnpmImporter {
                            name: imp_name,
                            line: line_no,
                            deps: Vec::new(),
                        });
                        cur_importer = Some(imp_idx);
                    } else if indent == 4 {
                        cur_importer_dep_name = None;
                        let sub = unquote_yaml(trimmed.trim_end_matches(':'));
                        in_dep_subblock = matches!(
                            sub,
                            "dependencies" | "devDependencies" | "optionalDependencies"
                        );
                        dep_subblock_indent = indent;
                    } else if in_dep_subblock && indent == 6 {
                        cur_importer_dep_name = None;
                        if let Some(imp_idx) = cur_importer {
                            if let Some((k, v)) = split_yaml_key_val(trimmed) {
                                let dep_name = unquote_yaml(k).to_owned();
                                let dep_val = unquote_yaml(v);
                                if !dep_val.is_empty() {
                                    importers[imp_idx].deps.push((dep_name, dep_val.to_owned()));
                                } else {
                                    cur_importer_dep_name = Some(dep_name);
                                    cur_importer_dep_indent = indent;
                                }
                            }
                        }
                    } else if in_dep_subblock && indent > cur_importer_dep_indent {
                        if let (Some(imp_idx), Some(ref dep_name)) =
                            (cur_importer, &cur_importer_dep_name)
                        {
                            if let Some((k, v)) = split_yaml_key_val(trimmed) {
                                if k == "version" {
                                    importers[imp_idx]
                                        .deps
                                        .push((dep_name.clone(), unquote_yaml(v).to_owned()));
                                }
                            }
                        }
                    }
                }
                TopSection::Packages | TopSection::Snapshots => {
                    if indent == 2 {
                        in_dep_subblock = false;
                        let raw_key = trimmed.trim_end_matches(':');
                        let key = unquote_yaml(raw_key).to_owned();
                        let (name, version) = parse_pnpm_pkg_key(&key);
                        if !name.is_empty() {
                            let canonical = format!("{name}@{version}");
                            let entry = packages.entry(canonical.clone()).or_insert_with(|| {
                                package_order.push(canonical.clone());
                                PnpmPkg {
                                    key: key.clone(),
                                    name,
                                    version,
                                    line: line_no,
                                    deps: Vec::new(),
                                }
                            });
                            // Prefer `packages:` line number if `snapshots:` came after or vice versa.
                            if section == TopSection::Packages {
                                entry.line = line_no;
                            }
                            cur_pkg_key = Some(canonical);
                        } else {
                            cur_pkg_key = None;
                        }
                    } else if indent == 4 {
                        let sub = unquote_yaml(trimmed.trim_end_matches(':'));
                        in_dep_subblock = matches!(sub, "dependencies" | "optionalDependencies");
                        dep_subblock_indent = indent;
                    } else if in_dep_subblock && indent > dep_subblock_indent {
                        if let Some(ref pk) = cur_pkg_key {
                            if let Some((k, v)) = split_yaml_key_val(trimmed) {
                                let dep_name = unquote_yaml(k).to_owned();
                                let dep_ver = strip_pnpm_peer_suffix(unquote_yaml(v)).to_owned();
                                if let Some(pkg) = packages.get_mut(pk) {
                                    pkg.deps.push((dep_name, dep_ver));
                                }
                            }
                        }
                    }
                }
                TopSection::None => {}
            }
        }

        // Materialize package nodes.
        let mut canonical_to_id: HashMap<String, usize> =
            HashMap::with_capacity(package_order.len());
        for canon in &package_order {
            if let Some(pkg) = packages.get(canon) {
                let id = graph.add_node(
                    pkg.name.clone(),
                    pkg.version.clone(),
                    Some(pkg.line),
                    false,
                    false,
                );
                canonical_to_id.insert(canon.clone(), id);
                canonical_to_id.insert(pkg.key.clone(), id);
            }
        }

        let resolve_pnpm_dep = |graph: &LockfileGraph,
                                canonical_to_id: &HashMap<String, usize>,
                                dep_name: &str,
                                dep_ver_raw: &str|
         -> Option<usize> {
            let clean_ver = strip_pnpm_peer_suffix(dep_ver_raw);
            let k1 = format!("{dep_name}@{clean_ver}");
            if let Some(&id) = canonical_to_id.get(&k1) {
                return Some(id);
            }
            if let Some(&id) = canonical_to_id.get(dep_ver_raw) {
                return Some(id);
            }
            // Sometimes `dep_ver_raw` is `/pkg@1.2.3` or `pkg@1.2.3`.
            let (parsed_n, parsed_v) = parse_pnpm_pkg_key(dep_ver_raw);
            if !parsed_n.is_empty() {
                let k2 = format!("{parsed_n}@{parsed_v}");
                if let Some(&id) = canonical_to_id.get(&k2) {
                    return Some(id);
                }
            }
            graph
                .by_name
                .get(&dep_name.to_ascii_lowercase())
                .and_then(|ids| ids.first().copied())
        };

        // Connect package -> dependency edges.
        for canon in &package_order {
            let Some(&from_id) = canonical_to_id.get(canon) else {
                continue;
            };
            if let Some(pkg) = packages.get(canon) {
                for (dep_name, dep_ver) in &pkg.deps {
                    if let Some(to_id) =
                        resolve_pnpm_dep(&graph, &canonical_to_id, dep_name, dep_ver)
                    {
                        graph.add_edge(from_id, to_id);
                    }
                }
            }
        }

        // Materialize importer root nodes and direct edges.
        if !importers.is_empty() {
            for imp in importers {
                let label = if imp.name == "." {
                    "root".to_owned()
                } else {
                    imp.name
                };
                let root_id = graph.add_node(label, String::new(), Some(imp.line), true, false);
                for (dep_name, dep_ver) in imp.deps {
                    if let Some(to_id) =
                        resolve_pnpm_dep(&graph, &canonical_to_id, &dep_name, &dep_ver)
                    {
                        graph.add_edge(root_id, to_id);
                    }
                }
            }
            graph.finalize_direct_flags();
        } else if !root_deps.is_empty() {
            let root_id = graph.add_node("root".to_owned(), String::new(), Some(1), true, false);
            for (dep_name, dep_ver) in root_deps {
                if let Some(to_id) = resolve_pnpm_dep(&graph, &canonical_to_id, &dep_name, &dep_ver)
                {
                    graph.add_edge(root_id, to_id);
                }
            }
            graph.finalize_direct_flags();
        } else {
            graph.attach_synthetic_root_if_empty("root");
        }

        graph
    }

    // -----------------------------------------------------------------------
    // 4. yarn.lock (Classic v1 & Berry v2/v3/v4)
    // -----------------------------------------------------------------------

    /// Parse `yarn.lock` (Yarn Classic v1 & Yarn Berry v2/v3/v4) with exact 1-based line numbers.
    pub fn parse_yarn_lock(rel_path: &str, content: &str) -> Self {
        let mut graph = Self::new(LockfileEcosystem::Yarn, rel_path);

        struct YarnEntry {
            name: String,
            version: String,
            line: u64,
            is_workspace: bool,
            specs: Vec<String>,
            deps: Vec<(String, String)>,
        }

        let mut entries: Vec<YarnEntry> = Vec::new();
        let mut current: Option<YarnEntry> = None;
        let mut in_deps = false;
        let mut skip_metadata = false;

        for (idx, raw_line) in content.lines().enumerate() {
            let line_no = idx as u64 + 1;
            let trimmed = raw_line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let indent = leading_spaces(raw_line);

            if indent == 0 {
                if let Some(ent) = current.take() {
                    if !ent.name.is_empty() {
                        entries.push(ent);
                    }
                }
                in_deps = false;
                if trimmed.starts_with("__metadata:") {
                    skip_metadata = true;
                    continue;
                }
                skip_metadata = false;
                let header = trimmed.trim_end_matches(':');
                let specs = split_yarn_header_specs(header);
                let first_spec = specs.first().map(String::as_str).unwrap_or("");
                let is_workspace = specs.iter().any(|s| s.contains("@workspace:"));
                let name = extract_yarn_pkg_name(first_spec);
                if !name.is_empty() {
                    current = Some(YarnEntry {
                        name,
                        version: String::new(),
                        line: line_no,
                        is_workspace,
                        specs,
                        deps: Vec::new(),
                    });
                }
                continue;
            }

            if skip_metadata {
                continue;
            }
            let Some(ent) = current.as_mut() else {
                continue;
            };

            if indent <= 2 {
                in_deps = false;
                if let Some(rest) = trimmed
                    .strip_prefix("version:")
                    .or_else(|| trimmed.strip_prefix("version "))
                {
                    ent.version = unquote_yaml(rest).to_owned();
                } else if matches!(
                    trimmed,
                    "dependencies:" | "optionalDependencies:" | "devDependencies:"
                ) {
                    in_deps = true;
                }
            } else if in_deps {
                // Classic: `foo "^1.2.3"` or `"@scope/foo" "^1.2.3"`
                // Berry:   `foo: "npm:^1.2.3"` or `"@scope/foo": ^1.2.3`
                if let Some((dep_name, dep_range)) = parse_yarn_dep_line(trimmed) {
                    ent.deps.push((dep_name, dep_range));
                }
            }
        }
        if let Some(ent) = current.take() {
            if !ent.name.is_empty() {
                entries.push(ent);
            }
        }

        let mut spec_to_id: HashMap<String, usize> = HashMap::new();
        for ent in &entries {
            let id = graph.add_node(
                ent.name.clone(),
                ent.version.clone(),
                Some(ent.line),
                ent.is_workspace,
                false,
            );
            for spec in &ent.specs {
                spec_to_id.insert(spec.clone(), id);
                let normalized = normalize_yarn_spec(spec);
                spec_to_id.insert(normalized, id);
            }
        }

        for (from_id, ent) in entries.iter().enumerate() {
            for (dep_name, dep_range) in &ent.deps {
                let exact = format!("{dep_name}@{dep_range}");
                let normalized = normalize_yarn_spec(&exact);
                let berry_npm = format!("{dep_name}@npm:{dep_range}");
                let target_id = spec_to_id
                    .get(&exact)
                    .or_else(|| spec_to_id.get(&normalized))
                    .or_else(|| spec_to_id.get(&berry_npm))
                    .copied()
                    .or_else(|| {
                        graph
                            .by_name
                            .get(&dep_name.to_ascii_lowercase())
                            .and_then(|v| v.first().copied())
                    });
                if let Some(to_id) = target_id {
                    graph.add_edge(from_id, to_id);
                }
            }
        }

        if graph.roots.is_empty() {
            graph.attach_synthetic_root_if_empty("root");
        } else {
            graph.finalize_direct_flags();
        }
        graph
    }

    // -----------------------------------------------------------------------
    // 5. go.mod & go.sum
    // -----------------------------------------------------------------------

    /// Parse `go.mod` (and optional `go.sum` for additional indirect modules / line numbers),
    /// distinguishing direct `require` vs `// indirect` modules.
    pub fn parse_go_mod_and_sum(rel_path: &str, go_mod: &str, go_sum: Option<&str>) -> Self {
        let mut graph = Self::new(LockfileEcosystem::Go, rel_path);

        let mut root_name = "go-module".to_owned();
        let mut root_line = Some(1u64);
        let mut in_require_block = false;
        let mut reqs: Vec<(String, String, u64, bool)> = Vec::new(); // (mod, ver, line, is_direct)

        for (idx, raw_line) in go_mod.lines().enumerate() {
            let line_no = idx as u64 + 1;
            let is_indirect = raw_line.contains("// indirect");
            let code = raw_line.split("//").next().unwrap_or("").trim();
            if code.is_empty() {
                continue;
            }
            if let Some(rest) = code.strip_prefix("module ") {
                let name = rest.trim().trim_matches('"');
                if !name.is_empty() {
                    root_name = name.to_owned();
                    root_line = Some(line_no);
                }
                continue;
            }
            if in_require_block {
                if code == ")" {
                    in_require_block = false;
                    continue;
                }
                let mut parts = code.split_whitespace();
                if let (Some(mod_path), Some(ver)) = (parts.next(), parts.next()) {
                    reqs.push((
                        mod_path.trim_matches('"').to_owned(),
                        ver.to_owned(),
                        line_no,
                        !is_indirect,
                    ));
                }
                continue;
            }
            if let Some(rest) = code.strip_prefix("require") {
                let after = rest.trim();
                if after.starts_with('(') {
                    in_require_block = true;
                } else if !after.is_empty() {
                    let mut parts = after.split_whitespace();
                    if let (Some(mod_path), Some(ver)) = (parts.next(), parts.next()) {
                        reqs.push((
                            mod_path.trim_matches('"').to_owned(),
                            ver.to_owned(),
                            line_no,
                            !is_indirect,
                        ));
                    }
                }
            }
        }

        let root_id = graph.add_node(root_name, String::new(), root_line, true, false);
        let mut seen: HashSet<(String, String)> = HashSet::new();
        for (mod_path, ver, line_no, is_direct) in reqs {
            let key = (mod_path.to_ascii_lowercase(), ver.clone());
            if seen.insert(key) {
                let id = graph.add_node(mod_path, ver, Some(line_no), false, is_direct);
                graph.add_edge(root_id, id);
            }
        }

        // Supplement with `go.sum` entries not present in `go.mod` (marked indirect).
        if let Some(sum_text) = go_sum {
            for (idx, raw_line) in sum_text.lines().enumerate() {
                let line_no = idx as u64 + 1;
                let trimmed = raw_line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let mut parts = trimmed.split_whitespace();
                let (Some(mod_path), Some(raw_ver)) = (parts.next(), parts.next()) else {
                    continue;
                };
                let ver = raw_ver.strip_suffix("/go.mod").unwrap_or(raw_ver);
                let key = (mod_path.to_ascii_lowercase(), ver.to_owned());
                if seen.insert(key) {
                    let use_line = rel_path.ends_with("go.sum").then_some(line_no);
                    let id =
                        graph.add_node(mod_path.to_owned(), ver.to_owned(), use_line, false, false);
                    graph.add_edge(root_id, id);
                }
            }
        }

        graph
    }

    // -----------------------------------------------------------------------
    // 6. Python (`requirements*.txt`, `poetry.lock`, `uv.lock`)
    // -----------------------------------------------------------------------

    /// Parse `requirements*.txt` with exact 1-based line numbers.
    pub fn parse_requirements_txt(rel_path: &str, content: &str) -> Self {
        let mut graph = Self::new(LockfileEcosystem::Python, rel_path);
        let root_id = graph.add_node("root".to_owned(), String::new(), Some(1), true, false);

        for (idx, raw_line) in content.lines().enumerate() {
            let line_no = idx as u64 + 1;
            let without_comment = raw_line.split('#').next().unwrap_or("").trim();
            if without_comment.is_empty()
                || without_comment.starts_with('-')
                || without_comment.starts_with("http://")
                || without_comment.starts_with("https://")
                || without_comment.starts_with("git+")
            {
                continue;
            }
            // Strip environment markers (`; python_version < "3.12"`) and trailing `\`.
            let spec = without_comment
                .split(';')
                .next()
                .unwrap_or("")
                .trim_end_matches('\\')
                .trim();
            if spec.is_empty() {
                continue;
            }
            let (name, version) = parse_python_requirement_spec(spec);
            if !name.is_empty() {
                let id = graph.add_node(name, version, Some(line_no), false, true);
                graph.add_edge(root_id, id);
            }
        }
        graph
    }

    /// Parse `poetry.lock` with exact 1-based line numbers and `[package.dependencies]` edges.
    pub fn parse_poetry_lock(rel_path: &str, content: &str) -> Self {
        let mut graph = Self::new(LockfileEcosystem::Python, rel_path);

        struct PoetryPkg {
            name: String,
            version: String,
            line: u64,
            deps: Vec<String>,
        }

        let mut pkgs: Vec<PoetryPkg> = Vec::new();
        let mut current: Option<PoetryPkg> = None;
        let mut in_pkg_deps = false;
        let mut in_other_subtable = false;

        for (idx, raw_line) in content.lines().enumerate() {
            let line_no = idx as u64 + 1;
            let trimmed = raw_line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if trimmed == "[[package]]" {
                if let Some(pkg) = current.take() {
                    if !pkg.name.is_empty() {
                        pkgs.push(pkg);
                    }
                }
                current = Some(PoetryPkg {
                    name: String::new(),
                    version: String::new(),
                    line: line_no,
                    deps: Vec::new(),
                });
                in_pkg_deps = false;
                in_other_subtable = false;
                continue;
            }
            if trimmed.starts_with('[') {
                in_pkg_deps = trimmed == "[package.dependencies]";
                in_other_subtable = !in_pkg_deps;
                continue;
            }
            let Some(pkg) = current.as_mut() else {
                continue;
            };
            if in_pkg_deps {
                if let Some((k, _)) = trimmed.split_once('=') {
                    let dep = k.trim().trim_matches(['"', '\'']);
                    if !dep.is_empty() && !dep.eq_ignore_ascii_case("python") {
                        pkg.deps.push(dep.to_owned());
                    }
                }
            } else if !in_other_subtable {
                if let Some(rest) = trimmed.strip_prefix("name = ") {
                    if let Some(v) = unquote_toml_str(rest) {
                        pkg.name = v.to_owned();
                        pkg.line = line_no;
                    }
                } else if let Some(rest) = trimmed.strip_prefix("version = ") {
                    if let Some(v) = unquote_toml_str(rest) {
                        pkg.version = v.to_owned();
                    }
                }
            }
        }
        if let Some(pkg) = current.take() {
            if !pkg.name.is_empty() {
                pkgs.push(pkg);
            }
        }

        for pkg in &pkgs {
            graph.add_node(
                pkg.name.clone(),
                pkg.version.clone(),
                Some(pkg.line),
                false,
                false,
            );
        }
        for (from_id, pkg) in pkgs.iter().enumerate() {
            for dep in &pkg.deps {
                let norm = normalize_pep503(dep);
                if let Some(to_id) = graph.by_name.get(&norm).and_then(|v| v.first().copied()) {
                    graph.add_edge(from_id, to_id);
                }
            }
        }
        graph.attach_synthetic_root_if_empty("root");
        graph
    }

    /// Parse `uv.lock` with exact 1-based line numbers, workspace roots, and dependency edges.
    pub fn parse_uv_lock(rel_path: &str, content: &str) -> Self {
        let mut graph = Self::new(LockfileEcosystem::Python, rel_path);

        struct UvPkg {
            name: String,
            version: String,
            line: u64,
            is_root: bool,
            deps: Vec<String>,
        }

        let mut pkgs: Vec<UvPkg> = Vec::new();
        let mut current: Option<UvPkg> = None;
        let mut in_deps_array = false;
        let mut in_dev_deps_section = false;

        for (idx, raw_line) in content.lines().enumerate() {
            let line_no = idx as u64 + 1;
            let trimmed = raw_line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            if trimmed == "[[package]]" {
                if let Some(pkg) = current.take() {
                    if !pkg.name.is_empty() {
                        pkgs.push(pkg);
                    }
                }
                current = Some(UvPkg {
                    name: String::new(),
                    version: String::new(),
                    line: line_no,
                    is_root: false,
                    deps: Vec::new(),
                });
                in_deps_array = false;
                in_dev_deps_section = false;
                continue;
            }
            if trimmed.starts_with('[') {
                in_deps_array = false;
                in_dev_deps_section = trimmed == "[package.dev-dependencies]"
                    || trimmed == "[package.optional-dependencies]";
                continue;
            }
            let Some(pkg) = current.as_mut() else {
                continue;
            };
            if in_deps_array {
                extract_uv_dep_names(trimmed, &mut pkg.deps);
                if trimmed.ends_with(']') {
                    in_deps_array = false;
                }
                continue;
            }
            if in_dev_deps_section {
                if let Some((_, rhs)) = trimmed.split_once('=') {
                    let rhs = rhs.trim();
                    extract_uv_dep_names(rhs, &mut pkg.deps);
                    if rhs.starts_with('[') && !rhs.ends_with(']') {
                        in_deps_array = true;
                    }
                }
                continue;
            }
            if let Some(rest) = trimmed.strip_prefix("name = ") {
                if let Some(v) = unquote_toml_str(rest) {
                    pkg.name = v.to_owned();
                    pkg.line = line_no;
                }
            } else if let Some(rest) = trimmed.strip_prefix("version = ") {
                if let Some(v) = unquote_toml_str(rest) {
                    pkg.version = v.to_owned();
                }
            } else if let Some(rest) = trimmed.strip_prefix("source = ") {
                if rest.contains("virtual =") || rest.contains("editable =") {
                    pkg.is_root = true;
                }
            } else if let Some(rest) = trimmed.strip_prefix("dependencies = [") {
                extract_uv_dep_names(rest, &mut pkg.deps);
                if !rest.trim_end().ends_with(']') {
                    in_deps_array = true;
                }
            }
        }
        if let Some(pkg) = current.take() {
            if !pkg.name.is_empty() {
                pkgs.push(pkg);
            }
        }

        for pkg in &pkgs {
            graph.add_node(
                pkg.name.clone(),
                pkg.version.clone(),
                Some(pkg.line),
                pkg.is_root,
                false,
            );
        }
        for (from_id, pkg) in pkgs.iter().enumerate() {
            for dep in &pkg.deps {
                let norm = normalize_pep503(dep);
                if let Some(to_id) = graph.by_name.get(&norm).and_then(|v| v.first().copied()) {
                    graph.add_edge(from_id, to_id);
                }
            }
        }
        if graph.roots.is_empty() {
            graph.attach_synthetic_root_if_empty("root");
        } else {
            graph.finalize_direct_flags();
        }
        graph
    }

    /// Dispatch a Python lockfile by filename (`requirements*.txt`, `poetry.lock`, `uv.lock`).
    pub fn parse_python_lockfile(rel_path: &str, content: &str) -> Self {
        let fname = Path::new(rel_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        if fname == "poetry.lock" {
            Self::parse_poetry_lock(rel_path, content)
        } else if fname == "uv.lock" {
            Self::parse_uv_lock(rel_path, content)
        } else {
            Self::parse_requirements_txt(rel_path, content)
        }
    }
}

// ---------------------------------------------------------------------------
// Parsing helpers
// ---------------------------------------------------------------------------

fn leading_spaces(line: &str) -> usize {
    line.bytes().take_while(|b| *b == b' ').count()
}

fn unquote_toml_str(raw: &str) -> Option<&str> {
    let t = raw.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        Some(&t[1..t.len() - 1])
    } else {
        None
    }
}

fn extract_quoted_strings(line: &str, out: &mut Vec<String>) {
    let bytes = line.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let start = i + 1;
            i = start;
            while i < bytes.len() && bytes[i] != b'"' {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    i += 2;
                } else {
                    i += 1;
                }
            }
            if i < bytes.len() && i > start {
                out.push(line[start..i].to_owned());
            }
        }
        i += 1;
    }
}

fn unquote_yaml(raw: &str) -> &str {
    let t = raw.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        &t[1..t.len() - 1]
    } else {
        t
    }
}

fn split_yaml_key_val(line: &str) -> Option<(&str, &str)> {
    let bytes = line.as_bytes();
    let mut in_quote: Option<u8> = None;
    for i in 0..bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == q {
                in_quote = None;
            }
        } else if b == b'\'' || b == b'"' {
            in_quote = Some(b);
        } else if b == b':' && (i + 1 == bytes.len() || bytes[i + 1].is_ascii_whitespace()) {
            return Some((line[..i].trim(), line[i + 1..].trim()));
        }
    }
    None
}

fn index_package_lock_lines(content: &str) -> HashMap<&str, u64> {
    let mut map = HashMap::new();
    let mut in_packages = false;
    let mut packages_indent: Option<usize> = None;
    for (idx, line) in content.lines().enumerate() {
        let line_no = idx as u64 + 1;
        let trimmed = line.trim();
        if !in_packages {
            if trimmed.starts_with("\"packages\"") && trimmed.contains('{') {
                in_packages = true;
                packages_indent = Some(leading_spaces(line));
            }
            continue;
        }
        let indent = leading_spaces(line);
        if let Some(pi) = packages_indent {
            if indent <= pi && trimmed.starts_with('}') {
                in_packages = false;
                continue;
            }
        }
        if let Some(rest) = trimmed.strip_prefix('"') {
            if let Some(end_q) = rest.find("\":") {
                let key = &rest[..end_q];
                if key.is_empty()
                    || key.starts_with("node_modules/")
                    || key.contains("/node_modules/")
                    || (packages_indent.is_some_and(|pi| indent == pi + 2)
                        && rest[end_q + 2..].trim_start().starts_with('{'))
                {
                    map.entry(key).or_insert(line_no);
                }
            }
        }
    }
    map
}

fn extract_npm_pkg_name_from_key(pkg_key: &str) -> String {
    if let Some(pos) = pkg_key.rfind("node_modules/") {
        pkg_key[pos + "node_modules/".len()..].to_owned()
    } else {
        pkg_key.to_owned()
    }
}

fn split_npm_spec_name(spec: &str) -> &str {
    if let Some(rest) = spec.strip_prefix('@') {
        if let Some(slash) = rest.find('/') {
            let after_slash = &rest[slash + 1..];
            if let Some(at) = after_slash.find('@') {
                return &spec[..1 + slash + 1 + at];
            }
        }
        spec
    } else {
        spec.split('@').next().unwrap_or(spec)
    }
}

/// Resolve an npm dependency `dep_name` from `pkg_key` using Node's nested/hoisted lookup.
fn resolve_npm_dep_key(
    pkg_key: &str,
    dep_name: &str,
    key_to_id: &HashMap<String, usize>,
) -> Option<usize> {
    if !pkg_key.is_empty() {
        let nested = format!("{pkg_key}/node_modules/{dep_name}");
        if let Some(&id) = key_to_id.get(&nested) {
            return Some(id);
        }
        // Walk up ancestor `node_modules/` scopes.
        let mut cursor = pkg_key;
        while let Some(pos) = cursor.rfind("/node_modules/") {
            let parent = &cursor[..pos];
            let candidate = format!("{parent}/node_modules/{dep_name}");
            if let Some(&id) = key_to_id.get(&candidate) {
                return Some(id);
            }
            cursor = parent;
        }
    }
    let hoisted = format!("node_modules/{dep_name}");
    key_to_id.get(&hoisted).copied()
}

fn strip_pnpm_peer_suffix(raw: &str) -> &str {
    raw.split('(').next().unwrap_or(raw).trim()
}

fn parse_pnpm_pkg_key(raw: &str) -> (String, String) {
    let trimmed = strip_pnpm_peer_suffix(raw).trim_start_matches('/');
    if trimmed.is_empty() {
        return (String::new(), String::new());
    }
    // pnpm v6/v9: `@scope/pkg@1.2.3` or `pkg@1.2.3` or `@scope/pkg/1.2.3`
    let search_start = if trimmed.starts_with('@') { 1 } else { 0 };
    if let Some(rel_at) = trimmed[search_start..].find('@') {
        let idx = search_start + rel_at;
        return (trimmed[..idx].to_owned(), trimmed[idx + 1..].to_owned());
    }
    if let Some(slash) = trimmed.rfind('/') {
        let ver_candidate = &trimmed[slash + 1..];
        if ver_candidate
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit())
        {
            return (trimmed[..slash].to_owned(), ver_candidate.to_owned());
        }
    }
    (trimmed.to_owned(), String::new())
}

fn split_yarn_header_specs(header: &str) -> Vec<String> {
    let mut specs = Vec::new();
    let mut cur = String::new();
    let mut in_quote: Option<char> = None;
    for ch in header.chars() {
        if let Some(q) = in_quote {
            if ch == q {
                in_quote = None;
            } else {
                cur.push(ch);
            }
        } else if ch == '"' || ch == '\'' {
            in_quote = Some(ch);
        } else if ch == ',' {
            let s = cur.trim();
            if !s.is_empty() {
                specs.push(s.to_owned());
            }
            cur.clear();
        } else {
            cur.push(ch);
        }
    }
    let s = cur.trim();
    if !s.is_empty() {
        specs.push(s.to_owned());
    }
    specs
}

fn extract_yarn_pkg_name(spec: &str) -> String {
    let t = spec.trim();
    let search_start = if t.starts_with('@') { 1 } else { 0 };
    if let Some(rel_at) = t[search_start..].find('@') {
        t[..search_start + rel_at].to_owned()
    } else {
        t.to_owned()
    }
}

fn normalize_yarn_spec(spec: &str) -> String {
    let t = spec.trim();
    let search_start = if t.starts_with('@') { 1 } else { 0 };
    if let Some(rel_at) = t[search_start..].find('@') {
        let idx = search_start + rel_at;
        let name = &t[..idx];
        let range = &t[idx + 1..];
        let clean_range = range.strip_prefix("npm:").unwrap_or(range);
        format!("{name}@{clean_range}")
    } else {
        t.to_owned()
    }
}

fn parse_yarn_dep_line(trimmed: &str) -> Option<(String, String)> {
    // Berry: `foo: "npm:^1.0.0"` or `"@scope/foo": ^1.0.0`
    if let Some((k, v)) = split_yaml_key_val(trimmed) {
        let name = unquote_yaml(k).to_owned();
        let range = unquote_yaml(v).to_owned();
        if !name.is_empty() && !range.is_empty() {
            return Some((name, range));
        }
    }
    // Classic: `"@scope/foo" "^1.0.0"` or `foo "^1.0.0"`
    let (name_raw, rest) = if let Some(after_q) = trimmed.strip_prefix('"') {
        let end_q = after_q.find('"')?;
        (&after_q[..end_q], after_q[end_q + 1..].trim())
    } else {
        let ws = trimmed.find(char::is_whitespace)?;
        (&trimmed[..ws], trimmed[ws..].trim())
    };
    let name = unquote_yaml(name_raw).to_owned();
    let range = unquote_yaml(rest).to_owned();
    (!name.is_empty() && !range.is_empty()).then_some((name, range))
}

fn normalize_pep503(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut prev_dash = false;
    for ch in name.trim().chars() {
        if matches!(ch, '-' | '_' | '.') {
            if !prev_dash && !out.is_empty() {
                out.push('-');
                prev_dash = true;
            }
        } else {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

fn parse_python_requirement_spec(spec: &str) -> (String, String) {
    // Strip extras: `requests[security]==2.31.0` -> `requests`, `2.31.0`
    let op_pos = spec
        .find("==")
        .or_else(|| spec.find(">="))
        .or_else(|| spec.find("<="))
        .or_else(|| spec.find("~="))
        .or_else(|| spec.find("!="))
        .or_else(|| spec.find("==="));
    let (name_part, ver_part) = match op_pos {
        Some(pos) => {
            let rest = spec[pos..]
                .trim_start_matches(['=', '>', '<', '~', '!'])
                .trim();
            let ver = rest
                .split([',', ' '])
                .next()
                .unwrap_or("")
                .trim()
                .to_owned();
            (&spec[..pos], ver)
        }
        None => (spec, String::new()),
    };
    let base_name = name_part.split('[').next().unwrap_or("").trim().to_owned();
    (base_name, ver_part)
}

fn extract_uv_dep_names(text: &str, out: &mut Vec<String>) {
    let mut cursor = text;
    while let Some(pos) = cursor.find("name = ") {
        let after = &cursor[pos + "name = ".len()..];
        let trimmed = after.trim_start();
        if let Some(quote) = trimmed
            .as_bytes()
            .first()
            .copied()
            .filter(|b| *b == b'"' || *b == b'\'')
        {
            let rest = &trimmed[1..];
            if let Some(end_q) = rest.find(quote as char) {
                let dep = rest[..end_q].trim();
                if !dep.is_empty() {
                    out.push(dep.to_owned());
                }
                cursor = &rest[end_q + 1..];
                continue;
            }
        }
        break;
    }
}

// ---------------------------------------------------------------------------
// Finding enrichment
// ---------------------------------------------------------------------------

/// Format Snyk-style direct-parent upgrade guidance from a resolved [`DependencyPath`].
pub fn format_upgrade_guidance(
    dep_path: &DependencyPath,
    pkg_name: &str,
    installed: Option<&str>,
    fixed: Option<&str>,
) -> String {
    let installed_suffix = installed
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|v| format!("@{v}"))
        .unwrap_or_default();
    let fixed_clean = fixed.map(str::trim).filter(|s| !s.is_empty());

    let raw = if let Some(parent) = &dep_path.direct_parent {
        match fixed_clean {
            Some(fix_v) => format!(
                "Upgrade direct dependency {} (brings in {}{} via {}; fixed in {}).",
                parent.label(),
                pkg_name,
                installed_suffix,
                dep_path.chain_label,
                fix_v
            ),
            None => format!(
                "Review direct dependency {} (brings in {}{} via {}; no fixed version published yet).",
                parent.label(),
                pkg_name,
                installed_suffix,
                dep_path.chain_label
            ),
        }
    } else if !dep_path.is_direct {
        match (installed.map(str::trim).filter(|s| !s.is_empty()), fixed_clean) {
            (Some(inst), Some(fix_v)) => format!(
                "Indirect dependency: upgrade {pkg_name} from {inst} to {fix_v} (via {}).",
                dep_path.chain_label
            ),
            (None, Some(fix_v)) => format!(
                "Indirect dependency: upgrade {pkg_name} to {fix_v} (via {}).",
                dep_path.chain_label
            ),
            (_, None) => format!(
                "Indirect dependency: review {pkg_name}{installed_suffix} (via {}; check for a patched release or replacement).",
                dep_path.chain_label
            ),
        }
    } else {
        match (installed.map(str::trim).filter(|s| !s.is_empty()), fixed_clean) {
            (Some(inst), Some(fix_v)) => {
                format!("Direct dependency: upgrade {pkg_name} from {inst} to {fix_v}.")
            }
            (None, Some(fix_v)) => format!("Direct dependency: upgrade {pkg_name} to {fix_v}."),
            (_, None) => format!(
                "Direct dependency: {pkg_name}{installed_suffix} has no fixed version published yet; check for a mitigation or replacement."
            ),
        }
    };
    text(&raw, MAX_FIX_LEN)
}

pub(crate) fn lockfile_kind_for_name(file_name: &str) -> Option<LockfileEcosystem> {
    let lower = file_name.to_ascii_lowercase();
    if lower == "cargo.lock" {
        Some(LockfileEcosystem::Cargo)
    } else if lower == "package-lock.json" || lower == "npm-shrinkwrap.json" {
        Some(LockfileEcosystem::Npm)
    } else if lower == "pnpm-lock.yaml" {
        Some(LockfileEcosystem::Pnpm)
    } else if lower == "yarn.lock" {
        Some(LockfileEcosystem::Yarn)
    } else if lower == "go.mod" || lower == "go.sum" {
        Some(LockfileEcosystem::Go)
    } else if lower == "poetry.lock"
        || lower == "uv.lock"
        || (lower.starts_with("requirements") && lower.ends_with(".txt"))
    {
        Some(LockfileEcosystem::Python)
    } else {
        None
    }
}

/// Resolve the lockfile path on disk for an SCA finding (checking the finding's own
/// path, sibling lockfiles in the same directory, and ancestor directories up to `root`).
fn is_safe_relative_path(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && !path.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
}

/// Verify that `abs_path` is a non-symlink regular file strictly contained inside
/// `root_canon` and return its canonical path and metadata.
fn contained_regular_file(
    root_canon: &Path,
    abs_path: &Path,
) -> Option<(PathBuf, std::fs::Metadata)> {
    let sym_meta = std::fs::symlink_metadata(abs_path).ok()?;
    if sym_meta.file_type().is_symlink() || !sym_meta.is_file() {
        return None;
    }
    let file_canon = std::fs::canonicalize(abs_path).ok()?;
    if !file_canon.starts_with(root_canon) {
        return None;
    }
    Some((file_canon, sym_meta))
}

pub(crate) fn safe_read_contained_lockfile(root_canon: &Path, abs_path: &Path) -> Option<String> {
    let (file_canon, sym_meta) = contained_regular_file(root_canon, abs_path)?;
    if sym_meta.len() == 0 || sym_meta.len() > MAX_LOCKFILE_BYTES {
        return None;
    }
    std::fs::read_to_string(&file_canon).ok()
}

fn resolve_lockfile_for_finding(
    root: &Path,
    root_canon: &Path,
    finding_rel_path: &str,
) -> Option<(String, PathBuf, LockfileEcosystem)> {
    let rel = Path::new(finding_rel_path);
    if !is_safe_relative_path(rel) {
        return None;
    }
    let fname = rel.file_name().and_then(|n| n.to_str()).unwrap_or("");
    let lower = fname.to_ascii_lowercase();

    // 1. Direct lockfile match (for `go.sum`, prefer sibling `go.mod` if present so
    //    we distinguish direct vs `// indirect` modules accurately).
    if lower == "go.sum" {
        let dir = rel.parent().unwrap_or_else(|| Path::new(""));
        let go_mod_rel = if dir.as_os_str().is_empty() {
            "go.mod".to_owned()
        } else {
            format!("{}/go.mod", dir.to_string_lossy().replace('\\', "/"))
        };
        let go_mod_abs = root.join(&go_mod_rel);
        if contained_regular_file(root_canon, &go_mod_abs).is_some() {
            return Some((go_mod_rel, go_mod_abs, LockfileEcosystem::Go));
        }
    }
    if let Some(eco) = lockfile_kind_for_name(fname) {
        let abs = root.join(rel);
        if contained_regular_file(root_canon, &abs).is_some() {
            return Some((finding_rel_path.to_owned(), abs, eco));
        }
    }

    // 2. Manifest -> sibling/ancestor lockfile lookup.
    let candidates: &[(&str, LockfileEcosystem)] = match lower.as_str() {
        "cargo.toml" => &[("Cargo.lock", LockfileEcosystem::Cargo)],
        "package.json" => &[
            ("package-lock.json", LockfileEcosystem::Npm),
            ("pnpm-lock.yaml", LockfileEcosystem::Pnpm),
            ("yarn.lock", LockfileEcosystem::Yarn),
        ],
        "pyproject.toml" | "setup.py" | "setup.cfg" | "pipfile" | "pipfile.lock" => &[
            ("uv.lock", LockfileEcosystem::Python),
            ("poetry.lock", LockfileEcosystem::Python),
            ("requirements.txt", LockfileEcosystem::Python),
        ],
        _ => return None,
    };

    let mut cur_dir = rel.parent();
    while let Some(dir) = cur_dir {
        for &(cand_name, eco) in candidates {
            let cand_rel = if dir.as_os_str().is_empty() {
                cand_name.to_owned()
            } else {
                format!("{}/{cand_name}", dir.to_string_lossy().replace('\\', "/"))
            };
            let cand_abs = root.join(&cand_rel);
            if contained_regular_file(root_canon, &cand_abs).is_some() {
                return Some((cand_rel, cand_abs, eco));
            }
        }
        cur_dir = dir.parent();
    }
    None
}

pub(crate) fn load_lockfile_graph(
    root_canon: &Path,
    rel_path: &str,
    abs_path: &Path,
    eco: LockfileEcosystem,
) -> Option<LockfileGraph> {
    let content = safe_read_contained_lockfile(root_canon, abs_path)?;
    let graph = match eco {
        LockfileEcosystem::Cargo => LockfileGraph::parse_cargo_lock(rel_path, &content),
        LockfileEcosystem::Npm => LockfileGraph::parse_package_lock_json(rel_path, &content),
        LockfileEcosystem::Pnpm => LockfileGraph::parse_pnpm_lock_yaml(rel_path, &content),
        LockfileEcosystem::Yarn => LockfileGraph::parse_yarn_lock(rel_path, &content),
        LockfileEcosystem::Go => {
            if rel_path.ends_with("go.sum") {
                LockfileGraph::parse_go_mod_and_sum(rel_path, "", Some(&content))
            } else {
                let sum_path = abs_path.with_file_name("go.sum");
                let sum_content = safe_read_contained_lockfile(root_canon, &sum_path);
                LockfileGraph::parse_go_mod_and_sum(rel_path, &content, sum_content.as_deref())
            }
        }
        LockfileEcosystem::Python => LockfileGraph::parse_python_lockfile(rel_path, &content),
    };
    (!graph.nodes.is_empty()).then_some(graph)
}

fn build_chain_reach_steps(
    graph: &LockfileGraph,
    dep_path: &DependencyPath,
) -> (Vec<ReachStep>, bool) {
    let truncated = dep_path.nodes.len() > MAX_CHAIN_STEPS;
    let selected: Vec<&PackageNode> = if truncated {
        dep_path
            .nodes
            .iter()
            .take(MAX_CHAIN_STEPS - 1)
            .chain(dep_path.nodes.last())
            .collect()
    } else {
        dep_path.nodes.iter().collect()
    };
    let emitted = selected.len();
    let steps = selected
        .into_iter()
        .enumerate()
        .map(|(i, node)| {
            let symbol = if i + 1 == emitted {
                // Final emitted hop is always the target package and carries the full
                // `Introduced through` chain for UI display, even when truncated.
                format!("{} (via {})", node.label(), dep_path.chain_label)
            } else {
                node.label()
            };
            ReachStep {
                root_index: None,
                symbol: Some(text(&symbol, 240)),
                path: Some(graph.lockfile_rel_path.clone()),
                line: node.line,
            }
        })
        .collect();
    (steps, truncated)
}

/// Enrich SCA (`Check::Vulnerability`) findings with dependency-path chains,
/// exact lockfile line numbers, and direct-parent upgrade guidance.
///
/// Preserves any existing `ReachState::Called` / `ReachState::FlowReported`
/// call-graph proofs (e.g. from `govulncheck`) without overwriting them.
pub fn enrich_sca_findings(roots: &[PathBuf], findings: &mut [Finding]) -> ScaEnrichStats {
    let started = Instant::now();
    let mut stats = ScaEnrichStats::default();
    if findings.is_empty() {
        return stats;
    }

    let mut root_lookup: HashMap<String, PathBuf> = HashMap::new();
    for r in roots {
        let key = crate::consensus::normalize_root(&r.to_string_lossy());
        root_lookup.insert(key, r.clone());
    }
    let mut root_canon_cache: HashMap<String, Option<PathBuf>> = HashMap::new();

    // Cache parsed graphs by `(root_key, lockfile_rel_path)` so each lockfile is parsed once.
    let mut cache: HashMap<(String, String), Option<LockfileGraph>> = HashMap::new();

    for finding in findings.iter_mut() {
        if finding.check != Check::Vulnerability {
            continue;
        }
        let Some(pkg_name) = finding
            .package_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };

        let root_key = crate::consensus::normalize_root(&finding.root);
        let root_path = root_lookup
            .get(&root_key)
            .cloned()
            .unwrap_or_else(|| PathBuf::from(&finding.root));
        if !root_path.is_dir() {
            continue;
        }
        let Some(root_canon) = root_canon_cache
            .entry(root_key.clone())
            .or_insert_with(|| std::fs::canonicalize(&root_path).ok())
            .clone()
        else {
            continue;
        };

        let rel_norm = crate::consensus::normalize_path(&finding.path);
        let Some((lock_rel, lock_abs, eco)) =
            resolve_lockfile_for_finding(&root_path, &root_canon, &rel_norm)
        else {
            continue;
        };

        let cache_key = (root_key, lock_rel.clone());
        let graph_opt = cache.entry(cache_key).or_insert_with(|| {
            let parsed = load_lockfile_graph(&root_canon, &lock_rel, &lock_abs, eco);
            if parsed.is_some() {
                stats.lockfiles_parsed += 1;
            }
            parsed
        });
        let Some(graph) = graph_opt.as_ref() else {
            continue;
        };

        let Some(dep_path) = graph.shortest_path(pkg_name, finding.installed_version.as_deref())
        else {
            continue;
        };

        // 1. Backfill exact 1-based lockfile line number ONLY when the finding itself
        //    points to the same lockfile (never overwrite a sibling manifest's line
        //    such as `package.json`, `Cargo.toml`, or `go.sum` with the lockfile's line).
        let lock_rel_norm = crate::consensus::normalize_path(&lock_rel);
        if finding.line.is_none() && lock_rel_norm == rel_norm {
            if let Some(line) = dep_path.target_line {
                finding.line = Some(line);
                finding.end_line = Some(line);
                stats.lines_backfilled += 1;
            }
        }

        // 2. Enrich `Finding.reachability` while preserving `ReachState::Called` / `FlowReported`.
        let (chain_steps, chain_truncated) = build_chain_reach_steps(graph, &dep_path);
        match finding.reachability.as_mut() {
            Some(existing) => {
                let preserve_call_graph = matches!(
                    existing.state,
                    ReachState::Called | ReachState::FlowReported
                ) && !existing.steps.is_empty();
                if !preserve_call_graph && existing.steps.is_empty() {
                    existing.steps = chain_steps;
                    existing.truncated |= chain_truncated;
                }
            }
            None => {
                finding.reachability = Some(Reachability {
                    state: ReachState::DependencyOnly,
                    steps: chain_steps,
                    truncated: chain_truncated,
                });
            }
        }

        // 3. Enrich `Finding.fix` with direct-parent upgrade guidance (idempotent).
        let guidance = format_upgrade_guidance(
            &dep_path,
            pkg_name,
            finding.installed_version.as_deref(),
            finding.fixed_version.as_deref(),
        );
        if !finding.fix.contains(&dep_path.chain_label)
            && !finding.fix.starts_with("Direct dependency:")
            && !finding.fix.starts_with("Upgrade direct dependency")
            && !finding.fix.starts_with("Review direct dependency")
            && !finding.fix.starts_with("Indirect dependency:")
        {
            finding.fix = guidance;
        }

        stats.findings_enriched += 1;
    }

    stats.elapsed_us = started.elapsed().as_micros() as u64;
    stats
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Severity;

    fn make_sca_finding(
        root: &Path,
        path: &str,
        pkg: &str,
        installed: &str,
        fixed: Option<&str>,
    ) -> Finding {
        Finding {
            sarif_source: None,
            fingerprint: format!("fp-{pkg}-{installed}"),
            engine: "trivy".into(),
            check: Check::Vulnerability,
            severity: Severity::High,
            root: root.to_string_lossy().into_owned(),
            path: path.into(),
            line: None,
            end_line: None,
            rule: "CVE-2025-1234".into(),
            title: format!("Vulnerability in {pkg}"),
            description: format!("{pkg} {installed} is vulnerable."),
            fix: fixed
                .map(|f| format!("Update {pkg} to {f}."))
                .unwrap_or_default(),
            cve_ids: vec!["CVE-2025-1234".into()],
            cwe_ids: Vec::new(),
            package_name: Some(pkg.into()),
            installed_version: Some(installed.into()),
            fixed_version: fixed.map(str::to_owned),
            references: Vec::new(),
            original_severity: None,
            relevance: None,
            mitigation_reason: None,
            reachability: Some(Reachability {
                state: ReachState::DependencyOnly,
                steps: Vec::new(),
                truncated: false,
            }),
            suppressions: Vec::new(),
        }
    }

    #[test]
    fn parses_cargo_lock_v4_and_resolves_workspace_to_transitive_path() {
        let lock = r#"# This file is automatically @generated by Cargo.
version = 4

[[package]]
name = "my-app"
version = "0.1.0"
dependencies = [
 "reqwest",
]

[[package]]
name = "reqwest"
version = "0.12.5"
source = "registry+https://github.com/rust-lang/crates.io-index"
dependencies = [
 "hyper 1.4.0",
]

[[package]]
name = "hyper"
version = "1.4.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
dependencies = [
 "h2",
]

[[package]]
name = "h2"
version = "0.4.5"
source = "registry+https://github.com/rust-lang/crates.io-index"
"#;
        let g = LockfileGraph::parse_cargo_lock("Cargo.lock", lock);
        let path = g.shortest_path("h2", Some("0.4.5")).expect("h2 path");
        assert_eq!(
            path.chain_label,
            "my-app@0.1.0 -> reqwest@0.12.5 -> hyper@1.4.0 -> h2@0.4.5"
        );
        assert_eq!(path.direct_parent.as_ref().unwrap().name, "reqwest");
        assert_eq!(path.target_line, Some(28));
        assert!(!path.is_direct);

        let direct = g.shortest_path("reqwest", Some("0.12.5")).expect("reqwest");
        assert!(direct.is_direct);
        assert!(direct.direct_parent.is_none());
        assert_eq!(
            format_upgrade_guidance(&path, "h2", Some("0.4.5"), Some("0.4.6")),
            "Upgrade direct dependency reqwest@0.12.5 (brings in h2@0.4.5 via my-app@0.1.0 -> reqwest@0.12.5 -> hyper@1.4.0 -> h2@0.4.5; fixed in 0.4.6)."
        );
    }

    #[test]
    fn parses_package_lock_v3_including_nested_node_modules() {
        let lock = r#"{
  "name": "web-app",
  "version": "1.0.0",
  "lockfileVersion": 3,
  "packages": {
    "": {
      "name": "web-app",
      "version": "1.0.0",
      "dependencies": {
        "outer-pkg": "^2.0.0"
      }
    },
    "node_modules/outer-pkg": {
      "version": "2.1.0",
      "dependencies": {
        "inner-vuln": "^1.0.0"
      }
    },
    "node_modules/outer-pkg/node_modules/inner-vuln": {
      "version": "1.0.4"
    },
    "node_modules/inner-vuln": {
      "version": "2.0.0"
    }
  }
}"#;
        let g = LockfileGraph::parse_package_lock_json("package-lock.json", lock);
        let p = g
            .shortest_path("inner-vuln", Some("1.0.4"))
            .expect("nested inner-vuln");
        assert_eq!(
            p.chain_label,
            "web-app@1.0.0 -> outer-pkg@2.1.0 -> inner-vuln@1.0.4"
        );
        assert_eq!(p.direct_parent.as_ref().unwrap().name, "outer-pkg");
        assert_eq!(p.target_line, Some(19));
    }

    #[test]
    fn parses_pnpm_lock_yaml_v9_and_v6() {
        let pnpm_v9 = r#"lockfileVersion: '9.0'

importers:
  .:
    dependencies:
      vite:
        specifier: ^6.0.0
        version: 6.1.0

packages:
  vite@6.1.0:
    resolution: {integrity: sha512-aaa}
  esbuild@0.24.0:
    resolution: {integrity: sha512-bbb}
  fflate@0.8.3:
    resolution: {integrity: sha512-ccc}

snapshots:
  vite@6.1.0:
    dependencies:
      esbuild: 0.24.0
  esbuild@0.24.0:
    dependencies:
      fflate: 0.8.3
  fflate@0.8.3: {}
"#;
        let g = LockfileGraph::parse_pnpm_lock_yaml("pnpm-lock.yaml", pnpm_v9);
        let p = g.shortest_path("fflate", Some("0.8.3")).expect("fflate");
        assert_eq!(
            p.chain_label,
            "root -> vite@6.1.0 -> esbuild@0.24.0 -> fflate@0.8.3"
        );
        assert_eq!(p.direct_parent.as_ref().unwrap().name, "vite");
        assert_eq!(p.target_line, Some(15));
    }

    #[test]
    fn parses_yarn_lock_classic_and_berry() {
        let yarn_classic = r#"# yarn lockfile v1

"express@^4.18.0":
  version "4.18.2"
  dependencies:
    qs "6.11.0"

qs@6.11.0:
  version "6.11.0"
  dependencies:
    side-channel "^1.0.4"

side-channel@^1.0.4:
  version "1.0.6"
"#;
        let g = LockfileGraph::parse_yarn_lock("yarn.lock", yarn_classic);
        let p = g
            .shortest_path("side-channel", Some("1.0.6"))
            .expect("side-channel");
        assert_eq!(
            p.chain_label,
            "root -> express@4.18.2 -> qs@6.11.0 -> side-channel@1.0.6"
        );
        assert_eq!(p.direct_parent.as_ref().unwrap().name, "express");
        assert_eq!(p.target_line, Some(13));

        let yarn_berry = r#"__metadata:
  version: 8

"my-app@workspace:.":
  version: 0.0.0-use.local
  dependencies:
    axios: "npm:^1.6.0"

"axios@npm:^1.6.0":
  version: 1.6.2
  dependencies:
    follow-redirects: "npm:^1.15.0"

"follow-redirects@npm:^1.15.0":
  version: 1.15.2
"#;
        let g2 = LockfileGraph::parse_yarn_lock("yarn.lock", yarn_berry);
        let p2 = g2
            .shortest_path("follow-redirects", Some("1.15.2"))
            .expect("follow-redirects");
        assert_eq!(
            p2.chain_label,
            "my-app@0.0.0-use.local -> axios@1.6.2 -> follow-redirects@1.15.2"
        );
        assert_eq!(p2.direct_parent.as_ref().unwrap().name, "axios");
        assert_eq!(p2.target_line, Some(14));
    }

    #[test]
    fn parses_go_mod_and_go_sum_distinguishing_direct_vs_indirect() {
        let go_mod = r#"module github.com/acme/service

go 1.23

require (
	github.com/gin-gonic/gin v1.10.0
	golang.org/x/net v0.21.0 // indirect
)
"#;
        let go_sum = "golang.org/x/crypto v0.19.0 h1:abc=\n";
        let g = LockfileGraph::parse_go_mod_and_sum("go.mod", go_mod, Some(go_sum));

        let direct = g
            .shortest_path("github.com/gin-gonic/gin", Some("v1.10.0"))
            .expect("gin");
        assert!(direct.is_direct);
        assert_eq!(direct.target_line, Some(6));
        assert_eq!(
            direct.chain_label,
            "github.com/acme/service -> github.com/gin-gonic/gin@v1.10.0"
        );

        let indirect = g
            .shortest_path("golang.org/x/net", Some("0.21.0"))
            .expect("x/net");
        assert!(!indirect.is_direct);
        assert_eq!(indirect.target_line, Some(7));
        assert!(indirect.chain_label.contains("(indirect)"));
    }

    #[test]
    fn parses_python_requirements_poetry_and_uv_lockfiles() {
        let reqs =
            "# prod deps\nDjango==4.2.1\nurllib3[socks]==1.26.15 ; python_version >= '3.8'\n";
        let g_req = LockfileGraph::parse_python_lockfile("requirements.txt", reqs);
        let p_req = g_req
            .shortest_path("urllib3", Some("1.26.15"))
            .expect("urllib3");
        assert!(p_req.is_direct);
        assert_eq!(p_req.target_line, Some(3));

        let poetry = r#"[[package]]
name = "requests"
version = "2.31.0"

[package.dependencies]
urllib3 = ">=1.21.1,<3"

[[package]]
name = "urllib3"
version = "1.26.15"
"#;
        let g_poetry = LockfileGraph::parse_python_lockfile("poetry.lock", poetry);
        let p_poetry = g_poetry
            .shortest_path("urllib3", Some("1.26.15"))
            .expect("poetry urllib3");
        assert_eq!(
            p_poetry.chain_label,
            "root -> requests@2.31.0 -> urllib3@1.26.15"
        );
        assert_eq!(p_poetry.direct_parent.as_ref().unwrap().name, "requests");
        assert_eq!(p_poetry.target_line, Some(9));

        let uv = r#"version = 1

[[package]]
name = "my-api"
version = "0.1.0"
source = { virtual = "." }
dependencies = [
    { name = "fastapi" },
]

[[package]]
name = "fastapi"
version = "0.115.0"
dependencies = [
    { name = "starlette" },
]

[[package]]
name = "starlette"
version = "0.40.0"
"#;
        let g_uv = LockfileGraph::parse_python_lockfile("uv.lock", uv);
        let p_uv = g_uv
            .shortest_path("starlette", Some("0.40.0"))
            .expect("uv starlette");
        assert_eq!(
            p_uv.chain_label,
            "my-api@0.1.0 -> fastapi@0.115.0 -> starlette@0.40.0"
        );
        assert_eq!(p_uv.direct_parent.as_ref().unwrap().name, "fastapi");
        assert_eq!(p_uv.target_line, Some(19));
    }

    #[test]
    fn enrich_preserves_govulncheck_called_state_and_enriches_dependency_only() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("go.mod"),
            "module example.com/app\n\ngo 1.23\n\nrequire golang.org/x/net v0.21.0 // indirect\n",
        )
        .unwrap();

        let mut called = make_sca_finding(
            dir.path(),
            "go.mod",
            "golang.org/x/net",
            "v0.21.0",
            Some("v0.23.0"),
        );
        called.reachability = Some(Reachability {
            state: ReachState::Called,
            steps: vec![ReachStep {
                root_index: None,
                symbol: Some("example.com/app.main".into()),
                path: None,
                line: None,
            }],
            truncated: false,
        });

        let dep_only = make_sca_finding(
            dir.path(),
            "go.mod",
            "golang.org/x/net",
            "v0.21.0",
            Some("v0.23.0"),
        );

        let mut findings = vec![called, dep_only];
        let stats = enrich_sca_findings(&[dir.path().to_path_buf()], &mut findings);
        assert_eq!(stats.lockfiles_parsed, 1);
        assert_eq!(stats.findings_enriched, 2);
        assert_eq!(stats.lines_backfilled, 2);

        // `ReachState::Called` and its call-graph step MUST be preserved!
        let r0 = findings[0].reachability.as_ref().unwrap();
        assert_eq!(r0.state, ReachState::Called);
        assert_eq!(r0.steps[0].symbol.as_deref(), Some("example.com/app.main"));
        assert!(findings[0].fix.contains("Indirect dependency:"));

        // `DependencyOnly` receives lockfile chain steps + exact line number.
        let r1 = findings[1].reachability.as_ref().unwrap();
        assert_eq!(r1.state, ReachState::DependencyOnly);
        assert!(!r1.steps.is_empty());
        assert_eq!(findings[1].line, Some(5));
        assert!(findings[1].fix.contains("(indirect)"));
    }

    #[test]
    fn parses_real_otto_os_ui_package_lock_fflate_and_picomatch() {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let lock_path = repo_root.join("ui").join("package-lock.json");
        if !lock_path.is_file() {
            return;
        }
        let content = std::fs::read_to_string(&lock_path).unwrap();
        let started = Instant::now();
        let g = LockfileGraph::parse_package_lock_json("ui/package-lock.json", &content);
        let parse_ms = started.elapsed().as_secs_f64() * 1000.0;

        let fflate = g
            .shortest_path("fflate", Some("0.8.3"))
            .expect("fflate@0.8.3 in ui/package-lock.json");
        // Scratches now imports fflate, even though @types/three also pulls it in.
        assert_eq!(fflate.nodes.len(), 2);
        assert!(fflate.is_direct);
        assert!(fflate.direct_parent.is_none());
        assert!(fflate.target_line.is_some());

        let picomatch = g
            .shortest_path("picomatch", Some("4.0.7"))
            .expect("picomatch@4.0.7 in ui/package-lock.json");
        assert!(
            picomatch.nodes.len() >= 3,
            "picomatch must be transitive: {:?}",
            picomatch
        );
        assert!(picomatch.direct_parent.is_some());
        assert!(picomatch.target_line.is_some());

        let mut f = make_sca_finding(
            repo_root,
            "ui/package-lock.json",
            "fflate",
            "0.8.3",
            Some("0.8.4"),
        );
        let stats = enrich_sca_findings(&[repo_root.to_path_buf()], std::slice::from_mut(&mut f));
        assert_eq!(stats.findings_enriched, 1);
        assert_eq!(
            f.fix,
            "Direct dependency: upgrade fflate from 0.8.3 to 0.8.4."
        );
        assert_eq!(f.line, fflate.target_line);
        eprintln!(
            "ui/package-lock.json DAG: {} nodes parsed in {:.2}ms | fflate: {} (line {:?}) | picomatch: {} (line {:?})",
            g.nodes.len(),
            parse_ms,
            fflate.chain_label,
            fflate.target_line,
            picomatch.chain_label,
            picomatch.target_line
        );
    }

    #[test]
    fn parses_real_otto_os_cargo_lock_under_50ms() {
        let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap();
        let lock_path = repo_root.join("Cargo.lock");
        if !lock_path.is_file() {
            return;
        }
        let content = std::fs::read_to_string(&lock_path).unwrap();
        let started = Instant::now();
        let g = LockfileGraph::parse_cargo_lock("Cargo.lock", &content);
        let lookup = g
            .shortest_path("memchr", None)
            .expect("memchr in Cargo.lock");
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        assert!(g.nodes.len() > 200, "expected full workspace graph");
        assert!(lookup.target_line.is_some());
        assert!(
            lookup.nodes.len() >= 2,
            "expected root -> ... -> memchr chain: {:?}",
            lookup
        );
        eprintln!(
            "Cargo.lock DAG: {} nodes, {} roots built + BFS lookup in {:.2}ms | memchr: {} (line {:?})",
            g.nodes.len(),
            g.roots.len(),
            elapsed_ms,
            lookup.chain_label,
            lookup.target_line
        );
        assert!(
            elapsed_ms < 50.0,
            "Cargo.lock DAG build + BFS took {elapsed_ms:.2}ms (budget: <50ms)"
        );
    }

    #[test]
    fn sibling_manifest_finding_does_not_overwrite_line_with_lockfile_line() {
        let dir = tempfile::tempdir().unwrap();
        let pkg_json = r#"{"name":"web","version":"1.0.0","dependencies":{"express":"^4.18.0"}}"#;
        let pkg_lock = r#"{
  "name": "web",
  "version": "1.0.0",
  "lockfileVersion": 3,
  "packages": {
    "": {
      "name": "web",
      "version": "1.0.0",
      "dependencies": { "express": "^4.18.0" }
    },
    "node_modules/express": {
      "version": "4.18.2",
      "dependencies": { "qs": "6.11.0" }
    },
    "node_modules/qs": {
      "version": "6.11.0"
    }
  }
}"#;
        std::fs::write(dir.path().join("package.json"), pkg_json).unwrap();
        std::fs::write(dir.path().join("package-lock.json"), pkg_lock).unwrap();

        // Finding reported against `package.json` must NOT receive `package-lock.json`'s line,
        // while its ReachStep chain accurately cites `package-lock.json` + exact target line.
        let mut manifest_finding =
            make_sca_finding(dir.path(), "package.json", "qs", "6.11.0", Some("6.11.2"));
        let mut lockfile_finding = make_sca_finding(
            dir.path(),
            "package-lock.json",
            "qs",
            "6.11.0",
            Some("6.11.2"),
        );

        let mut findings = vec![manifest_finding.clone(), lockfile_finding.clone()];
        let stats = enrich_sca_findings(&[dir.path().to_path_buf()], &mut findings);
        manifest_finding = findings[0].clone();
        lockfile_finding = findings[1].clone();

        assert_eq!(stats.findings_enriched, 2);
        assert_eq!(stats.lines_backfilled, 1);
        assert_eq!(
            manifest_finding.line, None,
            "package.json line must not be overwritten with package-lock.json line"
        );
        assert_eq!(manifest_finding.end_line, None);
        let reach = manifest_finding.reachability.as_ref().unwrap();
        assert_eq!(reach.steps.len(), 3);
        assert_eq!(
            reach.steps.last().unwrap().path.as_deref(),
            Some("package-lock.json")
        );
        assert!(reach.steps.last().unwrap().line.is_some());

        // Finding directly on `package-lock.json` DOES backfill its exact line.
        assert_eq!(lockfile_finding.line, reach.steps.last().unwrap().line);
    }

    #[test]
    fn truncated_dependency_chain_preserves_target_and_via_summary() {
        let mut graph = LockfileGraph::new(LockfileEcosystem::Npm, "package-lock.json");
        let total_nodes = MAX_CHAIN_STEPS + 6;
        let mut nodes = Vec::with_capacity(total_nodes);
        for i in 0..total_nodes {
            let name = format!("pkg-{i:02}");
            let ver = "1.0.0".to_owned();
            let id = graph.add_node(
                name.clone(),
                ver.clone(),
                Some((i + 1) as u64),
                i == 0,
                i == 1,
            );
            if i > 0 {
                graph.add_edge(i - 1, id);
            }
            nodes.push(graph.nodes[id].clone());
        }
        let chain_label = nodes
            .iter()
            .map(PackageNode::label)
            .collect::<Vec<_>>()
            .join(" -> ");
        let dep_path = DependencyPath {
            target_line: nodes.last().and_then(|n| n.line),
            direct_parent: Some(nodes[1].clone()),
            nodes,
            chain_label,
            is_direct: false,
        };

        let (steps, truncated) = build_chain_reach_steps(&graph, &dep_path);
        assert!(truncated);
        assert_eq!(steps.len(), MAX_CHAIN_STEPS);
        let last = steps.last().expect("non-empty steps");
        let sym = last.symbol.as_deref().unwrap_or("");
        assert!(
            sym.starts_with(&format!("pkg-{:02}@1.0.0 (via ", total_nodes - 1)),
            "truncated chain final step must preserve target + (via ...) summary, got: {sym}"
        );
        assert_eq!(last.line, Some(total_nodes as u64));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlink_and_out_of_root_lockfiles() {
        use std::os::unix::fs::symlink;

        let outside = tempfile::tempdir().unwrap();
        let workspace = tempfile::tempdir().unwrap();
        let external_lock = outside.path().join("Cargo.lock");
        std::fs::write(
            &external_lock,
            r#"version = 4
[[package]]
name = "victim"
version = "0.1.0"
dependencies = ["evil"]

[[package]]
name = "evil"
version = "1.0.0"
source = "registry+https://github.com/rust-lang/crates.io-index"
"#,
        )
        .unwrap();

        // 1. Direct symlink lockfile inside workspace pointing outside.
        symlink(&external_lock, workspace.path().join("Cargo.lock")).unwrap();
        let mut f_sym = make_sca_finding(
            workspace.path(),
            "Cargo.lock",
            "evil",
            "1.0.0",
            Some("1.0.1"),
        );

        // 2. Parent-traversal finding path attempting to escape workspace root.
        let mut f_escape = make_sca_finding(
            workspace.path(),
            "../Cargo.lock",
            "evil",
            "1.0.0",
            Some("1.0.1"),
        );

        // 3. Symlinked subdirectory containing a real lockfile outside workspace.
        symlink(outside.path(), workspace.path().join("linked-sub")).unwrap();
        let mut f_sub = make_sca_finding(
            workspace.path(),
            "linked-sub/Cargo.lock",
            "evil",
            "1.0.0",
            Some("1.0.1"),
        );

        let mut findings = vec![f_sym.clone(), f_escape.clone(), f_sub.clone()];
        let stats = enrich_sca_findings(&[workspace.path().to_path_buf()], &mut findings);
        f_sym = findings[0].clone();
        f_escape = findings[1].clone();
        f_sub = findings[2].clone();

        assert_eq!(stats.lockfiles_parsed, 0);
        assert_eq!(stats.findings_enriched, 0);
        assert!(f_sym.reachability.as_ref().unwrap().steps.is_empty());
        assert!(f_escape.reachability.as_ref().unwrap().steps.is_empty());
        assert!(f_sub.reachability.as_ref().unwrap().steps.is_empty());
    }
}
