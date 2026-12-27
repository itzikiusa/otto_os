//! Native, zero-external-dependency multi-ecosystem lockfile & manifest dependency-path DAG.
//!
//! Parses lockfiles and manifests across **12 major ecosystems**:
//! 1. **Cargo** (`Cargo.lock` v3 & v4 + sibling `Cargo.toml` dev-dep classification)
//! 2. **npm** (`package-lock.json` v1/v2/v3, `npm-shrinkwrap.json`, `package.json` fallback)
//! 3. **pnpm** (`pnpm-lock.yaml` v6 & v9)
//! 4. **Yarn** (`yarn.lock` Classic v1 & Berry v2/v3/v4 + sibling `package.json`)
//! 5. **Bun** (`bun.lock` JSONC v1)
//! 6. **Go** (`go.mod` & `go.sum`)
//! 7. **Python** (`requirements*.txt`, `poetry.lock`, `uv.lock`, `Pipfile.lock`, `pyproject.toml`)
//! 8. **Maven** (`pom.xml` with `<properties>` interpolation & `<dependencyManagement>`)
//! 9. **Gradle** (`gradle.lockfile`, `build.gradle`, `build.gradle.kts`)
//! 10. **NuGet / .NET** (`packages.lock.json`, `*.csproj`)
//! 11. **Ruby** (`Gemfile.lock` + optional `Gemfile`)
//! 12. **PHP** (`composer.lock`, `composer.json`)
//!
//! For every SCA vulnerability finding (`Check::Vulnerability`), resolves the
//! shortest installation path (`root -> direct@ver -> ... -> vulnerable@ver`),
//! exact 1-based lockfile/manifest line number, dev-dependency classification,
//! and direct-parent upgrade guidance, enriching `Finding.reachability`
//! (preserving existing `ReachState::Called` call-graph proofs from `govulncheck`)
//! and `Finding.fix` without changing the serialized `Finding` JSON schema.

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Component, Path, PathBuf};
use std::time::Instant;

use serde_json::Value;

use crate::report::text;
use crate::{Check, Finding, ReachState, ReachStep, Reachability};

const MAX_LOCKFILE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_CHAIN_STEPS: usize = 24;
const MAX_FIX_LEN: usize = 600;

/// Supported SCA lockfile / manifest ecosystems.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LockfileEcosystem {
    Cargo,
    Npm,
    Pnpm,
    Yarn,
    Bun,
    Go,
    Python,
    Maven,
    Gradle,
    NuGet,
    Ruby,
    Php,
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
    /// True when the package is only used for development or testing.
    pub is_dev: bool,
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
        self.add_node_with_dev(name, version, line, is_root, is_direct, false)
    }

    fn add_node_with_dev(
        &mut self,
        name: String,
        version: String,
        line: Option<u64>,
        is_root: bool,
        is_direct: bool,
        is_dev: bool,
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
            is_dev,
        });
        self.edges.push(Vec::new());
        if !key.is_empty() {
            self.by_name.entry(key).or_default().push(id);
        }
        if is_root {
            self.roots.push(id);
        }
        id
    }

    /// Marks non-root nodes reachable from `prod_seeds` as production (`is_dev = false`),
    /// and any non-root node reachable ONLY from `dev_seeds` (or not reachable from `prod_seeds`
    /// when dev edges exist) as `is_dev = true`.
    fn propagate_dev_flags(&mut self, prod_seeds: &[usize], dev_seeds: &[usize]) {
        if prod_seeds.is_empty() && dev_seeds.is_empty() {
            return;
        }
        let mut prod_reachable = vec![false; self.nodes.len()];
        let mut queue = VecDeque::new();
        for &id in prod_seeds {
            if id < self.nodes.len() && !prod_reachable[id] {
                prod_reachable[id] = true;
                queue.push_back(id);
            }
        }
        while let Some(cur) = queue.pop_front() {
            for &next in &self.edges[cur] {
                if !prod_reachable[next] {
                    prod_reachable[next] = true;
                    queue.push_back(next);
                }
            }
        }

        let mut dev_reachable = vec![false; self.nodes.len()];
        for &id in dev_seeds {
            if id < self.nodes.len() && !dev_reachable[id] {
                dev_reachable[id] = true;
                queue.push_back(id);
            }
        }
        while let Some(cur) = queue.pop_front() {
            for &next in &self.edges[cur] {
                if !dev_reachable[next] {
                    dev_reachable[next] = true;
                    queue.push_back(next);
                }
            }
        }

        for node in &mut self.nodes {
            if node.is_root || prod_reachable[node.id] {
                node.is_dev = false;
            } else if dev_reachable[node.id] {
                node.is_dev = true;
            }
        }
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

    // -----------------------------------------------------------------------
    // 1. Cargo.lock (v3 & v4)
    // -----------------------------------------------------------------------

    /// Parse `Cargo.lock` (v3 & v4) with optional sibling `Cargo.toml` to classify `[dev-dependencies]`.
    pub fn parse_cargo_lock_with_manifest(
        rel_path: &str,
        content: &str,
        cargo_toml: Option<&str>,
    ) -> Self {
        let mut graph = Self::parse_cargo_lock(rel_path, content);
        if let Some(toml) = cargo_toml {
            let (prod_names, dev_names) = parse_cargo_toml_dep_sections(toml);
            if !dev_names.is_empty() {
                let mut prod_seeds = Vec::new();
                let mut dev_seeds = Vec::new();
                for &root_id in &graph.roots {
                    for &child_id in &graph.edges[root_id] {
                        let key = graph.nodes[child_id]
                            .name
                            .to_ascii_lowercase()
                            .replace('_', "-");
                        if prod_names.contains(&key) {
                            prod_seeds.push(child_id);
                        } else if dev_names.contains(&key) {
                            dev_seeds.push(child_id);
                        } else {
                            // Unclassified direct edge (e.g. another workspace member) stays prod.
                            prod_seeds.push(child_id);
                        }
                    }
                }
                graph.propagate_dev_flags(&prod_seeds, &dev_seeds);
            }
        }
        graph
    }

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
                    // npm writes `name` only for an alias, whose folder has another name.
                    obj.get("name")
                        .and_then(Value::as_str)
                        .map_or_else(|| extract_npm_pkg_name_from_key(pkg_key), str::to_owned)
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
                let is_dev = !is_root
                    && (obj.get("dev").and_then(Value::as_bool).unwrap_or(false)
                        || obj
                            .get("devOptional")
                            .and_then(Value::as_bool)
                            .unwrap_or(false));
                let line = line_map.get(pkg_key.as_str()).copied();
                let id = graph.add_node_with_dev(name, version, line, is_root, false, is_dev);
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
                let is_dev = val.get("dev").and_then(Value::as_bool).unwrap_or(false);
                let line = line_map.get(name.as_str()).copied();
                let id = graph.add_node_with_dev(name.clone(), ver, line, false, false, is_dev);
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
            RootProdDeps,
            RootDevDeps,
            Packages,
            Snapshots,
        }

        #[derive(Default)]
        struct PnpmPkg {
            key: String,
            name: String,
            version: String,
            line: u64,
            dev_flag: bool,
            deps: Vec<(String, String)>,
        }

        struct PnpmImporter {
            name: String,
            line: u64,
            prod_deps: Vec<(String, String)>,
            dev_deps: Vec<(String, String)>,
        }

        let mut section = TopSection::None;
        let mut importers: Vec<PnpmImporter> = Vec::new();
        let mut root_prod_deps: Vec<(String, String)> = Vec::new();
        let mut root_dev_deps: Vec<(String, String)> = Vec::new();
        let mut packages: HashMap<String, PnpmPkg> = HashMap::new();
        let mut package_order: Vec<String> = Vec::new();

        let mut cur_importer: Option<usize> = None;
        let mut cur_pkg_key: Option<String> = None;
        let mut in_dep_subblock = false;
        let mut in_dev_subblock = false;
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
                in_dev_subblock = false;
                cur_importer_dep_name = None;
                let key = trimmed.trim_end_matches(':').trim_matches(['\'', '"']);
                section = match key {
                    "importers" => TopSection::Importers,
                    "dependencies" | "optionalDependencies" => TopSection::RootProdDeps,
                    "devDependencies" => TopSection::RootDevDeps,
                    "packages" => TopSection::Packages,
                    "snapshots" => TopSection::Snapshots,
                    _ => TopSection::None,
                };
                continue;
            }

            match section {
                TopSection::RootProdDeps | TopSection::RootDevDeps => {
                    let target = if section == TopSection::RootDevDeps {
                        &mut root_dev_deps
                    } else {
                        &mut root_prod_deps
                    };
                    if indent == 2 {
                        cur_importer_dep_name = None;
                        if let Some((k, v)) = split_yaml_key_val(trimmed) {
                            let dep_name = unquote_yaml(k).to_owned();
                            let dep_val = unquote_yaml(v);
                            if !dep_val.is_empty() {
                                target.push((dep_name, dep_val.to_owned()));
                            } else {
                                cur_importer_dep_name = Some(dep_name);
                                cur_importer_dep_indent = indent;
                            }
                        }
                    } else if indent > cur_importer_dep_indent {
                        if let Some(ref dep_name) = cur_importer_dep_name {
                            if let Some((k, v)) = split_yaml_key_val(trimmed) {
                                if k == "version" {
                                    target.push((dep_name.clone(), unquote_yaml(v).to_owned()));
                                }
                            }
                        }
                    }
                }
                TopSection::Importers => {
                    if indent == 2 {
                        in_dep_subblock = false;
                        in_dev_subblock = false;
                        cur_importer_dep_name = None;
                        let imp_name = unquote_yaml(trimmed.trim_end_matches(':')).to_owned();
                        let imp_idx = importers.len();
                        importers.push(PnpmImporter {
                            name: imp_name,
                            line: line_no,
                            prod_deps: Vec::new(),
                            dev_deps: Vec::new(),
                        });
                        cur_importer = Some(imp_idx);
                    } else if indent == 4 {
                        cur_importer_dep_name = None;
                        let sub = unquote_yaml(trimmed.trim_end_matches(':'));
                        in_dep_subblock = matches!(
                            sub,
                            "dependencies" | "devDependencies" | "optionalDependencies"
                        );
                        in_dev_subblock = sub == "devDependencies";
                        dep_subblock_indent = indent;
                    } else if in_dep_subblock && indent == 6 {
                        cur_importer_dep_name = None;
                        if let Some(imp_idx) = cur_importer {
                            if let Some((k, v)) = split_yaml_key_val(trimmed) {
                                let dep_name = unquote_yaml(k).to_owned();
                                let dep_val = unquote_yaml(v);
                                if !dep_val.is_empty() {
                                    if in_dev_subblock {
                                        importers[imp_idx]
                                            .dev_deps
                                            .push((dep_name, dep_val.to_owned()));
                                    } else {
                                        importers[imp_idx]
                                            .prod_deps
                                            .push((dep_name, dep_val.to_owned()));
                                    }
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
                                    if in_dev_subblock {
                                        importers[imp_idx]
                                            .dev_deps
                                            .push((dep_name.clone(), unquote_yaml(v).to_owned()));
                                    } else {
                                        importers[imp_idx]
                                            .prod_deps
                                            .push((dep_name.clone(), unquote_yaml(v).to_owned()));
                                    }
                                }
                            }
                        }
                    }
                }
                TopSection::Packages | TopSection::Snapshots => {
                    if indent == 2 {
                        in_dep_subblock = false;
                        // A snapshot without dependencies is `name@1.0.0: {}`.
                        let raw_key = trimmed.strip_suffix("{}").unwrap_or(trimmed).trim_end();
                        let key = unquote_yaml(raw_key.trim_end_matches(':')).to_owned();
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
                                    dev_flag: false,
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
                        if let Some((k, v)) = split_yaml_key_val(trimmed) {
                            let key_clean = unquote_yaml(k);
                            if key_clean == "dev" && unquote_yaml(v) == "true" {
                                if let Some(ref pk) = cur_pkg_key {
                                    if let Some(pkg) = packages.get_mut(pk) {
                                        pkg.dev_flag = true;
                                    }
                                }
                            }
                            in_dep_subblock =
                                matches!(key_clean, "dependencies" | "optionalDependencies");
                            dep_subblock_indent = indent;
                        } else {
                            let sub = unquote_yaml(trimmed.trim_end_matches(':'));
                            in_dep_subblock =
                                matches!(sub, "dependencies" | "optionalDependencies");
                            dep_subblock_indent = indent;
                        }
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
                let id = graph.add_node_with_dev(
                    pkg.name.clone(),
                    pkg.version.clone(),
                    Some(pkg.line),
                    false,
                    false,
                    pkg.dev_flag,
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

        // Materialize importer root nodes and direct edges, separating prod vs dev seeds.
        let mut prod_seeds = Vec::new();
        let mut dev_seeds = Vec::new();
        if !importers.is_empty() {
            for imp in importers {
                let label = if imp.name == "." {
                    "root".to_owned()
                } else {
                    imp.name
                };
                let root_id = graph.add_node(label, String::new(), Some(imp.line), true, false);
                for (dep_name, dep_ver) in imp.prod_deps {
                    if let Some(to_id) =
                        resolve_pnpm_dep(&graph, &canonical_to_id, &dep_name, &dep_ver)
                    {
                        graph.add_edge(root_id, to_id);
                        prod_seeds.push(to_id);
                    }
                }
                for (dep_name, dep_ver) in imp.dev_deps {
                    if let Some(to_id) =
                        resolve_pnpm_dep(&graph, &canonical_to_id, &dep_name, &dep_ver)
                    {
                        graph.add_edge(root_id, to_id);
                        dev_seeds.push(to_id);
                    }
                }
            }
            graph.finalize_direct_flags();
            graph.propagate_dev_flags(&prod_seeds, &dev_seeds);
        } else if !root_prod_deps.is_empty() || !root_dev_deps.is_empty() {
            let root_id = graph.add_node("root".to_owned(), String::new(), Some(1), true, false);
            for (dep_name, dep_ver) in root_prod_deps {
                if let Some(to_id) = resolve_pnpm_dep(&graph, &canonical_to_id, &dep_name, &dep_ver)
                {
                    graph.add_edge(root_id, to_id);
                    prod_seeds.push(to_id);
                }
            }
            for (dep_name, dep_ver) in root_dev_deps {
                if let Some(to_id) = resolve_pnpm_dep(&graph, &canonical_to_id, &dep_name, &dep_ver)
                {
                    graph.add_edge(root_id, to_id);
                    dev_seeds.push(to_id);
                }
            }
            graph.finalize_direct_flags();
            graph.propagate_dev_flags(&prod_seeds, &dev_seeds);
        } else {
            graph.attach_synthetic_root_if_empty("root");
        }

        graph
    }

    // -----------------------------------------------------------------------
    // 4. yarn.lock (Classic v1 & Berry v2/v3/v4)
    // -----------------------------------------------------------------------

    /// Parse `yarn.lock` with optional sibling `package.json` for direct roots & `devDependencies`.
    pub fn parse_yarn_lock_with_package_json(
        rel_path: &str,
        content: &str,
        package_json: Option<&str>,
    ) -> Self {
        let mut graph = Self::parse_yarn_lock(rel_path, content);
        let Some(pkg_json) = package_json.and_then(|s| serde_json::from_str::<Value>(s).ok())
        else {
            return graph;
        };
        let mut prod_seeds = Vec::new();
        let mut dev_seeds = Vec::new();
        for field in ["dependencies", "optionalDependencies", "peerDependencies"] {
            if let Some(deps) = pkg_json.get(field).and_then(Value::as_object) {
                for name in deps.keys() {
                    if let Some(ids) = graph.by_name.get(&name.to_ascii_lowercase()) {
                        prod_seeds.extend(ids.iter().copied());
                    }
                }
            }
        }
        if let Some(deps) = pkg_json.get("devDependencies").and_then(Value::as_object) {
            for name in deps.keys() {
                if let Some(ids) = graph.by_name.get(&name.to_ascii_lowercase()) {
                    dev_seeds.extend(ids.iter().copied());
                }
            }
        }
        graph.propagate_dev_flags(&prod_seeds, &dev_seeds);
        graph
    }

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
        let lower_name = Path::new(rel_path)
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let file_is_dev = lower_name.contains("dev") || lower_name.contains("test");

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
            let (name, raw_ver, _, is_bounded) = parse_python_requirement_detailed(spec);
            let version = if is_bounded { raw_ver } else { String::new() };
            if !name.is_empty() {
                let id =
                    graph.add_node_with_dev(name, version, Some(line_no), false, true, file_is_dev);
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
            is_dev: bool,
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
                    is_dev: false,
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
                } else if let Some(rest) = trimmed.strip_prefix("category = ") {
                    if let Some(v) = unquote_toml_str(rest) {
                        pkg.is_dev = v.eq_ignore_ascii_case("dev");
                    }
                } else if let Some(rest) = trimmed.strip_prefix("groups = ") {
                    let mut groups = Vec::new();
                    extract_quoted_strings(rest, &mut groups);
                    if !groups.is_empty()
                        && groups.iter().all(|g| {
                            g.eq_ignore_ascii_case("dev") || g.eq_ignore_ascii_case("test")
                        })
                    {
                        pkg.is_dev = true;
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
            graph.add_node_with_dev(
                pkg.name.clone(),
                pkg.version.clone(),
                Some(pkg.line),
                false,
                false,
                pkg.is_dev,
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
            dev_deps: Vec<String>,
        }

        let mut pkgs: Vec<UvPkg> = Vec::new();
        let mut current: Option<UvPkg> = None;
        let mut in_deps_array = false;
        let mut in_dev_deps_array = false;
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
                    dev_deps: Vec::new(),
                });
                in_deps_array = false;
                in_dev_deps_array = false;
                in_dev_deps_section = false;
                continue;
            }
            if trimmed.starts_with('[') {
                in_deps_array = false;
                in_dev_deps_array = false;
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
            if in_dev_deps_array {
                extract_uv_dep_names(trimmed, &mut pkg.dev_deps);
                if trimmed.ends_with(']') {
                    in_dev_deps_array = false;
                }
                continue;
            }
            if in_dev_deps_section {
                if let Some((lhs, rhs)) = trimmed.split_once('=') {
                    let key_lower = lhs.trim().to_ascii_lowercase();
                    let is_dev_group = key_lower.contains("dev")
                        || key_lower.contains("test")
                        || key_lower == "lint";
                    let rhs = rhs.trim();
                    let target = if is_dev_group {
                        &mut pkg.dev_deps
                    } else {
                        &mut pkg.deps
                    };
                    extract_uv_dep_names(rhs, target);
                    if rhs.starts_with('[') && !rhs.ends_with(']') {
                        if is_dev_group {
                            in_dev_deps_array = true;
                        } else {
                            in_deps_array = true;
                        }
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
        let mut prod_seeds = Vec::new();
        let mut dev_seeds = Vec::new();
        for (from_id, pkg) in pkgs.iter().enumerate() {
            for dep in &pkg.deps {
                let norm = normalize_pep503(dep);
                if let Some(to_id) = graph.by_name.get(&norm).and_then(|v| v.first().copied()) {
                    graph.add_edge(from_id, to_id);
                    if pkg.is_root {
                        prod_seeds.push(to_id);
                    }
                }
            }
            for dep in &pkg.dev_deps {
                let norm = normalize_pep503(dep);
                if let Some(to_id) = graph.by_name.get(&norm).and_then(|v| v.first().copied()) {
                    graph.add_edge(from_id, to_id);
                    if pkg.is_root {
                        dev_seeds.push(to_id);
                    }
                }
            }
        }
        if graph.roots.is_empty() {
            graph.attach_synthetic_root_if_empty("root");
        } else {
            graph.finalize_direct_flags();
            if !dev_seeds.is_empty() {
                graph.propagate_dev_flags(&prod_seeds, &dev_seeds);
            }
        }
        graph
    }

    /// Parse `Pipfile.lock` (JSON) with `default` (prod) and `develop` (dev) dependencies.
    pub fn parse_pipfile_lock(rel_path: &str, content: &str) -> Self {
        let mut graph = Self::new(LockfileEcosystem::Python, rel_path);
        let Ok(root_val) = serde_json::from_str::<Value>(content) else {
            return graph;
        };
        let line_map = index_json_key_lines(content);
        let root_id = graph.add_node("root".to_owned(), String::new(), Some(1), true, false);
        for (section, is_dev) in [("default", false), ("develop", true)] {
            let Some(deps) = root_val.get(section).and_then(Value::as_object) else {
                continue;
            };
            for (name, val) in deps {
                let raw_ver = val
                    .get("version")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .trim();
                let ver = raw_ver
                    .trim_start_matches(['=', '>', '<', '~', '!'])
                    .trim()
                    .to_owned();
                let line = line_map.get(name.as_str()).copied();
                let id = graph.add_node_with_dev(name.clone(), ver, line, false, true, is_dev);
                graph.add_edge(root_id, id);
            }
        }
        graph
    }

    /// Parse `pyproject.toml` (`[project.dependencies]`, `[project.optional-dependencies]`,
    /// `[tool.poetry.dependencies]`, `[tool.poetry.group.*.dependencies]`, `[dependency-groups]`).
    pub fn parse_pyproject_toml(rel_path: &str, content: &str) -> Self {
        let mut graph = Self::new(LockfileEcosystem::Python, rel_path);
        let mut project_name = "root".to_owned();
        let mut project_ver = String::new();
        let mut entries: Vec<(String, String, u64, bool)> = Vec::new(); // (name, ver, line, is_dev)

        let mut section = String::new();
        let mut in_array = false;
        let mut array_is_dev = false;

        for (idx, raw_line) in content.lines().enumerate() {
            let line_no = idx as u64 + 1;
            let without_comment = strip_toml_inline_comment(raw_line);
            let trimmed = without_comment.trim();
            if trimmed.is_empty() {
                continue;
            }
            if trimmed.starts_with('[') && !in_array {
                section = trimmed
                    .trim_matches(|c| c == '[' || c == ']')
                    .trim()
                    .to_ascii_lowercase();
                continue;
            }
            if in_array {
                let mut specs = Vec::new();
                extract_quoted_strings(trimmed, &mut specs);
                extract_single_quoted_strings(trimmed, &mut specs);
                for spec in specs {
                    let clean = spec.split(';').next().unwrap_or("").trim();
                    let (name, raw_ver, _, is_bounded) = parse_python_requirement_detailed(clean);
                    let ver = if is_bounded { raw_ver } else { String::new() };
                    if !name.is_empty() {
                        entries.push((name, ver, line_no, array_is_dev));
                    }
                }
                if trimmed.contains(']') {
                    in_array = false;
                }
                continue;
            }

            match section.as_str() {
                "project" => {
                    if let Some(rest) = trimmed.strip_prefix("name") {
                        if let Some(rhs) = rest.trim().strip_prefix('=') {
                            if let Some(v) = unquote_toml_str(rhs) {
                                project_name = v.to_owned();
                            }
                        }
                    } else if let Some(rest) = trimmed.strip_prefix("version") {
                        if let Some(rhs) = rest.trim().strip_prefix('=') {
                            if let Some(v) = unquote_toml_str(rhs) {
                                project_ver = v.to_owned();
                            }
                        }
                    } else if let Some(rest) = trimmed.strip_prefix("dependencies") {
                        if let Some(rhs) = rest.trim().strip_prefix('=') {
                            let rhs = rhs.trim();
                            let mut specs = Vec::new();
                            extract_quoted_strings(rhs, &mut specs);
                            extract_single_quoted_strings(rhs, &mut specs);
                            for spec in specs {
                                let clean = spec.split(';').next().unwrap_or("").trim();
                                let (name, raw_ver, _, is_bounded) =
                                    parse_python_requirement_detailed(clean);
                                let ver = if is_bounded { raw_ver } else { String::new() };
                                if !name.is_empty() {
                                    entries.push((name, ver, line_no, false));
                                }
                            }
                            if rhs.starts_with('[') && !rhs.contains(']') {
                                in_array = true;
                                array_is_dev = false;
                            }
                        }
                    }
                }
                "project.optional-dependencies" | "dependency-groups" => {
                    if let Some((lhs, rhs)) = trimmed.split_once('=') {
                        let key = lhs.trim().trim_matches(['"', '\'']).to_ascii_lowercase();
                        let is_dev = key.contains("dev")
                            || key.contains("test")
                            || key.contains("lint")
                            || key.contains("doc");
                        let rhs = rhs.trim();
                        let mut specs = Vec::new();
                        extract_quoted_strings(rhs, &mut specs);
                        extract_single_quoted_strings(rhs, &mut specs);
                        for spec in specs {
                            let clean = spec.split(';').next().unwrap_or("").trim();
                            let (name, raw_ver, _, is_bounded) =
                                parse_python_requirement_detailed(clean);
                            let ver = if is_bounded { raw_ver } else { String::new() };
                            if !name.is_empty() {
                                entries.push((name, ver, line_no, is_dev));
                            }
                        }
                        if rhs.starts_with('[') && !rhs.contains(']') {
                            in_array = true;
                            array_is_dev = is_dev;
                        }
                    }
                }
                "tool.poetry" => {
                    if let Some(rest) = trimmed.strip_prefix("name") {
                        if let Some(rhs) = rest.trim().strip_prefix('=') {
                            if let Some(v) = unquote_toml_str(rhs) {
                                project_name = v.to_owned();
                            }
                        }
                    } else if let Some(rest) = trimmed.strip_prefix("version") {
                        if let Some(rhs) = rest.trim().strip_prefix('=') {
                            if let Some(v) = unquote_toml_str(rhs) {
                                project_ver = v.to_owned();
                            }
                        }
                    }
                }
                s if s == "tool.poetry.dependencies"
                    || s == "tool.poetry.dev-dependencies"
                    || (s.starts_with("tool.poetry.group.") && s.ends_with(".dependencies")) =>
                {
                    let is_dev = s.contains("dev") || s.contains("test") || s.contains("lint");
                    if let Some((lhs, rhs)) = trimmed.split_once('=') {
                        let dep_name = lhs.trim().trim_matches(['"', '\'']);
                        if dep_name.is_empty() || dep_name.eq_ignore_ascii_case("python") {
                            continue;
                        }
                        let raw_ver = unquote_toml_str(rhs)
                            .map(str::to_owned)
                            .or_else(|| extract_inline_toml_field(rhs, "version"));
                        if let Some(ver) = raw_ver.and_then(|v| extract_manifest_semver(&v)) {
                            entries.push((dep_name.to_owned(), ver, line_no, is_dev));
                        }
                    }
                }
                _ => {}
            }
        }

        let root_id = graph.add_node(project_name, project_ver, Some(1), true, false);
        for (name, ver, line_no, is_dev) in entries {
            let id = graph.add_node_with_dev(name, ver, Some(line_no), false, true, is_dev);
            graph.add_edge(root_id, id);
        }
        graph
    }

    /// Dispatch a Python lockfile/manifest by filename (`requirements*.txt`, `poetry.lock`,
    /// `uv.lock`, `Pipfile.lock`, `pyproject.toml`).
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
        } else if fname == "pipfile.lock" {
            Self::parse_pipfile_lock(rel_path, content)
        } else if fname == "pyproject.toml" {
            Self::parse_pyproject_toml(rel_path, content)
        } else {
            Self::parse_requirements_txt(rel_path, content)
        }
    }

    // -----------------------------------------------------------------------
    // 7. package.json (npm manifest fallback when no lockfile exists)
    // -----------------------------------------------------------------------

    /// Parse `package.json` direct dependencies (used as manifest fallback when no lockfile exists).
    pub fn parse_package_json(rel_path: &str, content: &str) -> Self {
        let mut graph = Self::new(LockfileEcosystem::Npm, rel_path);
        let Ok(root_val) = serde_json::from_str::<Value>(content) else {
            return graph;
        };
        let line_map = index_json_key_lines(content);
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

        let mut seen_prod: HashSet<String> = HashSet::new();
        // Exclude `peerDependencies`: those express host compatibility ranges (e.g. `^3.0.1`),
        // not installed versions.
        for (field, is_dev) in [
            ("dependencies", false),
            ("optionalDependencies", false),
            ("devDependencies", true),
        ] {
            let Some(deps) = root_val.get(field).and_then(Value::as_object) else {
                continue;
            };
            for (dep_name, spec_val) in deps {
                let Some(spec) = spec_val.as_str() else {
                    continue;
                };
                let (real_name, ver_spec) = if let Some(alias) = spec.strip_prefix("npm:") {
                    let real = split_npm_spec_name(alias);
                    let rest = alias
                        .strip_prefix(real)
                        .and_then(|s| s.strip_prefix('@'))
                        .unwrap_or("");
                    (real.to_owned(), rest)
                } else {
                    (dep_name.clone(), spec)
                };
                let Some(ver) = extract_manifest_semver(ver_spec) else {
                    continue;
                };
                let key_lower = real_name.to_ascii_lowercase();
                if is_dev && seen_prod.contains(&key_lower) {
                    continue;
                }
                if !is_dev {
                    seen_prod.insert(key_lower);
                }
                let line = line_map.get(dep_name.as_str()).copied();
                let id = graph.add_node_with_dev(real_name, ver, line, false, true, is_dev);
                graph.add_edge(root_id, id);
            }
        }
        graph
    }

    // -----------------------------------------------------------------------
    // 8. Bun (`bun.lock` JSONC)
    // -----------------------------------------------------------------------

    /// Parse `bun.lock` (Bun text lockfile v1, JSONC format) with exact 1-based line numbers.
    pub fn parse_bun_lock(rel_path: &str, content: &str) -> Self {
        let mut graph = Self::new(LockfileEcosystem::Bun, rel_path);
        let stripped = strip_jsonc(content);
        let Ok(root_val) = serde_json::from_str::<Value>(&stripped) else {
            return graph;
        };
        let line_map = index_json_key_lines(content);

        let mut key_to_id: HashMap<String, usize> = HashMap::new();
        let mut pkg_deps: Vec<(usize, Vec<String>)> = Vec::new();

        if let Some(packages) = root_val.get("packages").and_then(Value::as_object) {
            for (pkg_key, val) in packages {
                let Some(arr) = val.as_array() else {
                    continue;
                };
                let Some(spec) = arr.first().and_then(Value::as_str) else {
                    continue;
                };
                let (name, version) = parse_pnpm_pkg_key(spec);
                if name.is_empty() {
                    continue;
                }
                let line = line_map.get(pkg_key.as_str()).copied();
                let id = graph.add_node(name, version, line, false, false);
                key_to_id.insert(pkg_key.clone(), id);

                let mut deps = Vec::new();
                if let Some(meta) = arr.get(2).and_then(Value::as_object) {
                    for field in ["dependencies", "optionalDependencies", "peerDependencies"] {
                        if let Some(dep_obj) = meta.get(field).and_then(Value::as_object) {
                            deps.extend(dep_obj.keys().cloned());
                        }
                    }
                }
                pkg_deps.push((id, deps));
            }
        }

        let resolve_bun_key = |graph: &LockfileGraph,
                               key_to_id: &HashMap<String, usize>,
                               parent_key: &str,
                               dep: &str|
         -> Option<usize> {
            if !parent_key.is_empty() {
                let nested = format!("{parent_key}/{dep}");
                if let Some(&id) = key_to_id.get(&nested) {
                    return Some(id);
                }
            }
            key_to_id.get(dep).copied().or_else(|| {
                graph
                    .by_name
                    .get(&dep.to_ascii_lowercase())
                    .and_then(|ids| ids.first().copied())
            })
        };

        // Connect package -> dependency edges.
        let id_to_key: HashMap<usize, String> =
            key_to_id.iter().map(|(k, &v)| (v, k.clone())).collect();
        for (from_id, deps) in pkg_deps {
            let parent_key = id_to_key.get(&from_id).map(String::as_str).unwrap_or("");
            for dep in deps {
                if let Some(to_id) = resolve_bun_key(&graph, &key_to_id, parent_key, &dep) {
                    graph.add_edge(from_id, to_id);
                }
            }
        }

        let mut prod_seeds = Vec::new();
        let mut dev_seeds = Vec::new();
        if let Some(workspaces) = root_val.get("workspaces").and_then(Value::as_object) {
            for (ws_key, ws_val) in workspaces {
                let Some(obj) = ws_val.as_object() else {
                    continue;
                };
                let label = obj
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(if ws_key.is_empty() { "root" } else { ws_key })
                    .to_owned();
                let line = line_map.get(ws_key.as_str()).copied().or(Some(1));
                let root_id = graph.add_node(label, String::new(), line, true, false);
                for (field, is_dev) in [
                    ("dependencies", false),
                    ("optionalDependencies", false),
                    ("peerDependencies", false),
                    ("devDependencies", true),
                ] {
                    if let Some(dep_obj) = obj.get(field).and_then(Value::as_object) {
                        for dep in dep_obj.keys() {
                            if let Some(to_id) = resolve_bun_key(&graph, &key_to_id, "", dep) {
                                graph.add_edge(root_id, to_id);
                                if is_dev {
                                    dev_seeds.push(to_id);
                                } else {
                                    prod_seeds.push(to_id);
                                }
                            }
                        }
                    }
                }
            }
        }

        if graph.roots.is_empty() {
            graph.attach_synthetic_root_if_empty("root");
        } else {
            graph.finalize_direct_flags();
            if !dev_seeds.is_empty() {
                graph.propagate_dev_flags(&prod_seeds, &dev_seeds);
            }
        }
        graph
    }

    // -----------------------------------------------------------------------
    // 9. Maven (`pom.xml` with `<properties>` & `<dependencyManagement>`)
    // -----------------------------------------------------------------------

    /// Parse Maven `pom.xml`, resolving `<properties>` interpolation (`${prop}`),
    /// `<dependencyManagement>` defaults, and `<scope>test</scope>` classification.
    pub fn parse_pom_xml(rel_path: &str, content: &str) -> Self {
        let mut graph = Self::new(LockfileEcosystem::Maven, rel_path);

        let cleaned = strip_xml_comments_preserving_lines(content);
        let mut properties: HashMap<String, String> = HashMap::new();
        let mut dep_mgmt: HashMap<(String, String), (String, Option<String>)> = HashMap::new();
        let mut direct_deps: Vec<(String, String, String, Option<String>, u64)> = Vec::new();

        let mut root_group = String::new();
        let mut root_artifact = String::new();
        let mut root_version = String::new();
        let mut parent_group = String::new();
        let mut parent_version = String::new();

        let mut stack: Vec<String> = Vec::new();
        let mut cur_dep_group = String::new();
        let mut cur_dep_artifact = String::new();
        let mut cur_dep_version = String::new();
        let mut cur_dep_scope = String::new();
        let mut cur_dep_line = 1u64;

        let bytes = cleaned.as_bytes();
        let mut i = 0usize;
        let mut line_no = 1u64;

        while i < bytes.len() {
            if bytes[i] == b'\n' {
                line_no += 1;
                i += 1;
                continue;
            }
            if bytes[i] != b'<' {
                i += 1;
                continue;
            }
            let tag_line = line_no;
            let Some(close_rel) = cleaned[i..].find('>') else {
                break;
            };
            let tag_raw = &cleaned[i + 1..i + close_rel];
            line_no += tag_raw.bytes().filter(|&b| b == b'\n').count() as u64;
            i += close_rel + 1;

            let trimmed = tag_raw.trim();
            if trimmed.is_empty() || trimmed.starts_with('?') || trimmed.starts_with('!') {
                continue;
            }
            if let Some(closing) = trimmed.strip_prefix('/') {
                let tag_name = closing
                    .split_whitespace()
                    .next()
                    .unwrap_or("")
                    .rsplit(':')
                    .next()
                    .unwrap_or("");
                if tag_name == "dependency" {
                    let in_mgmt = stack.iter().any(|s| s == "dependencyManagement");
                    let in_plugin = stack.iter().any(|s| s == "build" || s == "plugin");
                    if !in_plugin && !cur_dep_group.is_empty() && !cur_dep_artifact.is_empty() {
                        if in_mgmt {
                            if !cur_dep_version.is_empty() {
                                dep_mgmt.insert(
                                    (cur_dep_group.clone(), cur_dep_artifact.clone()),
                                    (
                                        cur_dep_version.clone(),
                                        (!cur_dep_scope.is_empty()).then(|| cur_dep_scope.clone()),
                                    ),
                                );
                            }
                        } else {
                            direct_deps.push((
                                cur_dep_group.clone(),
                                cur_dep_artifact.clone(),
                                cur_dep_version.clone(),
                                (!cur_dep_scope.is_empty()).then(|| cur_dep_scope.clone()),
                                cur_dep_line,
                            ));
                        }
                    }
                    cur_dep_group.clear();
                    cur_dep_artifact.clear();
                    cur_dep_version.clear();
                    cur_dep_scope.clear();
                }
                if let Some(pos) = stack.iter().rposition(|s| s == tag_name) {
                    stack.truncate(pos);
                }
                continue;
            }
            let self_closing = trimmed.ends_with('/');
            let tag_name = trimmed
                .trim_end_matches('/')
                .split_whitespace()
                .next()
                .unwrap_or("")
                .rsplit(':')
                .next()
                .unwrap_or("");
            if tag_name.is_empty() {
                continue;
            }
            if self_closing {
                continue;
            }
            if tag_name == "dependency" {
                cur_dep_group.clear();
                cur_dep_artifact.clear();
                cur_dep_version.clear();
                cur_dep_scope.clear();
                cur_dep_line = tag_line;
            }

            // Capture immediate text up to next `<`.
            let text_start = i;
            let next_lt = cleaned[i..].find('<').map_or(cleaned.len(), |r| i + r);
            let text_raw = cleaned[text_start..next_lt].trim();

            let parent_tag = stack.last().map(String::as_str);
            if parent_tag == Some("properties") && !text_raw.is_empty() {
                properties.insert(tag_name.to_owned(), text_raw.to_owned());
            } else if parent_tag == Some("dependency") {
                match tag_name {
                    "groupId" => cur_dep_group = text_raw.to_owned(),
                    "artifactId" => {
                        cur_dep_artifact = text_raw.to_owned();
                        cur_dep_line = tag_line;
                    }
                    "version" => cur_dep_version = text_raw.to_owned(),
                    "scope" => cur_dep_scope = text_raw.to_owned(),
                    _ => {}
                }
            } else if parent_tag == Some("project") {
                match tag_name {
                    "groupId" => root_group = text_raw.to_owned(),
                    "artifactId" => root_artifact = text_raw.to_owned(),
                    "version" => root_version = text_raw.to_owned(),
                    _ => {}
                }
            } else if parent_tag == Some("parent") {
                match tag_name {
                    "groupId" => parent_group = text_raw.to_owned(),
                    "version" => parent_version = text_raw.to_owned(),
                    _ => {}
                }
            }

            stack.push(tag_name.to_owned());
        }

        if root_group.is_empty() {
            root_group = parent_group;
        }
        if root_version.is_empty() {
            root_version = parent_version;
        }
        if !root_group.is_empty() {
            properties
                .entry("project.groupId".into())
                .or_insert_with(|| root_group.clone());
            properties
                .entry("pom.groupId".into())
                .or_insert_with(|| root_group.clone());
        }
        if !root_version.is_empty() {
            properties
                .entry("project.version".into())
                .or_insert_with(|| root_version.clone());
            properties
                .entry("pom.version".into())
                .or_insert_with(|| root_version.clone());
        }

        // Resolve interpolated `<dependencyManagement>` map.
        let resolved_mgmt: HashMap<(String, String), (String, Option<String>)> = dep_mgmt
            .into_iter()
            .map(|((g, a), (v, s))| {
                (
                    (
                        resolve_maven_props(&g, &properties),
                        resolve_maven_props(&a, &properties),
                    ),
                    (resolve_maven_props(&v, &properties), s),
                )
            })
            .collect();

        let root_label = match (root_group.is_empty(), root_artifact.is_empty()) {
            (false, false) => format!("{root_group}:{root_artifact}"),
            (true, false) => root_artifact,
            _ => "maven-project".to_owned(),
        };
        let root_id = graph.add_node(root_label, root_version, Some(1), true, false);

        for (raw_g, raw_a, raw_v, raw_scope, dep_line) in direct_deps {
            let group = resolve_maven_props(&raw_g, &properties);
            let artifact = resolve_maven_props(&raw_a, &properties);
            let mut version = resolve_maven_props(&raw_v, &properties);
            let mut scope = raw_scope;
            if version.is_empty() {
                if let Some((mv, ms)) = resolved_mgmt.get(&(group.clone(), artifact.clone())) {
                    version = mv.clone();
                    if scope.is_none() {
                        scope = ms.clone();
                    }
                }
            }
            let is_dev = scope
                .as_deref()
                .is_some_and(|s| s.eq_ignore_ascii_case("test"));
            let coord = format!("{group}:{artifact}");
            let id = graph.add_node_with_dev(coord, version, Some(dep_line), false, true, is_dev);
            graph.add_edge(root_id, id);
        }

        graph
    }

    // -----------------------------------------------------------------------
    // 10. Gradle (`gradle.lockfile`, `build.gradle`, `build.gradle.kts`)
    // -----------------------------------------------------------------------

    /// Parse `gradle.lockfile` (`group:artifact:version=config1,config2`).
    pub fn parse_gradle_lockfile(rel_path: &str, content: &str) -> Self {
        let mut graph = Self::new(LockfileEcosystem::Gradle, rel_path);
        let root_id = graph.add_node(
            "gradle-project".to_owned(),
            String::new(),
            Some(1),
            true,
            false,
        );

        for (idx, raw_line) in content.lines().enumerate() {
            let line_no = idx as u64 + 1;
            let trimmed = raw_line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') || trimmed.starts_with("empty=") {
                continue;
            }
            let Some((coord_ver, configs)) = trimmed.split_once('=') else {
                continue;
            };
            let parts: Vec<&str> = coord_ver.split(':').collect();
            if parts.len() < 3 {
                continue;
            }
            let group = parts[0].trim();
            let artifact = parts[1].trim();
            let version = parts[2].trim();
            if group.is_empty() || artifact.is_empty() || version.is_empty() {
                continue;
            }
            let config_list: Vec<&str> = configs
                .split(',')
                .map(str::trim)
                .filter(|c| !c.is_empty())
                .collect();
            let is_dev = !config_list.is_empty()
                && config_list.iter().all(|c| {
                    let lower = c.to_ascii_lowercase();
                    lower.starts_with("test") || lower.starts_with("androidtest")
                });
            let id = graph.add_node_with_dev(
                format!("{group}:{artifact}"),
                version.to_owned(),
                Some(line_no),
                false,
                true,
                is_dev,
            );
            graph.add_edge(root_id, id);
        }
        graph
    }

    /// Parse `build.gradle` / `build.gradle.kts` dependency declarations with variable interpolation.
    pub fn parse_build_gradle(rel_path: &str, content: &str) -> Self {
        let mut graph = Self::new(LockfileEcosystem::Gradle, rel_path);
        let root_id = graph.add_node(
            "gradle-project".to_owned(),
            String::new(),
            Some(1),
            true,
            false,
        );

        // Pass 1: collect simple string variables (`val fooVersion = "1.2.3"`, `def foo = '1.2.3'`,
        // `ext { foo = '1.2.3' }`, `set("foo", "1.2.3")`).
        let mut vars: HashMap<String, String> = HashMap::new();
        for raw_line in content.lines() {
            let trimmed = raw_line.split("//").next().unwrap_or("").trim();
            if let Some((lhs, rhs)) = trimmed.split_once('=') {
                let key = lhs
                    .trim()
                    .trim_start_matches("val ")
                    .trim_start_matches("var ")
                    .trim_start_matches("def ")
                    .trim_start_matches("ext.")
                    .trim();
                if !key.is_empty()
                    && key
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.')
                {
                    if let Some(val) = unquote_toml_str(rhs.trim().trim_end_matches(';')) {
                        vars.insert(key.to_owned(), val.to_owned());
                    }
                }
            }
        }

        const GRADLE_CONFIGS: &[(&str, bool)] = &[
            ("testimplementation", true),
            ("testcompileonly", true),
            ("testruntimeonly", true),
            ("testcompile", true),
            ("testruntime", true),
            ("androidtestimplementation", true),
            ("implementation", false),
            ("api", false),
            ("compileonly", false),
            ("runtimeonly", false),
            ("compile", false),
            ("runtime", false),
            ("classpath", false),
            ("annotationprocessor", false),
            ("kapt", false),
            ("ksp", false),
        ];

        for (idx, raw_line) in content.lines().enumerate() {
            let line_no = idx as u64 + 1;
            let code = raw_line.split("//").next().unwrap_or("").trim();
            if code.is_empty() || code.starts_with("/*") || code.starts_with('*') {
                continue;
            }
            let lower = code.to_ascii_lowercase();
            let matched = GRADLE_CONFIGS.iter().find(|&&(cfg, _)| {
                lower.starts_with(cfg)
                    && lower.as_bytes().get(cfg.len()).is_some_and(|b| {
                        b.is_ascii_whitespace() || matches!(b, b'(' | b'\'' | b'"')
                    })
            });
            let Some(&(cfg, is_dev)) = matched else {
                continue;
            };
            let rest = code[cfg.len()..].trim();
            // String notation: `("group:artifact:version")` or `'group:artifact:version'`
            let mut quoted = Vec::new();
            extract_quoted_strings(rest, &mut quoted);
            extract_single_quoted_strings(rest, &mut quoted);
            let mut added = false;
            for lit in &quoted {
                let resolved = resolve_gradle_vars(lit, &vars);
                let parts: Vec<&str> = resolved.split(':').collect();
                if parts.len() >= 3 {
                    let (g, a, v) = (parts[0].trim(), parts[1].trim(), parts[2].trim());
                    if !g.is_empty() && !a.is_empty() && !v.is_empty() && !v.contains('$') {
                        let id = graph.add_node_with_dev(
                            format!("{g}:{a}"),
                            v.to_owned(),
                            Some(line_no),
                            false,
                            true,
                            is_dev,
                        );
                        graph.add_edge(root_id, id);
                        added = true;
                    }
                }
            }
            // Map notation: `group: 'g', name: 'a', version: 'v'` or `group = "g", ...`
            if !added {
                let g =
                    extract_gradle_map_field(rest, "group").map(|s| resolve_gradle_vars(&s, &vars));
                let a =
                    extract_gradle_map_field(rest, "name").map(|s| resolve_gradle_vars(&s, &vars));
                let v = extract_gradle_map_field(rest, "version")
                    .map(|s| resolve_gradle_vars(&s, &vars));
                if let (Some(g), Some(a), Some(v)) = (g, a, v) {
                    if !g.is_empty() && !a.is_empty() && !v.is_empty() && !v.contains('$') {
                        let id = graph.add_node_with_dev(
                            format!("{g}:{a}"),
                            v,
                            Some(line_no),
                            false,
                            true,
                            is_dev,
                        );
                        graph.add_edge(root_id, id);
                    }
                }
            }
        }
        graph
    }

    // -----------------------------------------------------------------------
    // 11. NuGet / .NET (`packages.lock.json`, `*.csproj`)
    // -----------------------------------------------------------------------

    /// Parse NuGet `packages.lock.json` into a full direct/transitive dependency DAG.
    pub fn parse_packages_lock_json(rel_path: &str, content: &str) -> Self {
        let mut graph = Self::new(LockfileEcosystem::NuGet, rel_path);
        let Ok(root_val) = serde_json::from_str::<Value>(content) else {
            return graph;
        };
        let line_map = index_json_key_lines(content);
        let Some(tfms) = root_val.get("dependencies").and_then(Value::as_object) else {
            return graph;
        };

        for (tfm, deps_val) in tfms {
            let Some(deps_obj) = deps_val.as_object() else {
                continue;
            };
            let tfm_line = line_map.get(tfm.as_str()).copied().or(Some(1));
            let root_id = graph.add_node(tfm.clone(), String::new(), tfm_line, true, false);
            let mut tfm_nodes: HashMap<String, usize> = HashMap::with_capacity(deps_obj.len());

            for (pkg_name, pkg_val) in deps_obj {
                let Some(obj) = pkg_val.as_object() else {
                    continue;
                };
                let resolved = obj
                    .get("resolved")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let dep_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
                let is_direct = dep_type.eq_ignore_ascii_case("direct");
                let line = line_map.get(pkg_name.as_str()).copied();
                let id = graph.add_node(pkg_name.clone(), resolved, line, false, is_direct);
                tfm_nodes.insert(pkg_name.to_ascii_lowercase(), id);
                if is_direct {
                    graph.add_edge(root_id, id);
                }
            }

            for (pkg_name, pkg_val) in deps_obj {
                let Some(&from_id) = tfm_nodes.get(&pkg_name.to_ascii_lowercase()) else {
                    continue;
                };
                if let Some(sub_deps) = pkg_val.get("dependencies").and_then(Value::as_object) {
                    for sub_name in sub_deps.keys() {
                        if let Some(&to_id) = tfm_nodes.get(&sub_name.to_ascii_lowercase()) {
                            graph.add_edge(from_id, to_id);
                        }
                    }
                }
            }
        }
        graph.finalize_direct_flags();
        graph
    }

    /// Parse NuGet `*.csproj` (`<PackageReference Include="..." Version="..." />`).
    pub fn parse_csproj(rel_path: &str, content: &str) -> Self {
        let mut graph = Self::new(LockfileEcosystem::NuGet, rel_path);
        let root_name = Path::new(rel_path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("dotnet-project")
            .to_owned();
        let root_id = graph.add_node(root_name, String::new(), Some(1), true, false);

        let cleaned = strip_xml_comments_preserving_lines(content);
        let mut pending_pkg: Option<(String, u64)> = None;
        for (idx, raw_line) in cleaned.lines().enumerate() {
            let line_no = idx as u64 + 1;
            let trimmed = raw_line.trim();
            if let Some((ref pkg_name, pkg_line)) = pending_pkg.clone() {
                if let Some(ver) = extract_xml_tag_text(trimmed, "Version") {
                    if !ver.is_empty() && !ver.contains("$(") {
                        let id = graph.add_node(pkg_name.clone(), ver, Some(pkg_line), false, true);
                        graph.add_edge(root_id, id);
                    }
                    pending_pkg = None;
                } else if trimmed.contains("</PackageReference>")
                    || trimmed.contains("</PackageVersion>")
                {
                    pending_pkg = None;
                }
                continue;
            }
            if trimmed.contains("<PackageReference") || trimmed.contains("<PackageVersion") {
                let pkg = extract_xml_attr(trimmed, "Include")
                    .or_else(|| extract_xml_attr(trimmed, "Update"));
                let ver = extract_xml_attr(trimmed, "Version")
                    .or_else(|| extract_xml_tag_text(trimmed, "Version"));
                if let Some(pkg_name) = pkg.filter(|s| !s.is_empty()) {
                    if let Some(ver_val) = ver.filter(|v| !v.is_empty() && !v.contains("$(")) {
                        let id = graph.add_node(pkg_name, ver_val, Some(line_no), false, true);
                        graph.add_edge(root_id, id);
                    } else if !trimmed.contains("/>") {
                        pending_pkg = Some((pkg_name, line_no));
                    }
                }
            }
        }
        graph
    }

    // -----------------------------------------------------------------------
    // 12. Ruby (`Gemfile.lock` + optional `Gemfile`)
    // -----------------------------------------------------------------------

    /// Parse Ruby `Gemfile.lock` with optional sibling `Gemfile` for dev/test group detection.
    pub fn parse_gemfile_lock(rel_path: &str, content: &str, gemfile: Option<&str>) -> Self {
        let mut graph = Self::new(LockfileEcosystem::Ruby, rel_path);

        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Section {
            None,
            GemSpecs,
            Dependencies,
        }

        struct GemSpec {
            name: String,
            version: String,
            line: u64,
            deps: Vec<String>,
        }

        let mut section = Section::None;
        let mut in_gem_block = false;
        let mut specs: Vec<GemSpec> = Vec::new();
        let mut direct_deps: Vec<String> = Vec::new();

        for (idx, raw_line) in content.lines().enumerate() {
            let line_no = idx as u64 + 1;
            let trimmed = raw_line.trim();
            if trimmed.is_empty() {
                continue;
            }
            let indent = leading_spaces(raw_line);
            if indent == 0 {
                in_gem_block = matches!(trimmed, "GEM" | "GIT" | "PATH");
                section = if trimmed == "DEPENDENCIES" {
                    Section::Dependencies
                } else {
                    Section::None
                };
                continue;
            }
            if in_gem_block && indent == 2 && trimmed == "specs:" {
                section = Section::GemSpecs;
                continue;
            }
            match section {
                Section::GemSpecs => {
                    if indent == 4 {
                        if let Some((name_raw, rest)) = trimmed.split_once(" (") {
                            let name = name_raw.trim().to_owned();
                            let ver_raw = rest.trim_end_matches(')').trim();
                            // Strip platform suffix like `1.15.4-x86_64-linux`.
                            let version = ver_raw
                                .split_once('-')
                                .filter(|(_, suf)| {
                                    suf.contains("linux")
                                        || suf.contains("darwin")
                                        || suf.contains("mingw")
                                        || suf.contains("java")
                                        || suf.contains("universal")
                                })
                                .map_or(ver_raw, |(v, _)| v)
                                .to_owned();
                            specs.push(GemSpec {
                                name,
                                version,
                                line: line_no,
                                deps: Vec::new(),
                            });
                        }
                    } else if indent >= 6 {
                        if let Some(cur) = specs.last_mut() {
                            let dep_name = trimmed
                                .split_whitespace()
                                .next()
                                .unwrap_or("")
                                .trim_end_matches('!');
                            if !dep_name.is_empty() {
                                cur.deps.push(dep_name.to_owned());
                            }
                        }
                    }
                }
                Section::Dependencies => {
                    let dep_name = trimmed
                        .split_whitespace()
                        .next()
                        .unwrap_or("")
                        .trim_end_matches('!');
                    if !dep_name.is_empty() {
                        direct_deps.push(dep_name.to_owned());
                    }
                }
                Section::None => {}
            }
        }

        for spec in &specs {
            graph.add_node(
                spec.name.clone(),
                spec.version.clone(),
                Some(spec.line),
                false,
                false,
            );
        }
        for (from_id, spec) in specs.iter().enumerate() {
            for dep in &spec.deps {
                if let Some(to_id) = graph
                    .by_name
                    .get(&dep.to_ascii_lowercase())
                    .and_then(|ids| ids.first().copied())
                {
                    graph.add_edge(from_id, to_id);
                }
            }
        }

        let root_id = graph.add_node("Gemfile".to_owned(), String::new(), Some(1), true, false);
        let dev_gems = gemfile.map(parse_gemfile_dev_gems).unwrap_or_default();
        let mut prod_seeds = Vec::new();
        let mut dev_seeds = Vec::new();
        for dep in direct_deps {
            if let Some(to_id) = graph
                .by_name
                .get(&dep.to_ascii_lowercase())
                .and_then(|ids| ids.first().copied())
            {
                graph.add_edge(root_id, to_id);
                if dev_gems.contains(&dep.to_ascii_lowercase()) {
                    dev_seeds.push(to_id);
                } else {
                    prod_seeds.push(to_id);
                }
            }
        }
        if graph.edges[root_id].is_empty() {
            graph.roots.clear();
            graph.attach_synthetic_root_if_empty("Gemfile");
        } else {
            graph.finalize_direct_flags();
            if !dev_seeds.is_empty() {
                graph.propagate_dev_flags(&prod_seeds, &dev_seeds);
            }
        }
        graph
    }

    // -----------------------------------------------------------------------
    // 13. PHP (`composer.lock`, `composer.json`)
    // -----------------------------------------------------------------------

    /// Parse PHP `composer.lock` (`packages` = prod, `packages-dev` = dev) with `require` edges.
    pub fn parse_composer_lock(rel_path: &str, content: &str) -> Self {
        Self::parse_composer_lock_with_manifest(rel_path, content, None)
    }

    /// Parse PHP `composer.lock` with optional sibling `composer.json` for accurate direct roots.
    pub fn parse_composer_lock_with_manifest(
        rel_path: &str,
        content: &str,
        composer_json: Option<&str>,
    ) -> Self {
        let mut graph = Self::new(LockfileEcosystem::Php, rel_path);
        let Ok(root_val) = serde_json::from_str::<Value>(content) else {
            return graph;
        };
        let line_map = index_composer_lock_lines(content);

        let mut pkg_reqs: Vec<(usize, Vec<String>)> = Vec::new();
        for (section, is_dev) in [("packages", false), ("packages-dev", true)] {
            let Some(list) = root_val.get(section).and_then(Value::as_array) else {
                continue;
            };
            for item in list {
                let Some(name) = item.get("name").and_then(Value::as_str) else {
                    continue;
                };
                let version = item
                    .get("version")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let line = line_map.get(name).copied();
                let id =
                    graph.add_node_with_dev(name.to_owned(), version, line, false, false, is_dev);
                let mut reqs = Vec::new();
                if let Some(req_obj) = item.get("require").and_then(Value::as_object) {
                    for dep in req_obj.keys() {
                        if dep.contains('/') {
                            reqs.push(dep.clone());
                        }
                    }
                }
                pkg_reqs.push((id, reqs));
            }
        }

        for (from_id, reqs) in pkg_reqs {
            for dep in reqs {
                if let Some(to_id) = graph
                    .by_name
                    .get(&dep.to_ascii_lowercase())
                    .and_then(|ids| ids.first().copied())
                {
                    graph.add_edge(from_id, to_id);
                }
            }
        }
        if let Some(manifest) = composer_json.and_then(|s| serde_json::from_str::<Value>(s).ok()) {
            let root_name = manifest
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("composer")
                .to_owned();
            let root_id = graph.add_node(root_name, String::new(), Some(1), true, false);
            for field in ["require", "require-dev"] {
                if let Some(deps) = manifest.get(field).and_then(Value::as_object) {
                    for dep in deps.keys() {
                        if !dep.contains('/') {
                            continue;
                        }
                        if let Some(to_id) = graph
                            .by_name
                            .get(&dep.to_ascii_lowercase())
                            .and_then(|ids| ids.first().copied())
                        {
                            graph.add_edge(root_id, to_id);
                        }
                    }
                }
            }
            if graph.edges[root_id].is_empty() {
                graph.roots.clear();
                graph.attach_synthetic_root_if_empty("composer");
            } else {
                graph.finalize_direct_flags();
            }
        } else {
            graph.attach_synthetic_root_if_empty("composer");
        }
        graph
    }

    /// Parse PHP `composer.json` manifest fallback (`require` = prod, `require-dev` = dev).
    pub fn parse_composer_json(rel_path: &str, content: &str) -> Self {
        let mut graph = Self::new(LockfileEcosystem::Php, rel_path);
        let Ok(root_val) = serde_json::from_str::<Value>(content) else {
            return graph;
        };
        let line_map = index_json_key_lines(content);
        let root_name = root_val
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or("composer")
            .to_owned();
        let root_id = graph.add_node(root_name, String::new(), Some(1), true, false);

        for (field, is_dev) in [("require", false), ("require-dev", true)] {
            let Some(deps) = root_val.get(field).and_then(Value::as_object) else {
                continue;
            };
            for (name, ver_val) in deps {
                if !name.contains('/') {
                    // Skip `php`, `ext-*`, `lib-*`, `composer-*`.
                    continue;
                }
                let Some(spec) = ver_val.as_str() else {
                    continue;
                };
                let Some(ver) = extract_manifest_semver(spec) else {
                    continue;
                };
                let line = line_map.get(name.as_str()).copied();
                let id = graph.add_node_with_dev(name.clone(), ver, line, false, true, is_dev);
                graph.add_edge(root_id, id);
            }
        }
        graph
    }
}

mod helpers;
pub use helpers::format_upgrade_guidance;
use helpers::*;
pub(crate) use helpers::{
    extract_manifest_semver, normalize_pep503, parse_python_requirement_detailed,
};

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
    } else if lower == "bun.lock" {
        Some(LockfileEcosystem::Bun)
    } else if lower == "go.mod" || lower == "go.sum" {
        Some(LockfileEcosystem::Go)
    } else if lower == "poetry.lock"
        || lower == "uv.lock"
        || lower == "pipfile.lock"
        || (lower.starts_with("requirements") && lower.ends_with(".txt"))
    {
        Some(LockfileEcosystem::Python)
    } else if lower == "pom.xml" {
        Some(LockfileEcosystem::Maven)
    } else if lower == "gradle.lockfile" {
        Some(LockfileEcosystem::Gradle)
    } else if lower == "packages.lock.json" {
        Some(LockfileEcosystem::NuGet)
    } else if lower == "gemfile.lock" {
        Some(LockfileEcosystem::Ruby)
    } else if lower == "composer.lock" {
        Some(LockfileEcosystem::Php)
    } else {
        None
    }
}

/// Manifest files that are scanned as a fallback ONLY when no sibling lockfile for
/// the same ecosystem exists in that directory.
pub(crate) fn manifest_fallback_kind_for_name(file_name: &str) -> Option<LockfileEcosystem> {
    let lower = file_name.to_ascii_lowercase();
    if lower == "package.json" {
        Some(LockfileEcosystem::Npm)
    } else if lower == "build.gradle" || lower == "build.gradle.kts" {
        Some(LockfileEcosystem::Gradle)
    } else if lower.ends_with(".csproj") {
        Some(LockfileEcosystem::NuGet)
    } else if lower == "composer.json" {
        Some(LockfileEcosystem::Php)
    } else if lower == "pyproject.toml" {
        Some(LockfileEcosystem::Python)
    } else {
        None
    }
}

/// Ecosystem family key used to suppress manifest fallback when a sibling lockfile exists.
pub(crate) fn manifest_family(eco: LockfileEcosystem) -> &'static str {
    match eco {
        LockfileEcosystem::Npm
        | LockfileEcosystem::Pnpm
        | LockfileEcosystem::Yarn
        | LockfileEcosystem::Bun => "js",
        LockfileEcosystem::Cargo => "cargo",
        LockfileEcosystem::Go => "go",
        LockfileEcosystem::Python => "python",
        LockfileEcosystem::Maven => "maven",
        LockfileEcosystem::Gradle => "gradle",
        LockfileEcosystem::NuGet => "nuget",
        LockfileEcosystem::Ruby => "ruby",
        LockfileEcosystem::Php => "php",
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

    // 2. Manifest -> sibling/ancestor lockfile lookup, falling back to the manifest itself
    //    when no lockfile exists.
    let candidates: &[(&str, LockfileEcosystem)] = match lower.as_str() {
        "cargo.toml" => &[("Cargo.lock", LockfileEcosystem::Cargo)],
        "package.json" => &[
            ("package-lock.json", LockfileEcosystem::Npm),
            ("pnpm-lock.yaml", LockfileEcosystem::Pnpm),
            ("yarn.lock", LockfileEcosystem::Yarn),
            ("bun.lock", LockfileEcosystem::Bun),
        ],
        "pyproject.toml" | "setup.py" | "setup.cfg" | "pipfile" => &[
            ("uv.lock", LockfileEcosystem::Python),
            ("poetry.lock", LockfileEcosystem::Python),
            ("Pipfile.lock", LockfileEcosystem::Python),
            ("requirements.txt", LockfileEcosystem::Python),
        ],
        "build.gradle" | "build.gradle.kts" => &[("gradle.lockfile", LockfileEcosystem::Gradle)],
        "composer.json" => &[("composer.lock", LockfileEcosystem::Php)],
        "gemfile" => &[("Gemfile.lock", LockfileEcosystem::Ruby)],
        other if other.ends_with(".csproj") => &[("packages.lock.json", LockfileEcosystem::NuGet)],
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

    // Fallback: parse the manifest itself when no lockfile exists.
    if let Some(eco) = manifest_fallback_kind_for_name(fname) {
        let abs = root.join(rel);
        if contained_regular_file(root_canon, &abs).is_some() {
            return Some((finding_rel_path.to_owned(), abs, eco));
        }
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
    let fname = abs_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let graph = match eco {
        LockfileEcosystem::Cargo => {
            let toml =
                safe_read_contained_lockfile(root_canon, &abs_path.with_file_name("Cargo.toml"));
            LockfileGraph::parse_cargo_lock_with_manifest(rel_path, &content, toml.as_deref())
        }
        LockfileEcosystem::Npm => {
            if fname == "package.json" {
                LockfileGraph::parse_package_json(rel_path, &content)
            } else {
                LockfileGraph::parse_package_lock_json(rel_path, &content)
            }
        }
        LockfileEcosystem::Pnpm => LockfileGraph::parse_pnpm_lock_yaml(rel_path, &content),
        LockfileEcosystem::Yarn => {
            let pkg_json =
                safe_read_contained_lockfile(root_canon, &abs_path.with_file_name("package.json"));
            LockfileGraph::parse_yarn_lock_with_package_json(
                rel_path,
                &content,
                pkg_json.as_deref(),
            )
        }
        LockfileEcosystem::Bun => LockfileGraph::parse_bun_lock(rel_path, &content),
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
        LockfileEcosystem::Maven => LockfileGraph::parse_pom_xml(rel_path, &content),
        LockfileEcosystem::Gradle => {
            if fname == "gradle.lockfile" {
                LockfileGraph::parse_gradle_lockfile(rel_path, &content)
            } else {
                LockfileGraph::parse_build_gradle(rel_path, &content)
            }
        }
        LockfileEcosystem::NuGet => {
            if fname == "packages.lock.json" {
                LockfileGraph::parse_packages_lock_json(rel_path, &content)
            } else {
                LockfileGraph::parse_csproj(rel_path, &content)
            }
        }
        LockfileEcosystem::Ruby => {
            let gemfile =
                safe_read_contained_lockfile(root_canon, &abs_path.with_file_name("Gemfile"));
            LockfileGraph::parse_gemfile_lock(rel_path, &content, gemfile.as_deref())
        }
        LockfileEcosystem::Php => {
            if fname == "composer.json" {
                LockfileGraph::parse_composer_json(rel_path, &content)
            } else {
                let manifest = safe_read_contained_lockfile(
                    root_canon,
                    &abs_path.with_file_name("composer.json"),
                );
                LockfileGraph::parse_composer_lock_with_manifest(
                    rel_path,
                    &content,
                    manifest.as_deref(),
                )
            }
        }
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
    let mut cache: HashMap<(String, String), Option<LockfileGraph>> = HashMap::new();
    enrich_sca_findings_with_cache(roots, findings, &mut cache)
}

/// Same as [`enrich_sca_findings`], reusing an already-populated lockfile graph cache
/// keyed by `(normalized_root, lockfile_rel_path)` so large lockfiles are only parsed once.
pub(crate) fn enrich_sca_findings_with_cache(
    roots: &[PathBuf],
    findings: &mut [Finding],
    cache: &mut HashMap<(String, String), Option<LockfileGraph>>,
) -> ScaEnrichStats {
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
        let versions: Vec<_> = g.nodes.iter().filter(|n| n.name == "fflate").collect();
        assert_eq!(versions.len(), 1, "{versions:?}");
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

    #[test]
    fn parses_maven_pom_with_properties_dependency_management_and_test_scope() {
        let pom = r#"<project>
  <modelVersion>4.0.0</modelVersion>
  <groupId>com.acme</groupId>
  <artifactId>billing</artifactId>
  <version>1.0.0</version>
  <properties>
    <jackson.version>2.13.0</jackson.version>
    <log4j.version>2.14.1</log4j.version>
  </properties>
  <dependencyManagement>
    <dependencies>
      <dependency>
        <groupId>com.fasterxml.jackson.core</groupId>
        <artifactId>jackson-databind</artifactId>
        <version>${jackson.version}</version>
      </dependency>
    </dependencies>
  </dependencyManagement>
  <dependencies>
    <dependency>
      <groupId>org.apache.logging.log4j</groupId>
      <artifactId>log4j-core</artifactId>
      <version>${log4j.version}</version>
    </dependency>
    <dependency>
      <groupId>com.fasterxml.jackson.core</groupId>
      <artifactId>jackson-databind</artifactId>
    </dependency>
    <dependency>
      <groupId>junit</groupId>
      <artifactId>junit</artifactId>
      <version>4.13</version>
      <scope>test</scope>
    </dependency>
  </dependencies>
</project>"#;
        let g = LockfileGraph::parse_pom_xml("pom.xml", pom);
        let log4j = g
            .shortest_path("org.apache.logging.log4j:log4j-core", Some("2.14.1"))
            .expect("log4j");
        assert!(log4j.is_direct);
        assert_eq!(log4j.target_line, Some(22));
        assert!(!log4j.nodes.last().unwrap().is_dev);

        let jackson = g
            .shortest_path(
                "com.fasterxml.jackson.core:jackson-databind",
                Some("2.13.0"),
            )
            .expect("jackson from dependencyManagement");
        assert!(jackson.is_direct);
        assert!(!jackson.nodes.last().unwrap().is_dev);

        let junit = g
            .shortest_path("junit:junit", Some("4.13"))
            .expect("junit test dep");
        assert!(junit.nodes.last().unwrap().is_dev);
    }

    #[test]
    fn parses_gradle_lockfile_and_build_gradle_groovy_and_kts() {
        let lock = r#"# Gradle lockfile
org.apache.logging.log4j:log4j-core:2.14.1=compileClasspath,runtimeClasspath
junit:junit:4.13=testCompileClasspath,testRuntimeClasspath
empty=
"#;
        let g = LockfileGraph::parse_gradle_lockfile("gradle.lockfile", lock);
        let log4j = g
            .shortest_path("org.apache.logging.log4j:log4j-core", Some("2.14.1"))
            .expect("log4j");
        assert!(!log4j.nodes.last().unwrap().is_dev);
        assert_eq!(log4j.target_line, Some(2));
        let junit = g.shortest_path("junit:junit", Some("4.13")).expect("junit");
        assert!(junit.nodes.last().unwrap().is_dev);

        let build = r#"
val log4jVer = "2.14.1"
dependencies {
    implementation("org.apache.logging.log4j:log4j-core:$log4jVer")
    implementation group: 'com.google.guava', name: 'guava', version: '31.1-jre'
    testImplementation 'junit:junit:4.13'
}
"#;
        let g2 = LockfileGraph::parse_build_gradle("build.gradle.kts", build);
        assert!(g2
            .shortest_path("org.apache.logging.log4j:log4j-core", Some("2.14.1"))
            .is_some());
        assert!(g2
            .shortest_path("com.google.guava:guava", Some("31.1-jre"))
            .is_some());
        let test_dep = g2
            .shortest_path("junit:junit", Some("4.13"))
            .expect("junit");
        assert!(test_dep.nodes.last().unwrap().is_dev);
    }

    #[test]
    fn parses_nuget_ruby_php_bun_pipfile_pyproject_and_package_json() {
        // NuGet packages.lock.json + csproj
        let nuget_lock = r#"{
  "version": 1,
  "dependencies": {
    "net8.0": {
      "Microsoft.AspNetCore.Mvc.NewtonsoftJson": {
        "type": "Direct",
        "resolved": "8.0.0",
        "dependencies": { "Newtonsoft.Json": "12.0.1" }
      },
      "Newtonsoft.Json": {
        "type": "Transitive",
        "resolved": "12.0.1"
      }
    }
  }
}"#;
        let gn = LockfileGraph::parse_packages_lock_json("packages.lock.json", nuget_lock);
        let newton = gn
            .shortest_path("Newtonsoft.Json", Some("12.0.1"))
            .expect("newtonsoft");
        assert!(!newton.is_direct);
        assert_eq!(
            newton.direct_parent.as_ref().unwrap().name,
            "Microsoft.AspNetCore.Mvc.NewtonsoftJson"
        );

        let csproj = r#"<Project Sdk="Microsoft.NET.Sdk">
  <ItemGroup>
    <PackageReference Include="Newtonsoft.Json" Version="12.0.1" />
  </ItemGroup>
</Project>"#;
        let gc = LockfileGraph::parse_csproj("App.csproj", csproj);
        assert_eq!(
            gc.shortest_path("Newtonsoft.Json", Some("12.0.1"))
                .unwrap()
                .target_line,
            Some(3)
        );

        // Ruby Gemfile.lock + Gemfile
        let gem_lock = r#"GEM
  remote: https://rubygems.org/
  specs:
    rails (6.1.0)
      rack (>= 2.0)
    rack (2.2.3)
    rspec (3.12.0)

PLATFORMS
  ruby

DEPENDENCIES
  rails (= 6.1.0)
  rspec
"#;
        let gemfile = "gem 'rails', '6.1.0'\ngroup :test do\n  gem 'rspec'\nend\n";
        let gr = LockfileGraph::parse_gemfile_lock("Gemfile.lock", gem_lock, Some(gemfile));
        let rack = gr.shortest_path("rack", Some("2.2.3")).expect("rack");
        assert_eq!(rack.direct_parent.as_ref().unwrap().name, "rails");
        assert!(!rack.nodes.last().unwrap().is_dev);
        assert!(
            gr.shortest_path("rspec", None)
                .unwrap()
                .nodes
                .last()
                .unwrap()
                .is_dev
        );

        // PHP composer.lock + composer.json
        let comp_lock = r#"{
  "packages": [
    {"name": "laravel/framework", "version": "v9.0.0", "require": {"symfony/http-foundation": "^5.4"}},
    {"name": "symfony/http-foundation", "version": "v5.4.0"}
  ],
  "packages-dev": [
    {"name": "phpunit/phpunit", "version": "9.5.0"}
  ]
}"#;
        let gp = LockfileGraph::parse_composer_lock("composer.lock", comp_lock);
        let symf = gp
            .shortest_path("symfony/http-foundation", Some("5.4.0"))
            .expect("symfony");
        assert_eq!(
            symf.direct_parent.as_ref().unwrap().name,
            "laravel/framework"
        );
        assert!(!symf.nodes.last().unwrap().is_dev);
        assert!(
            gp.shortest_path("phpunit/phpunit", Some("9.5.0"))
                .unwrap()
                .nodes
                .last()
                .unwrap()
                .is_dev
        );

        // Bun bun.lock (JSONC with trailing commas & comment)
        let bun = r#"{
  // Bun lockfile
  "lockfileVersion": 1,
  "workspaces": {
    "": {
      "name": "bun-app",
      "dependencies": { "express": "^4.18.0" },
      "devDependencies": { "minimist": "1.2.5" },
    },
  },
  "packages": {
    "express": ["express@4.18.2", "", { "dependencies": { "qs": "6.11.0" } }, "sha512-a"],
    "qs": ["qs@6.11.0", "", {}, "sha512-b"],
    "minimist": ["minimist@1.2.5", "", {}, "sha512-c"],
  },
}"#;
        let gb = LockfileGraph::parse_bun_lock("bun.lock", bun);
        let qs = gb.shortest_path("qs", Some("6.11.0")).expect("bun qs");
        assert_eq!(qs.direct_parent.as_ref().unwrap().name, "express");
        assert!(!qs.nodes.last().unwrap().is_dev);
        assert!(
            gb.shortest_path("minimist", Some("1.2.5"))
                .unwrap()
                .nodes
                .last()
                .unwrap()
                .is_dev
        );

        // Python Pipfile.lock + pyproject.toml
        let pipfile = r#"{"default":{"urllib3":{"version":"==1.26.4"}},"develop":{"pytest":{"version":"==7.0.0"}}}"#;
        let gpf = LockfileGraph::parse_pipfile_lock("Pipfile.lock", pipfile);
        assert!(
            !gpf.shortest_path("urllib3", Some("1.26.4"))
                .unwrap()
                .nodes
                .last()
                .unwrap()
                .is_dev
        );
        assert!(
            gpf.shortest_path("pytest", Some("7.0.0"))
                .unwrap()
                .nodes
                .last()
                .unwrap()
                .is_dev
        );

        let pyproject = "[project]\nname = \"api\"\ndependencies = [\n  \"urllib3==1.26.4\",\n  \"requests~=2.25.0\",\n]\n[project.optional-dependencies]\ndev = [\"pytest==7.0.0\"]\n";
        let gpp = LockfileGraph::parse_pyproject_toml("pyproject.toml", pyproject);
        assert!(
            !gpp.shortest_path("urllib3", Some("1.26.4"))
                .unwrap()
                .nodes
                .last()
                .unwrap()
                .is_dev
        );
        assert!(
            gpp.shortest_path("pytest", Some("7.0.0"))
                .unwrap()
                .nodes
                .last()
                .unwrap()
                .is_dev
        );

        // npm package.json fallback
        let pkg = r#"{"name":"app","version":"1.0.0","dependencies":{"lodash":"^4.17.15"},"devDependencies":{"minimist":"~1.2.5"}}"#;
        let gpj = LockfileGraph::parse_package_json("package.json", pkg);
        let lod = gpj
            .shortest_path("lodash", Some("4.17.15"))
            .expect("lodash");
        assert!(!lod.nodes.last().unwrap().is_dev);
        let mini = gpj
            .shortest_path("minimist", Some("1.2.5"))
            .expect("minimist");
        assert!(mini.nodes.last().unwrap().is_dev);

        // peerDependencies must NOT be treated as installed packages (avoids monorepo FPs).
        let peer_pkg = r#"{"name":"ui","version":"1.0.0","peerDependencies":{"@sveltejs/kit":"^3.0.1"},"dependencies":{"zod":"3.23.8"}}"#;
        let gpeer = LockfileGraph::parse_package_json("packages/ui/package.json", peer_pkg);
        assert!(gpeer.shortest_path("@sveltejs/kit", None).is_none());
        assert!(gpeer.shortest_path("zod", Some("3.23.8")).is_some());

        // Unbounded `>=` ranges in requirements.txt / pyproject.toml / package.json must not
        // invent an installed lower-bound version (e.g. `pydantic>=2.0` resolves to latest, not 2.0).
        let reqs = "transformers==5.10.1\npydantic>=2.0\nrequests>=2.25.0,<2.30.0\n";
        let greq = LockfileGraph::parse_requirements_txt("requirements.txt", reqs);
        assert!(greq.shortest_path("transformers", Some("5.10.1")).is_some());
        assert!(greq.shortest_path("requests", Some("2.25.0")).is_some());
        let pyd = greq.shortest_path("pydantic", None).expect("pydantic node");
        assert!(
            pyd.nodes.last().unwrap().version.is_empty(),
            "unbounded pydantic>=2.0 must not fabricate an installed version"
        );
        assert_eq!(extract_manifest_semver(">=2.0.0"), None);
        assert_eq!(
            extract_manifest_semver(">=1.2.3 <2.0.0").as_deref(),
            Some("1.2.3")
        );
    }

    #[test]
    fn ancestor_lockfile_suppresses_workspace_member_manifest_fallbacks() {
        let combined = crate::cve_packages::combine_lockfiles_and_fallbacks(
            vec![("pnpm-lock.yaml".into(), LockfileEcosystem::Pnpm)],
            vec![
                ("package.json".into(), LockfileEcosystem::Npm),
                ("packages/ui/package.json".into(), LockfileEcosystem::Npm),
                (
                    "packages/features/package.json".into(),
                    LockfileEcosystem::Npm,
                ),
                (
                    "services/api/pyproject.toml".into(),
                    LockfileEcosystem::Python,
                ),
            ],
        );
        let paths: Vec<&str> = combined.iter().map(|(p, _)| p.as_str()).collect();
        assert_eq!(paths, vec!["pnpm-lock.yaml", "services/api/pyproject.toml"]);
    }
}
