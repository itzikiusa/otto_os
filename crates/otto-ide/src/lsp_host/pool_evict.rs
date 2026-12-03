//! RSS accounting, status snapshots, manifest file-watch notifications,
//! workspace-switch eviction, and inactive-first LRU victim selection for [`LspPool`].

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use tokio::sync::mpsc;

use super::eslint::ESLINT_LANG;
use super::pool::{
    Ctl, Entry, EvictReason, LspPool, PoolKey, LSP_RSS_BUDGET_BYTES, MAX_ESLINT_SERVERS,
    MAX_GLOBAL_SERVERS, MAX_SERVERS_PER_OWNER,
};
#[cfg(unix)]
use super::pool_spawn::kill_process_group_sync;
use super::pool_spawn::{sample_pids_fd_counts, sample_pids_rss_bytes};
use super::servers;
use crate::plugins::IdePluginRegistry;
use crate::types::{IdeLspAvailableServer, IdeLspServerStat, IdeLspStatusResp};

fn is_companion(k: &PoolKey) -> bool {
    k.lang == ESLINT_LANG
}

fn is_build_manifest_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    if low.ends_with(".sln")
        || low.ends_with(".slnx")
        || low.ends_with(".csproj")
        || low.ends_with(".fsproj")
        || low.ends_with(".vbproj")
    {
        return true;
    }
    matches!(
        name,
        "pom.xml"
            | "build.gradle"
            | "build.gradle.kts"
            | "settings.gradle"
            | "settings.gradle.kts"
            | "gradle.properties"
            | "go.mod"
            | "go.sum"
            | "go.work"
            | "Cargo.toml"
            | "Cargo.lock"
            | "build.zig"
            | "build.zig.zon"
            | "CMakeLists.txt"
            | "CMakePresets.json"
            | "CMakeUserPresets.json"
            | "compile_commands.json"
            | "meson.build"
            | ".clangd"
            | ".clang-format"
            | "global.json"
            | "Directory.Build.props"
            | "Directory.Packages.props"
            | "nuget.config"
            | "NuGet.Config"
            | "package.json"
            | "package-lock.json"
            | "pnpm-lock.yaml"
            | "yarn.lock"
            | "tsconfig.json"
            | "jsconfig.json"
            | "angular.json"
            | "svelte.config.js"
            | "svelte.config.ts"
            | "svelte.config.mjs"
            | "next.config.ts"
            | "next.config.mjs"
            | "next.config.js"
            | "nuxt.config.ts"
            | "nuxt.config.js"
            | "vite.config.ts"
            | "vite.config.js"
            | "vitest.config.ts"
            | "jest.config.ts"
            | "jest.config.js"
            | "playwright.config.ts"
            | "karma.conf.js"
            | "pyproject.toml"
            | "uv.lock"
            | "poetry.lock"
            | "requirements.txt"
    )
}

impl LspPool {
    /// Terminate and evict all pooled language server processes immediately.
    pub fn shutdown(&self) {
        let evicted: Vec<Entry> = {
            let mut entries = self.lock();
            entries.drain().map(|(_, e)| e).collect()
        };
        Self::finish_evicted_entries(evicted, EvictReason::Shutdown);
    }

    pub(super) fn finish_evicted_entries(evicted: Vec<Entry>, reason: EvictReason) {
        for entry in evicted {
            #[cfg(unix)]
            if let Some(pid) = entry.child_pid {
                kill_process_group_sync(pid);
            }
            let _ = entry.ctl.send(Ctl::Evict(reason));
        }
    }

    /// Stop local `lang` servers at or under `root` (the project's toolchain
    /// changed); attached editors reattach and get a server on the new binary.
    pub fn evict_local_lang_under_root(&self, lang: &str, root: &str) {
        let root = Path::new(root.trim_end_matches('/'));
        let evicted: Vec<Entry> = {
            let mut entries = self.lock();
            let keys: Vec<PoolKey> = entries
                .keys()
                .filter(|k| {
                    k.lang == lang && k.ssh.is_none() && Path::new(&k.root).starts_with(root)
                })
                .cloned()
                .collect();
            keys.iter().filter_map(|k| entries.remove(k)).collect()
        };
        Self::finish_evicted_entries(evicted, EvictReason::ToolchainChanged);
    }

    pub(super) fn evict_stale_go_servers(&self) {
        let local_go_keys: Vec<PoolKey> = self
            .lock()
            .keys()
            .filter(|k| k.lang == "go" && k.ssh.is_none())
            .cloned()
            .collect();
        if local_go_keys.is_empty() {
            return;
        }
        let desired: HashMap<PoolKey, (Vec<String>, Vec<String>)> = local_go_keys
            .into_iter()
            .map(|k| {
                let tags = self.go_build_tags(&k.root);
                let canon_tags = crate::go_build_tags::canonicalize_go_build_tags(&tags);
                (k, (tags, canon_tags))
            })
            .collect();

        let mut evicted = Vec::new();
        {
            let mut entries = self.lock();
            for (k, (want_tags, want_canon)) in desired {
                let changed = k.go_build_tags != want_canon
                    || entries
                        .get(&k)
                        .is_some_and(|e| e.go_build_tags != want_tags);
                if changed {
                    if let Some(removed) = entries.remove(&k) {
                        evicted.push(removed);
                    }
                }
            }
        }
        Self::finish_evicted_entries(evicted, EvictReason::BuildTagsChanged);
    }

    fn cached_attached_roots(&self, root: &str) -> Vec<String> {
        match &self.environments {
            Some(envs) => envs.cached_additional_roots(root),
            None => Vec::new(),
        }
    }

    pub(super) fn compute_entry_rss_map(
        &self,
        snapshot: &[(PoolKey, Option<u32>)],
    ) -> HashMap<PoolKey, u64> {
        if let Some(probe) = &self.rss_probe_override {
            return snapshot
                .iter()
                .map(|(k, pid)| (k.clone(), probe(k, *pid)))
                .collect();
        }
        let pids: Vec<u32> = snapshot.iter().filter_map(|(_, pid)| *pid).collect();
        let by_pid = sample_pids_rss_bytes(&pids);
        snapshot
            .iter()
            .map(|(k, pid)| {
                let rss = pid.and_then(|p| by_pid.get(&p).copied()).unwrap_or(0);
                (k.clone(), rss)
            })
            .collect()
    }

    /// Snapshot live pooled language servers and combined child RSS.
    pub fn status_snapshot(
        &self,
        viewer: Option<&otto_core::domain::User>,
        data_dir: Option<&Path>,
        plugins: Option<&IdePluginRegistry>,
    ) -> IdeLspStatusResp {
        let raw: Vec<(PoolKey, Option<u32>, usize, usize)> = self
            .lock()
            .iter()
            .map(|(k, e)| {
                (
                    k.clone(),
                    e.child_pid,
                    e.active_clients.load(Ordering::Acquire),
                    e.open_docs.load(Ordering::Acquire),
                )
            })
            .collect();
        let pid_pairs: Vec<(PoolKey, Option<u32>)> =
            raw.iter().map(|(k, pid, _, _)| (k.clone(), *pid)).collect();
        let rss_map = self.compute_entry_rss_map(&pid_pairs);
        let live_pids: Vec<u32> = pid_pairs.iter().filter_map(|(_, pid)| *pid).collect();
        let fd_map = sample_pids_fd_counts(&live_pids);
        let total_rss_bytes: u64 = rss_map.values().copied().sum();
        let active_server_count = raw.len();

        let is_root = viewer.is_none_or(otto_core::auth::root_authority);
        let viewer_id = viewer.map(|u| u.id.as_str()).unwrap_or("");
        let mut servers_out: Vec<IdeLspServerStat> = raw
            .into_iter()
            .filter(|(k, _, _, _)| is_root || k.owner == viewer_id)
            .map(
                |(k, pid, active_clients, open_documents)| IdeLspServerStat {
                    rss_bytes: rss_map.get(&k).copied().unwrap_or(0),
                    fd_count: pid.and_then(|p| fd_map.get(&p).copied()),
                    language: k.lang,
                    root: k.root,
                    owner: k.owner,
                    pid: is_root.then_some(pid).flatten(),
                    active_clients,
                    open_documents,
                    remote_ssh: k.ssh.is_some(),
                },
            )
            .collect();
        servers_out.sort_by(|a, b| a.language.cmp(&b.language).then(a.root.cmp(&b.root)));

        let available_servers = match (data_dir, plugins) {
            (Some(dd), Some(pl)) => servers::detect_all_with_ide(dd, pl),
            _ => servers::detect_all(),
        }
        .into_iter()
        .map(|r| IdeLspAvailableServer {
            language: r.lang,
            available: r.available,
            command: r.command,
            install_command: r.install_command,
        })
        .collect();

        IdeLspStatusResp {
            active_server_count,
            max_servers_per_owner: MAX_SERVERS_PER_OWNER,
            max_global_servers: MAX_GLOBAL_SERVERS,
            total_rss_bytes,
            rss_budget_bytes: LSP_RSS_BUDGET_BYTES,
            servers: servers_out,
            available_servers,
        }
    }

    pub fn notify_watched_file_if_build_manifest(&self, path: &Path, change_type: u8) {
        let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
            return;
        };
        if is_build_manifest_name(name) {
            self.notify_watched_file(path, change_type);
        }
    }

    /// `workspace/didChangeWatchedFiles` for one local file (1 created, 2 changed,
    /// 3 deleted) to every pooled server whose root holds it. The IDE's own writes
    /// and git checkouts call this: the servers don't watch the disk themselves, so a
    /// closed file changed under them stays stale (gopls, pyright) until restart.
    /// [`Self::notify_watched_file`] for files a git operation rewrote: changed, or
    /// deleted when gone. Coalesces changes into a single `workspace/didChangeWatchedFiles`
    /// notification per affected LSP actor instead of sending one RPC per path.
    pub fn notify_watched_files(&self, paths: &[PathBuf]) {
        if paths.is_empty() {
            return;
        }
        let snapshot: Vec<(PathBuf, mpsc::UnboundedSender<Ctl>)> = self
            .lock()
            .iter()
            .filter(|(k, _)| k.ssh.is_none())
            .map(|(k, e)| (PathBuf::from(&k.root), e.ctl.clone()))
            .collect();
        if snapshot.is_empty() {
            return;
        }
        let mut batches: Vec<Vec<(String, u8)>> = vec![Vec::new(); snapshot.len()];
        for p in paths {
            let change_type = if p.exists() { 2 } else { 3 };
            let mut uri_cache: Option<String> = None;
            for (idx, (root, _)) in snapshot.iter().enumerate() {
                if p.starts_with(root) {
                    let uri = uri_cache
                        .get_or_insert_with(|| otto_core::paths::path_to_file_uri(p))
                        .clone();
                    batches[idx].push((uri, change_type));
                }
            }
        }
        for ((_, ctl), changes) in snapshot.into_iter().zip(batches) {
            if !changes.is_empty() {
                let _ = ctl.send(Ctl::WatchedFiles(changes));
            }
        }
    }

    pub fn notify_watched_file(&self, path: &Path, change_type: u8) {
        let uri = otto_core::paths::path_to_file_uri(path);
        let candidates: Vec<(PoolKey, mpsc::UnboundedSender<Ctl>)> = self
            .lock()
            .iter()
            .filter(|(k, _)| k.ssh.is_none())
            .map(|(k, e)| (k.clone(), e.ctl.clone()))
            .collect();
        for (k, ctl) in candidates {
            if path.starts_with(Path::new(&k.root)) {
                let _ = ctl.send(Ctl::WatchedFile {
                    uri: uri.clone(),
                    change_type,
                });
            }
        }
    }

    pub fn evict_detached_other_roots_for_user(
        &self,
        owner: &str,
        matched_root: &Path,
        primary_root: &Path,
        additional_roots: &[PathBuf],
    ) {
        let mut keep_roots = HashSet::with_capacity(2 + additional_roots.len());
        let insert_clean = |set: &mut HashSet<String>, s: &str| {
            let trimmed = s.trim().trim_end_matches('/');
            if !trimmed.is_empty() {
                set.insert(trimmed.to_string());
            }
        };
        insert_clean(&mut keep_roots, &matched_root.to_string_lossy());
        insert_clean(&mut keep_roots, &primary_root.to_string_lossy());
        for ar in additional_roots {
            insert_clean(&mut keep_roots, &ar.to_string_lossy());
        }
        for ar in self.cached_attached_roots(&primary_root.to_string_lossy()) {
            insert_clean(&mut keep_roots, &ar);
        }
        for ar in self.cached_attached_roots(&matched_root.to_string_lossy()) {
            insert_clean(&mut keep_roots, &ar);
        }
        if keep_roots.is_empty() {
            return;
        }
        let snapshot_keys: Vec<PoolKey> = self
            .lock()
            .iter()
            .filter(|(k, e)| {
                k.owner == owner && k.ssh.is_none() && e.active_clients.load(Ordering::Acquire) == 0
            })
            .map(|(k, _)| k.clone())
            .collect();
        let victims: Vec<PoolKey> = snapshot_keys
            .into_iter()
            .filter(|k| {
                let kr = k.root.trim().trim_end_matches('/');
                !keep_roots.contains(kr)
                    && !self
                        .cached_attached_roots(kr)
                        .iter()
                        .any(|ar| keep_roots.contains(ar.trim().trim_end_matches('/')))
            })
            .collect();
        if victims.is_empty() {
            return;
        }
        let mut evicted = Vec::new();
        {
            let mut entries = self.lock();
            for victim in victims {
                if entries
                    .get(&victim)
                    .is_some_and(|e| e.active_clients.load(Ordering::Acquire) == 0)
                {
                    if let Some(removed) = entries.remove(&victim) {
                        evicted.push(removed);
                    }
                }
            }
        }
        Self::finish_evicted_entries(evicted, EvictReason::WorkspaceSwitched);
    }

    pub(super) fn pick_victim(
        entries: &HashMap<PoolKey, Entry>,
        protected_key: Option<&PoolKey>,
        owner_filter: Option<&str>,
        companion_filter: Option<bool>,
        inactive_only: bool,
    ) -> Option<PoolKey> {
        let candidates = || {
            entries.iter().filter(|(k, _)| {
                protected_key != Some(*k)
                    && owner_filter.is_none_or(|o| k.owner == o)
                    && companion_filter.is_none_or(|c| is_companion(k) == c)
            })
        };
        let tier1 = candidates()
            .filter(|(_, e)| {
                e.active_clients.load(Ordering::Acquire) == 0
                    && e.open_docs.load(Ordering::Acquire) == 0
            })
            .min_by_key(|(_, e)| e.last_active.load(Ordering::Acquire))
            .map(|(k, _)| k.clone());
        if tier1.is_some() {
            return tier1;
        }
        let tier2 = candidates()
            .filter(|(_, e)| e.active_clients.load(Ordering::Acquire) == 0)
            .min_by_key(|(_, e)| e.last_active.load(Ordering::Acquire))
            .map(|(k, _)| k.clone());
        if tier2.is_some() || inactive_only {
            return tier2;
        }
        candidates()
            .min_by_key(|(_, e)| e.last_active.load(Ordering::Acquire))
            .map(|(k, _)| k.clone())
    }

    /// Make room for `protected_key` among the servers of its own class: an ESLint
    /// server counts against [`MAX_ESLINT_SERVERS`] and only ever evicts another ESLint
    /// server, so linting never costs the user their tsserver (and the reverse).
    pub(super) fn evict_count_excess(
        entries: &mut HashMap<PoolKey, Entry>,
        owner: &str,
        protected_key: &PoolKey,
        reserve_slot: usize,
    ) -> Vec<Entry> {
        let mut out = Vec::new();
        let companion = is_companion(protected_key);
        let (owner_cap, global_cap) = if companion {
            (MAX_ESLINT_SERVERS, MAX_ESLINT_SERVERS)
        } else {
            (MAX_SERVERS_PER_OWNER, MAX_GLOBAL_SERVERS)
        };
        let peer = |k: &PoolKey| k != protected_key && is_companion(k) == companion;
        let owner_cap = owner_cap.saturating_sub(reserve_slot);
        while entries
            .keys()
            .filter(|k| k.owner == owner && peer(k))
            .count()
            > owner_cap
        {
            let Some(victim) = Self::pick_victim(
                entries,
                Some(protected_key),
                Some(owner),
                Some(companion),
                false,
            ) else {
                break;
            };
            if let Some(evicted) = entries.remove(&victim) {
                out.push(evicted);
            }
        }
        let global_cap = global_cap.saturating_sub(reserve_slot);
        while entries.keys().filter(|k| peer(k)).count() > global_cap {
            let Some(victim) =
                Self::pick_victim(entries, Some(protected_key), None, Some(companion), false)
            else {
                break;
            };
            if let Some(evicted) = entries.remove(&victim) {
                out.push(evicted);
            }
        }
        out
    }

    /// Enforce [`LSP_RSS_BUDGET_BYTES`] (`1.2 GiB`) by evicting servers that no
    /// socket is attached to, never `protected_key`. A server an editor is
    /// using is never killed for memory: staying over budget is the lesser harm
    /// (the count caps still bound how many servers exist).
    pub fn enforce_rss_budget(&self, protected_key: Option<&PoolKey>) {
        let pid_pairs: Vec<(PoolKey, Option<u32>)> = self
            .lock()
            .iter()
            .map(|(k, e)| (k.clone(), e.child_pid))
            .collect();
        if pid_pairs.len() <= 1 {
            return;
        }
        let rss_map = self.compute_entry_rss_map(&pid_pairs);
        let mut total: u64 = rss_map.values().copied().sum();
        if total <= LSP_RSS_BUDGET_BYTES {
            return;
        }
        let mut evicted_out = Vec::new();
        {
            let mut entries = self.lock();
            while total > LSP_RSS_BUDGET_BYTES && entries.len() > 1 {
                let victim = Self::pick_victim(&entries, protected_key, None, None, true);
                let Some(vk) = victim else {
                    break;
                };
                if let Some(evicted) = entries.remove(&vk) {
                    total = total.saturating_sub(rss_map.get(&vk).copied().unwrap_or(0));
                    evicted_out.push(evicted);
                } else {
                    break;
                }
            }
        }
        Self::finish_evicted_entries(evicted_out, EvictReason::MemoryBudget);
    }
}

/// Select idle pooled language servers (`active_clients == 0` and idle for at
/// least `idle_after`) whose resident memory meets or exceeds
/// `rss_threshold_bytes`, ordered heaviest-RSS-first so idle bloat (e.g.
/// `jdtls` / `rust-analyzer`) can be evicted proactively.
#[allow(dead_code)]
pub(crate) fn select_idle_memory_evictions(
    entries: &[(PoolKey, u64, std::time::Duration, usize)],
    idle_after: std::time::Duration,
    rss_threshold_bytes: u64,
) -> Vec<PoolKey> {
    let mut victims: Vec<(PoolKey, u64, std::time::Duration)> = entries
        .iter()
        .filter(|(_, rss, idle_for, active)| {
            *active == 0 && *idle_for >= idle_after && *rss >= rss_threshold_bytes
        })
        .map(|(k, rss, idle_for, _)| (k.clone(), *rss, *idle_for))
        .collect();
    victims.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| b.2.cmp(&a.2)));
    victims.into_iter().map(|(k, _, _)| k).collect()
}

#[cfg(test)]
mod idle_memory_eviction_tests {
    use super::*;
    use std::time::Duration;

    fn key(lang: &str, root: &str) -> PoolKey {
        PoolKey {
            lang: lang.into(),
            root: root.into(),
            owner: "u1".into(),
            ssh: None,
            go_build_tags: Vec::new(),
        }
    }

    #[test]
    fn select_idle_memory_evictions_orders_heaviest_idle_above_threshold_first() {
        let k_active = key("java", "/active");
        let k_small = key("rust", "/small");
        let k_recent = key("rust", "/recent");
        let k_heavy = key("java", "/heavy");
        let k_med = key("rust", "/med");

        let entries = vec![
            (
                k_active.clone(),
                900 * 1024 * 1024,
                Duration::from_secs(600),
                1,
            ),
            (
                k_small.clone(),
                120 * 1024 * 1024,
                Duration::from_secs(600),
                0,
            ),
            (
                k_recent.clone(),
                800 * 1024 * 1024,
                Duration::from_secs(30),
                0,
            ),
            (
                k_med.clone(),
                550 * 1024 * 1024,
                Duration::from_secs(400),
                0,
            ),
            (
                k_heavy.clone(),
                950 * 1024 * 1024,
                Duration::from_secs(350),
                0,
            ),
        ];
        let victims =
            select_idle_memory_evictions(&entries, Duration::from_secs(300), 512 * 1024 * 1024);
        assert_eq!(victims, vec![k_heavy, k_med]);
    }
}
