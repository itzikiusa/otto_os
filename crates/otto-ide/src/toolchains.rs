//! OS/arch-aware SDK, Language Server (LSP), and Debug Adapter (DAP) manager
//! and background installer (`ToolchainManager`).
//!
//! Works transparently on both `IdeTargetKind::Local` (storing managed SDKs
//! under `<data_dir>/toolchains/<ecosystem>/...`) and `IdeTargetKind::Ssh`
//! (probing remote `uname -s -m` and installing into `$HOME/.otto/toolchains/...`
//! via [`TargetManager`]).

mod detected;
pub(crate) mod discovery;
mod installer;
pub(crate) mod installer_remote;
pub(crate) mod installer_tools;
pub(crate) mod installer_unity;
mod jobs;
mod llvm_install;
pub(crate) mod llvm_manifest;
mod local_registry;
pub(crate) mod remote_probe;

#[cfg(test)]
use self::detected::scan_detected_sdks;
use self::detected::scan_detected_sdks_with_search;
use self::discovery::{
    canonical_key, collect_managed_bin_dirs, discover_local_dap_with_search,
    discover_local_dap_with_shell, discover_local_lsp_with_search, discover_local_lsp_with_shell,
    discover_local_sdks_with_shell, empty_tool, label_builtin_dap, mark_active_sdk,
    mark_go_tool_outdated, mark_zig_tool_outdated,
};
#[cfg(test)]
use self::discovery::{discover_local_dap, discover_local_lsp, discover_local_sdks};
pub(crate) use self::discovery::{
    find_executable_in, is_executable_file, read_subdirs, resolve_java_home_dir,
    system_search_dirs, system_search_dirs_with_shell,
};
pub(crate) use self::local_registry::load_registered_local_sdks_by_host;
use self::local_registry::{
    host_key_for_target, load_all_local_host_sdks, normalize_and_validate_local_sdk,
};
pub(crate) use self::remote_probe::parse_ssh_probe_output;
use self::remote_probe::REMOTE_PROBE_SCRIPT;

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;
use dashmap::DashMap;
use otto_core::{new_id, Error, Result};
use otto_state::DbPool;
use sqlx::Row;
use tokio::sync::RwLock;

use crate::environments::shell_env::ShellEnvResolver;
use crate::target::{ResolvedTarget, TargetManager};
use crate::toolchains_catalog::{CatalogClient, CatalogSdkEntry, EcosystemKind, TargetPlatform};
use crate::types::{
    IdeEcosystemKind, IdeInstallJob, IdeInstallJobStatus, IdeInstalledSdk, IdeProjectEnvironment,
    IdeRegisterLocalSdkReq, IdeSshSpec, IdeTargetKind, IdeTargetSpec, IdeToolchainEcosystem,
    IdeToolchainsResp,
};

pub(super) const MAX_JOB_LOGS: usize = 400;
pub(super) const MAX_FINISHED_JOBS: usize = 16;
const LOCAL_TOOLCHAINS_CACHE_TTL: Duration = Duration::from_secs(60);
const MAX_LOCAL_TOOLCHAINS_CACHE_ENTRIES: usize = 16;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct LocalToolchainsCacheKey {
    project_roots: Vec<PathBuf>,
    active_env_sig: String,
    include_catalog: bool,
    local_sdks_gen: u64,
    custom_sdks_sig: String,
    shell_path: Option<String>,
    done_jobs_sig: String,
}

type LocalToolchainsCacheMap = HashMap<LocalToolchainsCacheKey, (Instant, IdeToolchainsResp)>;

/// Manages SDK/LSP/DAP discovery and background installation jobs across
/// local and remote SSH targets.
#[derive(Clone)]
pub struct ToolchainManager {
    data_dir: PathBuf,
    shell_env: Arc<ShellEnvResolver>,
    catalog: Arc<CatalogClient>,
    pub(super) jobs: Arc<DashMap<String, IdeInstallJob>>,
    pub(super) finished_order: Arc<Mutex<VecDeque<String>>>,
    allow_test_loopback: Arc<AtomicBool>,
    local_sdks_cache: Arc<RwLock<Option<Vec<IdeInstalledSdk>>>>,
    local_sdks_gen: Arc<AtomicU64>,
    local_list_cache: Arc<RwLock<LocalToolchainsCacheMap>>,
}

impl ToolchainManager {
    pub fn new(data_dir: PathBuf) -> Self {
        Self::with_shell_env(data_dir, Arc::new(ShellEnvResolver::new()))
    }

    pub fn with_shell_env(data_dir: PathBuf, shell_env: Arc<ShellEnvResolver>) -> Self {
        Self {
            data_dir,
            shell_env,
            catalog: Arc::new(CatalogClient::new()),
            jobs: Arc::new(DashMap::new()),
            finished_order: Arc::new(Mutex::new(VecDeque::new())),
            allow_test_loopback: Arc::new(AtomicBool::new(false)),
            local_sdks_cache: Arc::new(RwLock::new(None)),
            local_sdks_gen: Arc::new(AtomicU64::new(1)),
            local_list_cache: Arc::new(RwLock::new(HashMap::new())),
        }
    }

    pub(crate) fn shell_env_snapshot(&self) -> BTreeMap<String, String> {
        self.shell_env.vars_snapshot()
    }

    pub(crate) fn shell_path(&self) -> Option<String> {
        self.shell_env.vars_snapshot().get("PATH").cloned()
    }

    /// The `PATH` of the login shell, waiting for the first look at it.
    pub(crate) async fn loaded_shell_path(&self) -> Option<String> {
        self.shell_env.vars_or_load().await.remove("PATH")
    }

    /// The login shell's variables, for a command another computer sent
    /// (otto-remote-work picks what it hands on).
    pub async fn login_env(&self) -> BTreeMap<String, String> {
        self.shell_env.vars_or_load().await
    }

    pub(crate) fn local_sdks_generation(&self) -> u64 {
        self.local_sdks_gen.load(Ordering::Acquire)
    }

    pub(crate) async fn cached_local_sdks(&self, pool: &DbPool) -> Vec<IdeInstalledSdk> {
        if let Some(cached) = self.local_sdks_cache.read().await.as_ref() {
            return cached.clone();
        }
        let loaded = load_all_local_host_sdks(pool).await;
        let mut guard = self.local_sdks_cache.write().await;
        if let Some(existing) = guard.as_ref() {
            return existing.clone();
        }
        *guard = Some(loaded.clone());
        loaded
    }

    async fn invalidate_local_sdks_cache(&self) {
        *self.local_sdks_cache.write().await = None;
        self.local_list_cache.write().await.clear();
        self.local_sdks_gen.fetch_add(1, Ordering::Release);
    }

    pub(crate) fn allows_test_loopback(&self) -> bool {
        self.allow_test_loopback.load(Ordering::Relaxed)
    }

    /// Network requests the SDK catalog has started (tests: a path makes none).
    #[doc(hidden)]
    pub fn catalog_request_count(&self) -> usize {
        self.catalog.request_count()
    }

    #[doc(hidden)]
    pub fn seed_test_catalog_entry(
        &self,
        platform: TargetPlatform,
        ecosystem: IdeEcosystemKind,
        entry: CatalogSdkEntry,
    ) {
        self.allow_test_loopback.store(true, Ordering::Relaxed);
        self.catalog
            .seed_cached_entry(platform, EcosystemKind::from(ecosystem), entry);
        self.local_sdks_gen.fetch_add(1, Ordering::Release);
    }

    pub fn toolchains_dir(&self) -> PathBuf {
        self.data_dir.join("toolchains")
    }

    pub fn extra_local_bin_dirs(&self) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for root in self.local_toolchain_roots() {
            collect_managed_bin_dirs(&root, &mut out);
        }
        out
    }

    pub fn resolve_local_lsp_path(&self, ecosystem: IdeEcosystemKind) -> Option<PathBuf> {
        discover_local_lsp_with_shell(
            &self.local_toolchain_roots(),
            EcosystemKind::from(ecosystem),
            self.shell_path().as_deref(),
        )
        .path
        .map(PathBuf::from)
    }

    pub fn resolve_local_dap_path(&self, ecosystem: IdeEcosystemKind) -> Option<PathBuf> {
        discover_local_dap_with_shell(
            &self.local_toolchain_roots(),
            EcosystemKind::from(ecosystem),
            self.shell_path().as_deref(),
        )
        .path
        .map(PathBuf::from)
    }

    fn local_toolchain_roots(&self) -> Vec<PathBuf> {
        let mut roots = vec![self.toolchains_dir()];
        if !otto_core::e2e::isolated() {
            if let Some(d) = dirs::home_dir().map(|h| h.join(".otto/toolchains")) {
                if d != roots[0] {
                    roots.push(d);
                }
            }
        }
        roots
    }

    /// Discover installed & downloadable SDKs, LSPs, and DAPs on `target`.
    pub async fn list_toolchains_with_opts(
        &self,
        pool: Option<&DbPool>,
        targets: &TargetManager,
        target: &IdeTargetSpec,
        ssh: Option<&IdeSshSpec>,
        active_env: Option<&IdeProjectEnvironment>,
        include_catalog: bool,
    ) -> Result<IdeToolchainsResp> {
        target.validate()?;
        let custom_sdks = match pool {
            Some(db) => load_registered_local_sdks_by_host(db, &host_key_for_target(target)).await,
            None => HashMap::new(),
        };
        match target.kind {
            IdeTargetKind::Local => {
                let mut proj_roots = Vec::new();
                if !target.root.trim().is_empty() && target.root.trim() != "/" {
                    proj_roots.push(PathBuf::from(target.root.trim()));
                }
                for extra in target.merged_extra_roots() {
                    proj_roots.push(PathBuf::from(extra));
                }
                if let Some(ae) = active_env {
                    for ar in &ae.additional_roots {
                        let p = PathBuf::from(ar);
                        if !proj_roots.contains(&p) {
                            proj_roots.push(p);
                        }
                    }
                }
                self.list_local(active_env, custom_sdks, proj_roots, include_catalog)
                    .await
            }
            IdeTargetKind::Ssh => {
                let spec = ssh.ok_or_else(|| {
                    Error::Invalid("SSH connection spec required for remote target".into())
                })?;
                let resolved = targets.resolve_with_ssh(target, "ide-toolchains", spec.clone())?;
                self.list_ssh(targets, &resolved, active_env, custom_sdks, include_catalog)
                    .await
            }
        }
    }

    /// Register an existing SDK/toolchain directory or interpreter from disk
    /// (`POST /ide/toolchains/local`).
    pub async fn register_local_sdk(
        &self,
        pool: &DbPool,
        req: IdeRegisterLocalSdkReq,
    ) -> Result<IdeInstalledSdk> {
        req.target.validate()?;
        let eco = EcosystemKind::from(req.ecosystem);
        let (normalized_path, version) =
            normalize_and_validate_local_sdk(&req.target, eco, &req.path)?;
        let host_key = host_key_for_target(&req.target);
        let id = format!("{}-local-{}", eco.as_str(), new_id());
        let now = Utc::now().to_rfc3339();

        sqlx::query(
            r#"INSERT INTO ide_local_sdks (id, host_key, ecosystem, version, path, created_at)
               VALUES (?, ?, ?, ?, ?, ?)
               ON CONFLICT(host_key, ecosystem, path) DO UPDATE SET
                   version = excluded.version"#,
        )
        .bind(&id)
        .bind(&host_key)
        .bind(eco.as_str())
        .bind(&version)
        .bind(&normalized_path)
        .bind(&now)
        .execute(pool)
        .await
        .map_err(|e| Error::Internal(format!("persist ide_local_sdks: {e}")))?;

        let saved_id: String = sqlx::query(
            "SELECT id FROM ide_local_sdks WHERE host_key = ? AND ecosystem = ? AND path = ?",
        )
        .bind(&host_key)
        .bind(eco.as_str())
        .bind(&normalized_path)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .and_then(|r| r.try_get("id").ok())
        .unwrap_or(id);

        self.invalidate_local_sdks_cache().await;

        Ok(IdeInstalledSdk {
            id: saved_id,
            version,
            path: normalized_path,
            source: "local".into(),
            active: false,
        })
    }

    /// Remove a user-registered local SDK (`DELETE /ide/toolchains/local`).
    pub async fn remove_local_sdk(
        &self,
        pool: &DbPool,
        target: &IdeTargetSpec,
        id: Option<&str>,
        path: Option<&str>,
    ) -> Result<()> {
        let host_key = host_key_for_target(target);
        let id_clean = id.map(str::trim).filter(|s| !s.is_empty());
        let path_clean = path.map(str::trim).filter(|s| !s.is_empty());
        if id_clean.is_none() && path_clean.is_none() {
            return Err(Error::Invalid(
                "either 'id' or 'path' query parameter is required".into(),
            ));
        }

        if let Some(sdk_id) = id_clean {
            sqlx::query("DELETE FROM ide_local_sdks WHERE host_key = ? AND id = ?")
                .bind(&host_key)
                .bind(sdk_id)
                .execute(pool)
                .await
                .map_err(|e| Error::Internal(format!("delete ide_local_sdks by id: {e}")))?;
        }
        if let Some(raw_path) = path_clean {
            let trimmed = raw_path.trim_end_matches('/');
            let canon = std::fs::canonicalize(trimmed)
                .ok()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_else(|| trimmed.to_string());
            sqlx::query("DELETE FROM ide_local_sdks WHERE host_key = ? AND (path = ? OR path = ?)")
                .bind(&host_key)
                .bind(trimmed)
                .bind(&canon)
                .execute(pool)
                .await
                .map_err(|e| Error::Internal(format!("delete ide_local_sdks by path: {e}")))?;

            if target.kind == IdeTargetKind::Local {
                if let (Ok(tc_canon), Ok(target_canon)) = (
                    std::fs::canonicalize(self.toolchains_dir()),
                    std::fs::canonicalize(trimmed),
                ) {
                    if target_canon != tc_canon && target_canon.starts_with(&tc_canon) {
                        if target_canon.is_dir() {
                            let _ = tokio::fs::remove_dir_all(&target_canon).await;
                        } else {
                            let _ = tokio::fs::remove_file(&target_canon).await;
                        }
                        if let Some(parent) = target_canon.parent() {
                            if parent != tc_canon && parent.starts_with(&tc_canon) {
                                let _ = tokio::fs::remove_dir(parent).await;
                            }
                        }
                    }
                }
            }
        }
        self.invalidate_local_sdks_cache().await;
        Ok(())
    }

    fn build_local_cache_key(
        &self,
        active_env: Option<&IdeProjectEnvironment>,
        custom_sdks: &HashMap<EcosystemKind, Vec<IdeInstalledSdk>>,
        project_roots: &[PathBuf],
        include_catalog: bool,
        shell_path: Option<String>,
    ) -> LocalToolchainsCacheKey {
        let active_env_sig = active_env
            .map(|e| serde_json::to_string(e).unwrap_or_default())
            .unwrap_or_default();
        let mut custom_entries: Vec<String> = Vec::new();
        for (eco, list) in custom_sdks {
            for sdk in list {
                custom_entries.push(format!(
                    "{}:{}:{}:{}",
                    eco.as_str(),
                    sdk.id,
                    sdk.version,
                    sdk.path
                ));
            }
        }
        custom_entries.sort();
        let mut done_jobs: Vec<String> = self
            .jobs
            .iter()
            .filter(|e| e.value().status == IdeInstallJobStatus::Done)
            .map(|e| {
                format!(
                    "{}:{}",
                    e.value().id,
                    e.value().installed_path.as_deref().unwrap_or("")
                )
            })
            .collect();
        done_jobs.sort();
        LocalToolchainsCacheKey {
            project_roots: project_roots.to_vec(),
            active_env_sig,
            include_catalog,
            local_sdks_gen: self.local_sdks_gen.load(Ordering::Acquire),
            custom_sdks_sig: custom_entries.join("|"),
            shell_path,
            done_jobs_sig: done_jobs.join("|"),
        }
    }

    async fn list_local(
        &self,
        active_env: Option<&IdeProjectEnvironment>,
        mut custom_sdks: HashMap<EcosystemKind, Vec<IdeInstalledSdk>>,
        project_roots: Vec<PathBuf>,
        include_catalog: bool,
    ) -> Result<IdeToolchainsResp> {
        let shell_path = self.shell_path();
        let cache_key = self.build_local_cache_key(
            active_env,
            &custom_sdks,
            &project_roots,
            include_catalog,
            shell_path.clone(),
        );
        if let Some(mut cached) = {
            let guard = self.local_list_cache.read().await;
            guard
                .get(&cache_key)
                .filter(|(at, _)| at.elapsed() < LOCAL_TOOLCHAINS_CACHE_TTL)
                .map(|(_, resp)| resp.clone())
        } {
            cached.jobs = self.list_jobs();
            return Ok(cached);
        }

        let platform = TargetPlatform::host();
        let catalogs = if include_catalog {
            self.catalog.fetch_all(platform).await
        } else {
            self.catalog.cached_or_curated(platform)
        };
        let roots = self.local_toolchain_roots();
        let env_clone = active_env.cloned();

        let (ecosystems, detected) = tokio::task::spawn_blocking(move || {
            let search_dirs = system_search_dirs_with_shell(shell_path.as_deref());
            let detected = scan_detected_sdks_with_search(&roots, &project_roots, &search_dirs);
            let mut custom_by_eco: Vec<(EcosystemKind, Vec<IdeInstalledSdk>)> = EcosystemKind::ALL
                .into_iter()
                .map(|eco| (eco, custom_sdks.remove(&eco).unwrap_or_default()))
                .collect();

            let slots: Vec<Mutex<Option<IdeToolchainEcosystem>>> =
                (0..custom_by_eco.len()).map(|_| Mutex::new(None)).collect();
            let detected_ref = &detected;
            let roots_ref = &roots;
            let search_ref = &search_dirs;
            let env_ref = env_clone.as_ref();
            let catalogs_ref = &catalogs;
            let shell_path_ref = shell_path.as_deref();
            let slots_ref = &slots;

            std::thread::scope(|scope| {
                for (idx, (eco, custom_list)) in custom_by_eco.drain(..).enumerate() {
                    scope.spawn(move || {
                        let mut installed = custom_list;
                        let mut seen: BTreeSet<String> =
                            installed.iter().map(|s| canonical_key(&s.path)).collect();
                        if eco == EcosystemKind::Python {
                            for det in detected_ref {
                                if det.ecosystem == IdeEcosystemKind::Python
                                    && matches!(det.source.as_str(), "venv" | "poetry" | "conda")
                                    && seen.insert(canonical_key(&det.bin_path))
                                {
                                    installed.push(IdeInstalledSdk {
                                        id: format!(
                                            "python-{}-{}",
                                            det.source,
                                            installed.len() + 1
                                        ),
                                        version: det.version.clone(),
                                        path: det.bin_path.clone(),
                                        source: det.source.clone(),
                                        active: false,
                                    });
                                }
                            }
                        }
                        // `scan_detected_sdks_with_search` already performed the full zero-subprocess
                        // disk scan for all major ecosystems; only Shell and Json need
                        // `discover_local_sdks_with_shell`.
                        if matches!(eco, EcosystemKind::Shell | EcosystemKind::Json) {
                            for disc in
                                discover_local_sdks_with_shell(roots_ref, eco, shell_path_ref)
                            {
                                if seen.insert(canonical_key(&disc.path)) {
                                    installed.push(disc);
                                }
                            }
                        }
                        // Merge everything `scan_detected_sdks_with_search` found for this ecosystem.
                        let api_eco: IdeEcosystemKind = eco.into();
                        for det in detected_ref
                            .iter()
                            .filter(|d| d.ecosystem == api_eco && d.valid)
                        {
                            if seen.insert(canonical_key(&det.path)) {
                                installed.push(IdeInstalledSdk {
                                    id: format!(
                                        "{}-{}-{}",
                                        eco.as_str(),
                                        det.source,
                                        installed.len() + 1
                                    ),
                                    version: det.version.clone(),
                                    path: det.path.clone(),
                                    source: det.source.clone(),
                                    active: false,
                                });
                            }
                        }
                        mark_active_sdk(&mut installed, eco, env_ref);
                        let mut lsp_status =
                            discover_local_lsp_with_search(roots_ref, eco, search_ref);
                        let mut dap_status = label_builtin_dap(
                            eco,
                            discover_local_dap_with_search(roots_ref, eco, search_ref),
                        );
                        if eco == EcosystemKind::Go {
                            let goroot = installed
                                .iter()
                                .find(|s| s.active)
                                .map(|s| PathBuf::from(&s.path));
                            mark_go_tool_outdated(&mut lsp_status, goroot.as_deref());
                            mark_go_tool_outdated(&mut dap_status, goroot.as_deref());
                        } else if eco == EcosystemKind::Cpp {
                            if let Some(clangd) = env_ref
                                .and_then(|e| e.cpp_toolchain.as_deref())
                                .and_then(|tc| discovery::cpp_toolchain_clangd(tc, None))
                            {
                                lsp_status.available = true;
                                lsp_status.path = Some(clangd.to_string_lossy().into_owned());
                            }
                        } else if eco == EcosystemKind::Zig {
                            let active_zig = installed.iter().find(|s| s.active);
                            let active_path = active_zig.map(|s| PathBuf::from(&s.path));
                            let active_ver = active_zig
                                .map(|s| s.version.clone())
                                .filter(|v| discovery::zig_major_minor(v).is_some())
                                .or_else(|| {
                                    active_path
                                        .as_deref()
                                        .and_then(discovery::zig_bin_in_home)
                                        .and_then(|b| discovery::read_zig_bin_version(&b))
                                });
                            if let Some(versioned_zls) =
                                discovery::resolve_managed_zls_for_zig_version(
                                    roots_ref,
                                    active_ver.as_deref(),
                                )
                            {
                                lsp_status.available = true;
                                lsp_status.path =
                                    Some(versioned_zls.to_string_lossy().into_owned());
                                lsp_status.outdated = None;
                            } else if !lsp_status.available {
                                if let Some(zh) = active_path.as_deref() {
                                    for cand in [zh.join("zls"), zh.join("bin/zls")] {
                                        if is_executable_file(&cand) {
                                            lsp_status.available = true;
                                            lsp_status.path =
                                                Some(cand.to_string_lossy().into_owned());
                                            break;
                                        }
                                    }
                                }
                            }
                            mark_zig_tool_outdated(
                                &mut lsp_status,
                                active_path.as_deref(),
                                active_ver.as_deref(),
                            );
                        }
                        let downloadable = catalogs_ref
                            .get(&eco)
                            .cloned()
                            .unwrap_or_default()
                            .into_iter()
                            .map(Into::into)
                            .collect();
                        let item = IdeToolchainEcosystem {
                            ecosystem: eco.into(),
                            display_name: eco.display_name().to_string(),
                            installed,
                            lsp_status,
                            dap_status,
                            unity_dap_status: (eco == EcosystemKind::Dotnet)
                                .then(|| installer_unity::unity_dap_status(&roots_ref[0])),
                            downloadable,
                        };
                        *slots_ref[idx].lock().unwrap_or_else(|e| e.into_inner()) = Some(item);
                    });
                }
            });

            let ecosystems: Vec<IdeToolchainEcosystem> = slots
                .into_iter()
                .filter_map(|m| m.into_inner().unwrap_or_else(|e| e.into_inner()))
                .collect();
            (ecosystems, detected)
        })
        .await
        .map_err(|e| Error::Internal(format!("toolchain discovery task: {e}")))?;

        let resp = IdeToolchainsResp {
            target_os: platform.os.as_str().to_string(),
            target_arch: platform.arch.as_str().to_string(),
            ecosystems,
            detected,
            jobs: self.list_jobs(),
        };
        {
            let mut guard = self.local_list_cache.write().await;
            guard.retain(|_, (at, _)| at.elapsed() < LOCAL_TOOLCHAINS_CACHE_TTL);
            if !guard.contains_key(&cache_key) && guard.len() >= MAX_LOCAL_TOOLCHAINS_CACHE_ENTRIES
            {
                if let Some(oldest) = guard
                    .iter()
                    .min_by_key(|(_, (at, _))| *at)
                    .map(|(k, _)| k.clone())
                {
                    guard.remove(&oldest);
                }
            }
            guard.insert(cache_key, (Instant::now(), resp.clone()));
        }
        Ok(resp)
    }

    async fn list_ssh(
        &self,
        targets: &TargetManager,
        resolved: &ResolvedTarget,
        active_env: Option<&IdeProjectEnvironment>,
        mut custom_sdks: HashMap<EcosystemKind, Vec<IdeInstalledSdk>>,
        include_catalog: bool,
    ) -> Result<IdeToolchainsResp> {
        let out = targets
            .exec_shell(
                resolved,
                REMOTE_PROBE_SCRIPT,
                Some("/"),
                &BTreeMap::new(),
                Duration::from_secs(20),
            )
            .await?;
        let (platform, mut eco_map) = parse_ssh_probe_output(&out.stdout);
        let catalogs = if include_catalog {
            self.catalog.fetch_all(platform).await
        } else {
            self.catalog.cached_or_curated(platform)
        };

        let ecosystems = EcosystemKind::ALL
            .into_iter()
            .map(|eco| {
                let probed = eco_map.remove(&eco).unwrap_or_default();
                let mut installed = custom_sdks.remove(&eco).unwrap_or_default();
                let mut seen: BTreeSet<String> = installed.iter().map(|s| s.path.clone()).collect();
                for disc in &probed.installed {
                    if seen.insert(disc.path.clone()) {
                        installed.push(disc.clone());
                    }
                }
                mark_active_sdk(&mut installed, eco, active_env);
                let lsp_status = if eco == EcosystemKind::Zig {
                    remote_probe::resolve_remote_zig_lsp_status(&installed, &probed)
                } else {
                    probed.lsp.unwrap_or_else(|| empty_tool(eco.lsp_name()))
                };
                IdeToolchainEcosystem {
                    ecosystem: eco.into(),
                    display_name: eco.display_name().to_string(),
                    installed,
                    lsp_status,
                    dap_status: probed.dap.unwrap_or_else(|| empty_tool(eco.dap_name())),
                    unity_dap_status: None,
                    // Managed LLVM installs on this Mac only (no remote script yet).
                    downloadable: catalogs
                        .get(&eco)
                        .filter(|_| eco != EcosystemKind::Cpp)
                        .cloned()
                        .unwrap_or_default()
                        .into_iter()
                        .map(Into::into)
                        .collect(),
                }
            })
            .collect();

        Ok(IdeToolchainsResp {
            target_os: platform.os.as_str().to_string(),
            target_arch: platform.arch.as_str().to_string(),
            ecosystems,
            detected: Vec::new(),
            jobs: self.list_jobs(),
        })
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod list_local_cache_tests {
    use super::*;

    #[tokio::test]
    async fn list_local_caches_within_ttl_and_invalidates_on_sdk_change() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = ToolchainManager::new(tmp.path().to_path_buf());

        let first = mgr
            .list_local(None, HashMap::new(), vec![tmp.path().to_path_buf()], false)
            .await
            .unwrap();
        assert_eq!(mgr.local_list_cache.read().await.len(), 1);

        let t0 = Instant::now();
        let second = mgr
            .list_local(None, HashMap::new(), vec![tmp.path().to_path_buf()], false)
            .await
            .unwrap();
        let warm_ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(first.ecosystems.len(), second.ecosystems.len());
        assert_eq!(first.target_os, second.target_os);
        assert!(
            warm_ms < 50.0,
            "warm list_local should hit cache without spawning probes: {warm_ms:.2}ms"
        );

        mgr.invalidate_local_sdks_cache().await;
        assert!(
            mgr.local_list_cache.read().await.is_empty(),
            "invalidate_local_sdks_cache must clear local_list_cache"
        );
    }

    #[tokio::test]
    #[ignore = "empirical before/after benchmark for IA-5 toolchains"]
    async fn bench_ia5_toolchains_cold_vs_warm() {
        let tmp = tempfile::tempdir().unwrap();
        let mgr = ToolchainManager::new(tmp.path().to_path_buf());
        let roots = vec![tmp.path().to_path_buf()];

        let t0 = Instant::now();
        let cold = mgr
            .list_local(None, HashMap::new(), roots.clone(), false)
            .await
            .unwrap();
        let cold_ms = t0.elapsed().as_secs_f64() * 1000.0;

        let iters = 10;
        let mut warm_times = Vec::with_capacity(iters);
        for _ in 0..iters {
            let t = Instant::now();
            let warm = mgr
                .list_local(None, HashMap::new(), roots.clone(), false)
                .await
                .unwrap();
            warm_times.push(t.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(warm.ecosystems.len(), cold.ecosystems.len());
        }
        warm_times.sort_by(|a, b| a.total_cmp(b));
        let warm_med = warm_times[iters / 2];
        eprintln!(
            "IA-5 TOOLCHAINS BENCH (list_local, {} ecosystems):\n\
             BEFORE (cold uncached): {cold_ms:.2} ms\n\
             AFTER  (warm cached):   {warm_med:.4} ms ({:.1}x)",
            cold.ecosystems.len(),
            cold_ms / warm_med.max(0.0001)
        );
    }
}
