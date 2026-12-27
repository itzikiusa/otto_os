use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::hash::{Hash, Hasher};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use otto_core::cancel_signal::CancelSignal;
use otto_core::{Error, Result};
use otto_state::DbPool;
use tokio::sync::{Mutex, OnceCell, Semaphore};
use tokio_util::sync::CancellationToken;

use crate::engine::{Engine, EngineKind};
use crate::relevance::RuntimeHints;
use crate::routes_discovery::RouteDiscoveryReport;
pub use crate::store::JobOutput;
use crate::{
    governor::cancelled, store, EngineNote, EngineRun, Finding, ProjectScans, ScanDetail,
    ScanProgress, ScanSettings, ScanStage, ScanStatus, ScanSummary, SeverityCounts,
};

const ROUTES_CACHE_TTL: Duration = Duration::from_secs(120);
const ROUTES_CACHE_CAP: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct RoutesCacheKey {
    roots: Vec<PathBuf>,
    project_name: String,
    settings_fingerprint: u64,
}

/// Stops a route discovery nobody waits for any more.
struct StopOnDrop(CancelSignal);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.0.cancel();
    }
}

fn route_settings_fingerprint(settings: &ScanSettings) -> u64 {
    let mut h = DefaultHasher::new();
    settings.excludes.hash(&mut h);
    settings.include_tests.hash(&mut h);
    settings.excluded_roots.hash(&mut h);
    settings.root_excludes.hash(&mut h);
    h.finish()
}

type RoutesCacheEntry = (Instant, Arc<RouteDiscoveryReport>);

pub struct SecurityScans {
    engine: Engine,
    sast: Engine,
    pub(crate) dast: Engine,
    gosec: Engine,
    gitleaks: Engine,
    pub(crate) toolchains: PathBuf,
    extra_scanners_enabled: AtomicBool,
    queue: Semaphore,
    shutdown: CancellationToken,
    init: OnceCell<()>,
    jobs: Mutex<HashMap<String, Job>>,
    live: Arc<std::sync::Mutex<HashMap<String, LiveScanState>>>,
    routes_cache: std::sync::Mutex<HashMap<RoutesCacheKey, RoutesCacheEntry>>,
}

struct Job {
    project: String,
    cancel: CancellationToken,
}

pub(crate) struct LiveScanState {
    started_at: Instant,
    progress: ScanProgress,
    findings: Vec<Finding>,
    truncated: bool,
    engines_total: usize,
    root_engine_done: HashMap<String, usize>,
}

impl LiveScanState {
    fn new(roots_total: u32) -> Self {
        Self {
            started_at: Instant::now(),
            progress: ScanProgress {
                stage: ScanStage::Queued,
                message: "Queued for scan".into(),
                total_steps: 0,
                completed_steps: 0,
                current_engine: None,
                current_root: None,
                roots_total,
                roots_completed: 0,
                findings_so_far: 0,
                by_severity: SeverityCounts::default(),
                elapsed_ms: 0,
            },
            findings: Vec::new(),
            truncated: false,
            engines_total: 1,
            root_engine_done: HashMap::new(),
        }
    }

    fn snapshot_progress(&self) -> ScanProgress {
        let mut progress = self.progress.clone();
        progress.elapsed_ms = self.started_at.elapsed().as_millis() as u64;
        progress
    }
}

#[derive(Clone)]
pub(crate) struct ProgressTracker {
    scan_id: String,
    live: Arc<std::sync::Mutex<HashMap<String, LiveScanState>>>,
}

impl ProgressTracker {
    pub(crate) fn set_plan(&self, roots: &[PathBuf], engines_total: usize) {
        let mut guard = self.live.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(state) = guard.get_mut(&self.scan_id) {
            state.engines_total = engines_total.max(1);
            state.progress.roots_total = roots.len() as u32;
            state.progress.roots_completed = 0;
            state.progress.total_steps = (roots.len() * engines_total) as u32;
            state.progress.completed_steps = 0;
            state.root_engine_done.clear();
            state.progress.elapsed_ms = state.started_at.elapsed().as_millis() as u64;
        }
    }

    pub(crate) fn set_stage(
        &self,
        stage: ScanStage,
        message: impl Into<String>,
        engine: Option<&str>,
        root: Option<&str>,
    ) {
        let mut guard = self.live.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(state) = guard.get_mut(&self.scan_id) {
            state.progress.stage = stage;
            state.progress.message = message.into();
            state.progress.current_engine = engine.map(str::to_owned);
            state.progress.current_root = root.map(str::to_owned);
            state.progress.elapsed_ms = state.started_at.elapsed().as_millis() as u64;
        }
    }

    pub(crate) fn set_waiting_idle(&self) {
        let mut guard = self.live.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(state) = guard.get_mut(&self.scan_id) {
            state.progress.stage = ScanStage::WaitingIdle;
            state.progress.message =
                "Paused while machine is busy (will resume automatically)".into();
            state.progress.elapsed_ms = state.started_at.elapsed().as_millis() as u64;
        }
    }

    pub(crate) fn current_step_display(&self) -> (u32, u32) {
        let guard = self.live.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(state) = guard.get(&self.scan_id) {
            let total = state.progress.total_steps.max(1);
            let step = (state.progress.completed_steps + 1).min(total);
            (step, total)
        } else {
            (1, 1)
        }
    }

    pub(crate) fn record_step_complete(&self, root: &Path, batch: &[Finding]) {
        let mut guard = self.live.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(state) = guard.get_mut(&self.scan_id) {
            if !batch.is_empty() {
                state.findings.extend(batch.iter().cloned());
                state.truncated |= crate::report::sort_and_truncate_findings(
                    &mut state.findings,
                    crate::report::MAX_FINDINGS,
                );
            }
            state.progress.findings_so_far = state.findings.len() as u32;
            state.progress.by_severity = SeverityCounts::from_findings(&state.findings);
            state.progress.completed_steps = state.progress.completed_steps.saturating_add(1);
            let root_key = root.to_string_lossy().into_owned();
            *state.root_engine_done.entry(root_key).or_insert(0) += 1;
            let engines_needed = state.engines_total.max(1);
            state.progress.roots_completed = state
                .root_engine_done
                .values()
                .filter(|&&done| done >= engines_needed)
                .count() as u32;
            state.progress.elapsed_ms = state.started_at.elapsed().as_millis() as u64;
        }
    }

    pub(crate) fn add_extra_steps(&self, count: u32) {
        let mut guard = self.live.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(state) = guard.get_mut(&self.scan_id) {
            state.progress.total_steps = state.progress.total_steps.saturating_add(count);
            state.progress.elapsed_ms = state.started_at.elapsed().as_millis() as u64;
        }
    }

    pub(crate) fn record_extra_step_complete(&self, all_findings: &[Finding]) {
        let mut guard = self.live.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(state) = guard.get_mut(&self.scan_id) {
            state.findings = all_findings.to_vec();
            state.truncated |= crate::report::sort_and_truncate_findings(
                &mut state.findings,
                crate::report::MAX_FINDINGS,
            );
            state.progress.findings_so_far = state.findings.len() as u32;
            state.progress.by_severity = SeverityCounts::from_findings(&state.findings);
            state.progress.completed_steps = state.progress.completed_steps.saturating_add(1);
            state.progress.elapsed_ms = state.started_at.elapsed().as_millis() as u64;
        }
    }
}

impl SecurityScans {
    pub fn new(toolchains: &Path) -> Self {
        Self {
            engine: Engine::new(toolchains, EngineKind::Trivy),
            sast: Engine::new(toolchains, EngineKind::Opengrep),
            dast: Engine::new(toolchains, EngineKind::Nuclei),
            gosec: Engine::new(toolchains, EngineKind::Gosec),
            gitleaks: Engine::new(toolchains, EngineKind::Gitleaks),
            toolchains: toolchains.to_path_buf(),
            extra_scanners_enabled: AtomicBool::new(
                std::env::var_os("OTTO_SECURITY_DISABLE_EXTRA_SCANNERS").is_none(),
            ),
            queue: Semaphore::new(1),
            shutdown: CancellationToken::new(),
            init: OnceCell::new(),
            jobs: Mutex::new(HashMap::new()),
            live: Arc::new(std::sync::Mutex::new(HashMap::new())),
            routes_cache: std::sync::Mutex::new(HashMap::new()),
        }
    }

    /// True when `id` is currently tracked in the in-memory live scan map (queued or running).
    pub fn is_scan_live(&self, id: &str) -> bool {
        self.live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(id)
    }

    /// Discover HTTP routes across `roots` with a 120s in-memory cache keyed by
    /// `(canonical_roots, project_name, settings_fingerprint)`. Pass `force_refresh = true`
    /// to bypass the cache and repopulate it.
    pub async fn discover_routes_cached(
        &self,
        roots: Vec<PathBuf>,
        project_name: String,
        settings: ScanSettings,
        force_refresh: bool,
    ) -> Result<Arc<RouteDiscoveryReport>> {
        let key = RoutesCacheKey {
            roots: roots.clone(),
            project_name: project_name.clone(),
            settings_fingerprint: route_settings_fingerprint(&settings),
        };
        if !force_refresh {
            let guard = self.routes_cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((at, report)) = guard.get(&key) {
                if at.elapsed() < ROUTES_CACHE_TTL {
                    return Ok(Arc::clone(report));
                }
            }
        }

        let stop = CancelSignal::new();
        let _stop = StopOnDrop(stop.clone());
        let report = tokio::task::spawn_blocking(move || {
            let find_go = crate::routes_discovery::go_finder();
            crate::routes_discovery::discover_routes_with(
                &roots,
                &project_name,
                &settings,
                &|root, files| find_go(root, files, &stop),
            )
        })
        .await
        .map_err(|_| Error::Internal("route discovery worker stopped".into()))?;
        let arc = Arc::new(report);

        let mut guard = self.routes_cache.lock().unwrap_or_else(|e| e.into_inner());
        if guard.len() >= ROUTES_CACHE_CAP {
            guard.retain(|_, (at, _)| at.elapsed() < ROUTES_CACHE_TTL);
            if guard.len() >= ROUTES_CACHE_CAP {
                guard.clear();
            }
        }
        guard.insert(key, (Instant::now(), Arc::clone(&arc)));
        Ok(arc)
    }

    /// Enable or disable optional extra scanners (`gosec`, `gitleaks`,
    /// `govulncheck`) — used by hermetic downstream test suites with stubbed
    /// Trivy/Nuclei toolchains so tests never download external binaries.
    pub fn set_extra_scanners_enabled(&self, enabled: bool) {
        self.extra_scanners_enabled
            .store(enabled, Ordering::Relaxed);
    }

    async fn recover(&self, pool: &DbPool) -> Result<()> {
        self.init.get_or_try_init(|| store::recover(pool)).await?;
        Ok(())
    }

    pub async fn settings(&self, pool: &DbPool, project: &str) -> Result<ScanSettings> {
        self.recover(pool).await?;
        store::settings(pool, project).await
    }

    pub async fn project(&self, pool: &DbPool, project: &str) -> Result<ProjectScans> {
        self.project_with_options(pool, project, true, true).await
    }

    pub async fn project_with_options(
        &self,
        pool: &DbPool,
        project: &str,
        include_engines: bool,
        include_dast: bool,
    ) -> Result<ProjectScans> {
        self.recover(pool).await?;
        let mut status = if include_engines {
            let check_zap = include_dast && self.extra_scanners_enabled.load(Ordering::Relaxed);
            let (list_res, engine, opengrep, nuclei, gosec, gitleaks, govulncheck, zap) = tokio::join!(
                store::list(pool, project),
                self.engine.status(),
                self.sast.status(),
                self.dast.status(),
                self.gosec.status(),
                self.gitleaks.status(),
                crate::extra_scanners::govulncheck_status(&self.toolchains),
                async {
                    if check_zap {
                        crate::zap::status().await
                    } else {
                        None
                    }
                },
            );
            let mut status = list_res?;
            status.engine = engine;
            status.opengrep = opengrep;
            status.nuclei = nuclei;
            status.gosec = gosec;
            status.gitleaks = gitleaks;
            status.govulncheck = govulncheck;
            status.zap = zap;
            status
        } else {
            store::list(pool, project).await?
        };
        let live_guard = self.live.lock().unwrap_or_else(|e| e.into_inner());
        for scan in &mut status.scans {
            if matches!(scan.status, ScanStatus::Queued | ScanStatus::Running) {
                if let Some(state) = live_guard.get(&scan.id) {
                    scan.progress = Some(state.snapshot_progress());
                    scan.count = state.findings.len() as u32;
                    scan.truncated = state.truncated;
                }
            }
        }
        Ok(status)
    }

    /// Runs the confirmed DAST check. Passive HTTP header audit is the default
    /// (`active == false`), and Nuclei is only invoked when `active == true`.
    /// For active runs, `verify_before_spawn` is re-invoked after binary and
    /// template preparation, immediately before starting the proxy and spawning
    /// Nuclei, with the exact resolved addresses the proxy will dial.
    pub async fn run_dast<V, Fut>(
        &self,
        target: &crate::passive::Target,
        root: &Path,
        settings: &ScanSettings,
        active: bool,
        cancel: &CancellationToken,
        verify_before_spawn: V,
    ) -> Result<(EngineRun, Vec<Finding>)>
    where
        V: Fn(Vec<std::net::SocketAddr>) -> Fut,
        Fut: Future<Output = Result<()>>,
    {
        if active {
            crate::dast::run(
                &self.dast,
                target,
                root,
                settings,
                cancel,
                verify_before_spawn,
            )
            .await
        } else {
            crate::passive::run(target, root, cancel).await
        }
    }

    /// Runs the confirmed route-aware DAST suite:
    /// - Passive OWASP HTTP & API audit (default when `!active && !owasp_zap`),
    /// - Nuclei safe exposures/misconfigurations (`active == true`),
    /// - OWASP ZAP Baseline / Safe OpenAPI passive scan (`owasp_zap == true`).
    ///
    /// Discovers static routes across `project_roots` to feed concrete paths /
    /// synthesized OpenAPI 3.0.3 specs into the selected DAST engine(s). Routes
    /// that could not be read are missing there; the output says so.
    #[allow(clippy::too_many_arguments)]
    pub async fn run_dast_suite<V, Fut>(
        &self,
        target: &crate::passive::Target,
        root: &Path,
        project_roots: &[PathBuf],
        project_name: &str,
        settings: &ScanSettings,
        active: bool,
        owasp_zap: bool,
        cancel: &CancellationToken,
        verify_before_spawn: V,
    ) -> Result<JobOutput>
    where
        V: Fn(Vec<std::net::SocketAddr>) -> Fut + Clone,
        Fut: Future<Output = Result<()>>,
    {
        let roots_owned: Vec<PathBuf> = if project_roots.is_empty() {
            vec![root.to_path_buf()]
        } else {
            project_roots.to_vec()
        };
        let settings_owned = settings.clone();
        let name_owned = project_name.to_owned();
        let routes_report = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(cancelled()),
            report = self.discover_routes_cached(roots_owned, name_owned, settings_owned, false) => {
                report.ok()
            }
        };
        let skipped = routes_report
            .iter()
            .flat_map(|report| &report.notes)
            .map(|note| EngineNote {
                engine: "route-discovery".into(),
                reason: note.clone(),
                failed: true,
            })
            .collect();

        if !active && !owasp_zap {
            let safe_routes = routes_report
                .as_ref()
                .map(|r| crate::routes_discovery::safe_audit_paths(r, 15))
                .unwrap_or_default();
            let (run, findings) =
                crate::passive::run_with_routes(target, root, &safe_routes, cancel).await?;
            return Ok(JobOutput {
                runs: vec![run],
                findings,
                skipped,
                truncated: false,
            });
        }

        let mut runs = Vec::new();
        let mut findings = Vec::new();

        if active {
            let extra_paths: Vec<String> = routes_report
                .as_ref()
                .map(|r| {
                    crate::routes_discovery::safe_audit_paths(r, 20)
                        .into_iter()
                        .map(|ep| ep.path.clone())
                        .collect()
                })
                .unwrap_or_default();
            let (run, mut extra) = crate::dast::run_with_routes(
                &self.dast,
                target,
                root,
                &extra_paths,
                settings,
                cancel,
                verify_before_spawn.clone(),
            )
            .await?;
            runs.push(run);
            findings.append(&mut extra);
        }

        if owasp_zap {
            let spec = routes_report.as_ref().map(|r| &r.openapi_spec);
            let (run, mut extra) = crate::zap::run(
                &self.toolchains,
                target,
                root,
                spec,
                settings,
                cancel,
                verify_before_spawn,
            )
            .await?;
            runs.push(run);
            findings.append(&mut extra);
        }

        let stats = crate::consensus::cluster_and_deduplicate(&mut findings);
        tracing::debug!(
            input = stats.input_findings,
            output = stats.output_findings,
            corroborated = stats.corroborated_findings,
            elapsed_us = stats.elapsed_us,
            "DAST cross-scanner consensus complete"
        );
        Ok(JobOutput {
            runs,
            findings,
            skipped,
            truncated: false,
        })
    }

    pub async fn configure(
        &self,
        pool: &DbPool,
        project: &str,
        mut settings: ScanSettings,
    ) -> Result<ScanSettings> {
        self.recover(pool).await?;
        validate(&mut settings)?;
        store::save_settings(pool, project, &settings).await?;
        Ok(settings)
    }

    pub async fn detail(&self, pool: &DbPool, project: &str, id: &str) -> Result<ScanDetail> {
        self.detail_with_hints(pool, project, id, &RuntimeHints::default())
            .await
    }

    pub async fn detail_with_hints(
        &self,
        pool: &DbPool,
        project: &str,
        id: &str,
        hints: &RuntimeHints,
    ) -> Result<ScanDetail> {
        self.recover(pool).await?;
        let raw = store::detail_raw(pool, project, id).await?;
        if matches!(raw.scan.status, ScanStatus::Queued | ScanStatus::Running) {
            let live_guard = self.live.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(state) = live_guard.get(id) {
                let progress = state.snapshot_progress();
                let findings = state.findings.clone();
                let by_severity = SeverityCounts::from_findings(&findings);
                let count = findings.len() as u32;
                let mut scan = raw.scan;
                scan.progress = Some(progress.clone());
                scan.count = count;
                scan.truncated = state.truncated;
                return Ok(ScanDetail {
                    scan,
                    findings,
                    annotations: raw.annotations,
                    progress: Some(progress),
                    truncated: state.truncated,
                    by_severity: Some(by_severity),
                    finding_count: Some(count),
                });
            }
        }
        // Historical / completed scan: offload findings JSON decode, legacy metadata
        // backfill, and filesystem manifest relevance evaluation off the async worker.
        let hints_owned = hints.clone();
        tokio::task::spawn_blocking(move || -> Result<ScanDetail> {
            let mut findings: Vec<Finding> = store::decode(&raw.findings_json)?;
            for finding in &mut findings {
                crate::relevance::backfill_legacy_metadata(finding);
            }
            if findings.iter().any(|f| f.relevance.is_none()) {
                crate::relevance::evaluate_relevance(&mut findings, &hints_owned);
                crate::report::sort_findings(&mut findings);
            }
            let by_severity = SeverityCounts::from_findings(&findings);
            let finding_count = findings.len() as u32;
            let truncated = raw.scan.truncated;
            Ok(ScanDetail {
                scan: raw.scan,
                findings,
                annotations: raw.annotations,
                progress: None,
                truncated,
                by_severity: Some(by_severity),
                finding_count: Some(finding_count),
            })
        })
        .await
        .map_err(|_| Error::Internal("security scan detail worker stopped".into()))?
    }

    pub async fn enqueue<F, Fut, R, Roots>(
        self: &Arc<Self>,
        pool: DbPool,
        project: String,
        resolve_roots: R,
        busy: F,
    ) -> Result<ScanSummary>
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = bool> + Send,
        R: FnOnce() -> Roots + Send + 'static,
        Roots: Future<Output = Result<Vec<PathBuf>>> + Send,
    {
        self.enqueue_with_options(
            pool,
            project,
            Vec::new(),
            RuntimeHints::default(),
            resolve_roots,
            busy,
        )
        .await
    }

    pub async fn enqueue_with_options<F, Fut, R, Roots>(
        self: &Arc<Self>,
        pool: DbPool,
        project: String,
        initial_roots: Vec<String>,
        hints: RuntimeHints,
        resolve_roots: R,
        busy: F,
    ) -> Result<ScanSummary>
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = bool> + Send,
        R: FnOnce() -> Roots + Send + 'static,
        Roots: Future<Output = Result<Vec<PathBuf>>> + Send,
    {
        let service = self.clone();
        let update_pool = pool.clone();
        self.enqueue_job_internal(
            pool,
            project,
            crate::ScanTrigger::Manual,
            initial_roots,
            busy,
            move |scan_id, settings, cancel, busy, tracker| async move {
                let roots = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(cancelled()),
                    result = resolve_roots() => result?,
                };
                let root_strings: Vec<String> = roots
                    .iter()
                    .map(|p| p.to_string_lossy().into_owned())
                    .collect();
                let _ = store::set_scanned_roots(&update_pool, &scan_id, &root_strings).await;
                let (runs, mut findings, skipped, mut truncated) = service
                    .scan_sources_internal(
                        &roots,
                        &settings,
                        &hints,
                        Some(&tracker),
                        &cancel,
                        &busy,
                    )
                    .await?;
                if findings.len() > crate::report::MAX_FINDINGS {
                    truncated |= crate::report::sort_and_truncate_findings(
                        &mut findings,
                        crate::report::MAX_FINDINGS,
                    );
                }
                // Bind later review decisions to this report, never to whatever
                // happens to be in the working tree when someone opens it.
                let findings =
                    crate::triage::remember(&update_pool, &scan_id, roots, findings).await?;
                Ok(JobOutput {
                    runs,
                    findings,
                    skipped,
                    truncated,
                })
            },
        )
        .await
    }

    pub async fn scan_sources<Fut>(
        &self,
        roots: &[PathBuf],
        settings: &ScanSettings,
        cancel: &CancellationToken,
        busy: &(impl Fn() -> Fut + Sync),
    ) -> Result<(Vec<EngineRun>, Vec<Finding>)>
    where
        Fut: Future<Output = bool> + Send,
    {
        let (runs, findings, _, _) = self
            .scan_sources_internal(
                roots,
                settings,
                &RuntimeHints::default(),
                None,
                cancel,
                busy,
            )
            .await?;
        Ok((runs, findings))
    }

    pub async fn scan_sources_with_hints<Fut>(
        &self,
        roots: &[PathBuf],
        settings: &ScanSettings,
        hints: &RuntimeHints,
        cancel: &CancellationToken,
        busy: &(impl Fn() -> Fut + Sync),
    ) -> Result<(Vec<EngineRun>, Vec<Finding>, bool)>
    where
        Fut: Future<Output = bool> + Send,
    {
        let (runs, findings, _, truncated) = self
            .scan_sources_internal(roots, settings, hints, None, cancel, busy)
            .await?;
        Ok((runs, findings, truncated))
    }

    async fn scan_sources_internal<Fut>(
        &self,
        roots: &[PathBuf],
        settings: &ScanSettings,
        hints: &RuntimeHints,
        progress: Option<&ProgressTracker>,
        cancel: &CancellationToken,
        busy: &(impl Fn() -> Fut + Sync),
    ) -> Result<(Vec<EngineRun>, Vec<Finding>, Vec<EngineNote>, bool)>
    where
        Fut: Future<Output = bool> + Send,
    {
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        // Build a single shared file inventory across all roots once so every scanner
        // (incremental cache, Opengrep, Verifier, secrets, GHA, IaC, cve_packages,
        // staged manifests, Go modules) avoids redundant filesystem walks.
        let index: Option<Arc<crate::incremental::WorkspaceFileIndex>> = if !roots.is_empty() {
            let roots_owned = roots.to_vec();
            let settings_owned = settings.clone();
            let cancel_owned = cancel.clone();
            let built = tokio::task::spawn_blocking(move || {
                crate::incremental::WorkspaceFileIndex::build(
                    &roots_owned,
                    &settings_owned,
                    &cancel_owned,
                )
            })
            .await
            .map_err(|_| Error::Internal("workspace file index worker stopped".into()))??;
            Some(Arc::new(built))
        } else {
            None
        };

        let trivy_config = {
            let mut config = settings.clone();
            config.checks.retain(|check| *check != crate::Check::Sast);
            (!config.checks.is_empty()).then_some(config)
        };
        let sast_config = {
            let mut config = settings.clone();
            config.checks.retain(|check| *check == crate::Check::Sast);
            (!config.checks.is_empty()).then_some(config)
        };
        let planned_count =
            usize::from(trivy_config.is_some()) + usize::from(sast_config.is_some());
        if let Some(tracker) = progress {
            tracker.set_plan(roots, planned_count);
        }

        let scan_cancel = cancel.child_token();
        let want_secrets = settings.checks.contains(&crate::Check::Secret) && !roots.is_empty();
        let want_gha = (settings.checks.contains(&crate::Check::Misconfiguration)
            || settings.checks.contains(&crate::Check::Sast))
            && !roots.is_empty();
        let want_iac =
            settings.checks.contains(&crate::Check::Misconfiguration) && !roots.is_empty();
        let want_extra = self.extra_scanners_enabled.load(Ordering::Relaxed) && !roots.is_empty();

        // Execute primary engines (Trivy || Opengrep+Verifier), fast native scanners
        // (otto-secrets || otto-gha || otto-iac), and optional extra scanners
        // (gosec || gitleaks || osv-scanner || cargo-audit || grype || govulncheck)
        // CONCURRENTLY to minimize end-to-end wall-clock latency.
        let trivy_fut = async {
            if let Some(ref cfg) = trivy_config {
                let res = self
                    .engine
                    .execute_with_index(
                        roots,
                        cfg,
                        hints,
                        index.as_deref(),
                        progress,
                        &scan_cancel,
                        busy,
                    )
                    .await;
                if res.is_err() {
                    scan_cancel.cancel();
                }
                res.map(Some)
            } else {
                Ok(None)
            }
        };

        let sast_fut = async {
            if let Some(ref cfg) = sast_config {
                let res = self
                    .sast
                    .execute_with_index(
                        roots,
                        cfg,
                        hints,
                        index.as_deref(),
                        progress,
                        &scan_cancel,
                        busy,
                    )
                    .await;
                if res.is_err() {
                    scan_cancel.cancel();
                }
                res.map(Some)
            } else {
                Ok(None)
            }
        };

        let native_fut = async {
            let secrets_task = async {
                if !want_secrets {
                    return Ok(None);
                }
                crate::secrets_scanner::scan_roots_cached(
                    &self.toolchains,
                    roots,
                    settings,
                    index.as_deref(),
                    &scan_cancel,
                )
                .await
                .map(Some)
            };
            let gha_task = async {
                if !want_gha {
                    return Ok(None);
                }
                let roots_owned = roots.to_vec();
                let settings_owned = settings.clone();
                let index_owned = index.clone();
                let cancel_owned = scan_cancel.clone();
                tokio::task::spawn_blocking(move || {
                    crate::gha_scanner::scan_roots_with_index_blocking(
                        &roots_owned,
                        &settings_owned,
                        index_owned.as_deref(),
                        &cancel_owned,
                    )
                })
                .await
                .map_err(|_| Error::Internal("native GHA scanner worker stopped".into()))?
            };
            let iac_task = async {
                if !want_iac {
                    return Ok(None);
                }
                let roots_owned = roots.to_vec();
                let settings_owned = settings.clone();
                let index_owned = index.clone();
                let cancel_owned = scan_cancel.clone();
                tokio::task::spawn_blocking(move || {
                    crate::iac_scanner::scan_roots_with_index_blocking(
                        &roots_owned,
                        &settings_owned,
                        index_owned.as_deref(),
                        &cancel_owned,
                    )
                })
                .await
                .map_err(|_| Error::Internal("native IaC scanner worker stopped".into()))?
            };
            tokio::join!(secrets_task, gha_task, iac_task)
        };

        let extra_fut = async {
            if !want_extra {
                return Ok(crate::extra_scanners::ExtraScannersOutcome::default());
            }
            let extra_engines = crate::extra_scanners::ExtraScannerEngines {
                gosec: &self.gosec,
                gitleaks: &self.gitleaks,
                toolchains: &self.toolchains,
            };
            crate::extra_scanners::run_extra_scanners_concurrent(
                &extra_engines,
                roots,
                settings,
                hints,
                index.as_deref(),
                &scan_cancel,
            )
            .await
        };

        let (trivy_res, sast_res, (secret_res, gha_res, iac_res), extra_res) =
            tokio::join!(trivy_fut, sast_fut, native_fut, extra_fut);

        if cancel.is_cancelled() {
            return Err(cancelled());
        }

        let mut runs = Vec::new();
        let mut findings = Vec::new();
        let mut skipped = Vec::new();
        let mut truncated = false;

        if let Some((run, mut result, engine_truncated)) = trivy_res? {
            if result.iter().any(|f| f.check == crate::Check::Secret) {
                let mut marked = std::mem::take(&mut result);
                result = tokio::task::spawn_blocking(move || {
                    demote_synthetic_trivy_test_secrets(&mut marked);
                    marked
                })
                .await
                .unwrap_or_default();
            }
            runs.push(run);
            findings.append(&mut result);
            truncated |= engine_truncated;
        }
        if let Some((run, mut result, engine_truncated)) = sast_res? {
            runs.push(run);
            findings.append(&mut result);
            truncated |= engine_truncated;
        }

        if let Some((secret_run, mut secret_findings)) = secret_res? {
            crate::relevance::evaluate_relevance(&mut secret_findings, hints);
            runs.push(secret_run);
            findings.append(&mut secret_findings);
            if findings.len() > crate::report::MAX_FINDINGS * 2 {
                truncated |= crate::report::sort_and_truncate_findings(
                    &mut findings,
                    crate::report::MAX_FINDINGS,
                );
            }
            if let Some(tracker) = progress {
                tracker.add_extra_steps(1);
                tracker.record_extra_step_complete(&findings);
            }
        }
        if let Some((gha_run, mut gha_findings)) = gha_res? {
            crate::relevance::evaluate_relevance(&mut gha_findings, hints);
            runs.push(gha_run);
            findings.append(&mut gha_findings);
            if findings.len() > crate::report::MAX_FINDINGS * 2 {
                truncated |= crate::report::sort_and_truncate_findings(
                    &mut findings,
                    crate::report::MAX_FINDINGS,
                );
            }
            if let Some(tracker) = progress {
                tracker.add_extra_steps(1);
                tracker.record_extra_step_complete(&findings);
            }
        }
        if let Some((iac_run, mut iac_findings)) = iac_res? {
            crate::relevance::evaluate_relevance(&mut iac_findings, hints);
            runs.push(iac_run);
            findings.append(&mut iac_findings);
            if findings.len() > crate::report::MAX_FINDINGS * 2 {
                truncated |= crate::report::sort_and_truncate_findings(
                    &mut findings,
                    crate::report::MAX_FINDINGS,
                );
            }
            if let Some(tracker) = progress {
                tracker.add_extra_steps(1);
                tracker.record_extra_step_complete(&findings);
            }
        }

        let mut extra_outcome = extra_res?;
        let extra_run_count = extra_outcome.runs.len() as u32;
        runs.append(&mut extra_outcome.runs);
        findings.append(&mut extra_outcome.findings);
        skipped.append(&mut extra_outcome.skipped);
        truncated |= extra_outcome.truncated;

        // Before govulncheck enrichment, so govulncheck judges bundled CVE findings too.
        let mut parsed_lockfile_cache: HashMap<
            (String, String),
            Option<crate::sca_graph::LockfileGraph>,
        > = HashMap::new();
        if settings.checks.contains(&crate::Check::Vulnerability) && !roots.is_empty() {
            let roots_owned = roots.to_vec();
            let settings_owned = settings.clone();
            let precollected_locks = index.as_ref().map(|idx| idx.lockfiles_map());
            let mut moved_findings = std::mem::take(&mut findings);
            let (supplemented, cache_out, added) = tokio::task::spawn_blocking(move || {
                let mut cache = HashMap::new();
                let added = match precollected_locks.as_ref() {
                    Some(map) => crate::cve_packages::supplement_with_lockfiles(
                        &roots_owned,
                        &settings_owned,
                        map,
                        &mut cache,
                        &mut moved_findings,
                    ),
                    None => crate::cve_packages::supplement(
                        &roots_owned,
                        &settings_owned,
                        &mut moved_findings,
                    ),
                };
                (moved_findings, cache, added)
            })
            .await
            .map_err(|_| Error::Internal("CVE package matching worker stopped".into()))?;
            findings = supplemented;
            parsed_lockfile_cache = cache_out;
            crate::relevance::evaluate_relevance(&mut findings, hints);
            tracing::debug!(added, "CVE package matching complete");
        }

        // Apply pre-collected govulncheck reports onto merged SCA findings.
        extra_outcome.apply_govulncheck_reports(&mut findings);
        if extra_run_count > 0 {
            if let Some(tracker) = progress {
                tracker.add_extra_steps(extra_run_count);
                tracker.record_extra_step_complete(&findings);
            }
        }
        if findings
            .iter()
            .any(|f| f.check == crate::Check::Vulnerability)
            && !roots.is_empty()
        {
            let roots_owned = roots.to_vec();
            let index_owned = index.clone();
            let mut moved_findings = std::mem::take(&mut findings);
            let mut cache_moved = std::mem::take(&mut parsed_lockfile_cache);
            let (enriched_findings, sca_stats, reach_stats) =
                tokio::task::spawn_blocking(move || {
                    let sca_stats = crate::sca_graph::enrich_sca_findings_with_cache(
                        &roots_owned,
                        &mut moved_findings,
                        &mut cache_moved,
                    );
                    let reach_stats =
                        crate::reachability::polyglot::enrich_polyglot_reachability_with_index(
                            &roots_owned,
                            index_owned.as_deref(),
                            &mut moved_findings,
                        );
                    (moved_findings, sca_stats, reach_stats)
                })
                .await
                .map_err(|_| Error::Internal("SCA dependency-graph worker stopped".into()))?;
            findings = enriched_findings;
            tracing::debug!(
                lockfiles_parsed = sca_stats.lockfiles_parsed,
                findings_enriched = sca_stats.findings_enriched,
                lines_backfilled = sca_stats.lines_backfilled,
                elapsed_us = sca_stats.elapsed_us,
                "SCA lockfile dependency-path enrichment complete"
            );
            tracing::debug!(
                scopes_indexed = reach_stats.scopes_indexed,
                source_files_scanned = reach_stats.source_files_scanned,
                findings_called = reach_stats.findings_called,
                findings_no_call = reach_stats.findings_no_call,
                elapsed_us = reach_stats.elapsed_us,
                "polyglot import & symbol call-graph reachability complete"
            );
        }
        let consensus_stats = crate::consensus::cluster_and_deduplicate(&mut findings);
        tracing::debug!(
            input = consensus_stats.input_findings,
            output = consensus_stats.output_findings,
            clusters_merged = consensus_stats.clusters_merged,
            corroborated = consensus_stats.corroborated_findings,
            relevance_upgraded = consensus_stats.relevance_upgraded,
            elapsed_us = consensus_stats.elapsed_us,
            "cross-scanner consensus clustering complete"
        );
        if !findings.is_empty() && !roots.is_empty() {
            let roots_owned = roots.to_vec();
            let mut moved_findings = std::mem::take(&mut findings);
            let (evaluated_findings, policy_stats) = tokio::task::spawn_blocking(move || {
                let stats =
                    crate::policy_ignore::apply_policy_ignores(&roots_owned, &mut moved_findings);
                (moved_findings, stats)
            })
            .await
            .map_err(|_| Error::Internal("policy ignore worker stopped".into()))?;
            findings = evaluated_findings;
            tracing::debug!(
                policy_files_loaded = policy_stats.policy_files_loaded,
                rules_loaded = policy_stats.rules_loaded,
                findings_suppressed = policy_stats.findings_suppressed,
                findings_expired_reactivated = policy_stats.findings_expired_reactivated,
                elapsed_us = policy_stats.elapsed_us,
                "workspace policy-as-code ignore evaluation complete"
            );
        }
        Ok((runs, findings, skipped, truncated))
    }

    pub async fn enqueue_job<F, Fut, J, JobFuture, Out>(
        self: &Arc<Self>,
        pool: DbPool,
        project: String,
        trigger: crate::ScanTrigger,
        busy: F,
        job: J,
    ) -> Result<ScanSummary>
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = bool> + Send,
        J: FnOnce(ScanSettings, CancellationToken, F) -> JobFuture + Send + 'static,
        JobFuture: Future<Output = Result<Out>> + Send,
        Out: Into<JobOutput>,
    {
        self.enqueue_job_with_roots(pool, project, trigger, Vec::new(), busy, job)
            .await
    }

    pub async fn enqueue_job_with_roots<F, Fut, J, JobFuture, Out>(
        self: &Arc<Self>,
        pool: DbPool,
        project: String,
        trigger: crate::ScanTrigger,
        initial_roots: Vec<String>,
        busy: F,
        job: J,
    ) -> Result<ScanSummary>
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = bool> + Send,
        J: FnOnce(ScanSettings, CancellationToken, F) -> JobFuture + Send + 'static,
        JobFuture: Future<Output = Result<Out>> + Send,
        Out: Into<JobOutput>,
    {
        self.enqueue_job_internal(
            pool,
            project,
            trigger,
            initial_roots,
            busy,
            move |_scan_id, settings, cancel, busy, _tracker| async move {
                Ok(job(settings, cancel, busy).await?.into())
            },
        )
        .await
    }

    async fn enqueue_job_internal<F, Fut, J, JobFuture>(
        self: &Arc<Self>,
        pool: DbPool,
        project: String,
        trigger: crate::ScanTrigger,
        initial_roots: Vec<String>,
        busy: F,
        job: J,
    ) -> Result<ScanSummary>
    where
        F: Fn() -> Fut + Send + Sync + 'static,
        Fut: Future<Output = bool> + Send,
        J: FnOnce(String, ScanSettings, CancellationToken, F, ProgressTracker) -> JobFuture
            + Send
            + 'static,
        JobFuture: Future<Output = Result<JobOutput>> + Send,
    {
        self.recover(&pool).await?;
        let settings = store::settings(&pool, &project).await?;
        let mut jobs = self.jobs.lock().await;
        if self.shutdown.is_cancelled() {
            return Err(Error::Conflict("Otto is shutting down.".into()));
        }
        let mut scan = store::insert(&pool, &project, trigger, &initial_roots).await?;
        let cancel = self.shutdown.child_token();
        jobs.insert(
            scan.id.clone(),
            Job {
                project: project.clone(),
                cancel: cancel.clone(),
            },
        );
        {
            let mut live = self.live.lock().unwrap_or_else(|e| e.into_inner());
            let state = LiveScanState::new(initial_roots.len() as u32);
            scan.progress = Some(state.snapshot_progress());
            live.insert(scan.id.clone(), state);
        }
        drop(jobs);

        let id = scan.id.clone();
        let service = self.clone();
        let tracker = ProgressTracker {
            scan_id: id.clone(),
            live: self.live.clone(),
        };
        tokio::spawn(async move {
            let run = async {
                let _turn = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(cancelled()),
                    permit = service.queue.acquire() => permit.expect("scan queue never closes"),
                };
                wait_for_idle_with_progress(&busy, &cancel, Some(&tracker)).await?;
                if cancel.is_cancelled() || !store::start(&pool, &id).await? {
                    return Err(cancelled());
                }
                let mut output =
                    job(id.clone(), settings, cancel.clone(), busy, tracker.clone()).await?;
                tracker.set_stage(ScanStage::Saving, "Saving scan results", None, None);
                output.truncated |= crate::report::sort_and_truncate_findings(
                    &mut output.findings,
                    crate::report::MAX_FINDINGS,
                );
                Ok(output)
            };
            // Cancel queued scans without waiting for the active scan. Once the
            // engine starts, let its deadline/kill-and-reap path finish under the permit.
            let output = run.await;
            let mut jobs = service.jobs.lock().await;
            let stored = if cancel.is_cancelled() {
                store::cancel(&pool, &project, &id).await.map(|_| ())
            } else {
                store::finish(&pool, &id, output).await
            };
            if let Err(error) = stored {
                tracing::error!(scan_id = %id, %error, "could not record security scan result");
            }
            jobs.remove(&id);
            service
                .live
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&id);
        });
        Ok(scan)
    }

    pub async fn cancel(&self, pool: &DbPool, project: &str, id: &str) -> Result<ScanSummary> {
        self.recover(pool).await?;
        let jobs = self.jobs.lock().await;
        if let Some(job) = jobs.get(id).filter(|job| job.project == project) {
            job.cancel.cancel();
        }
        drop(jobs);
        let summary = store::cancel(pool, project, id).await?;
        self.live
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
        Ok(summary)
    }

    pub async fn shutdown(&self) {
        self.shutdown.cancel();
        // The running engine sees cancellation, kills the group and reaps it
        // before releasing its permit.
        let _ = self.queue.acquire().await;
    }
}

#[allow(clippy::disallowed_methods)] // Runs inside spawn_blocking on Trivy Check::Secret hits
fn demote_synthetic_trivy_test_secrets(findings: &mut [Finding]) {
    let mut cache: HashMap<(String, String), Vec<String>> = HashMap::new();
    for f in findings.iter_mut() {
        if f.check != crate::Check::Secret
            || f.relevance == Some(crate::FindingRelevance::LowConfidence)
        {
            continue;
        }
        let in_test_path = crate::secrets_scanner::is_test_secret_path(&f.path);
        let is_rust = f.path.to_ascii_lowercase().ends_with(".rs");
        if !in_test_path && !is_rust {
            continue;
        }
        let Some(line) = f.line else {
            continue;
        };
        let key = (f.root.clone(), f.path.clone());
        let lines = cache.entry(key).or_insert_with(|| {
            std::fs::read_to_string(Path::new(&f.root).join(&f.path))
                .map(|t| t.lines().map(str::to_owned).collect())
                .unwrap_or_default()
        });
        let in_rust_test = is_rust && crate::audit_notes::rust_in_cfg_test(lines, line);
        if !(in_test_path || in_rust_test) {
            continue;
        }
        let line_str = lines
            .get((line as usize).saturating_sub(1))
            .map(String::as_str)
            .unwrap_or("");
        let is_fixture_rule = matches!(
            f.rule.as_str(),
            "jwt" | "jwt-token" | "generic-api-key" | "private-key" | "asymmetric-private-key"
        );
        if is_fixture_rule || crate::secrets_scanner::is_fake_test_secret_line(line_str) {
            f.relevance = Some(crate::FindingRelevance::LowConfidence);
            f.mitigation_reason = Some("Test fixture or synthetic secret inside test code.".into());
        }
    }
}

pub async fn wait_for_idle<Fut>(busy: &impl Fn() -> Fut, cancel: &CancellationToken) -> Result<()>
where
    Fut: Future<Output = bool>,
{
    wait_for_idle_with_progress(busy, cancel, None).await
}

pub(crate) async fn wait_for_idle_with_progress<Fut>(
    busy: &impl Fn() -> Fut,
    cancel: &CancellationToken,
    progress: Option<&ProgressTracker>,
) -> Result<()>
where
    Fut: Future<Output = bool>,
{
    let idle = async {
        while busy().await {
            if let Some(tracker) = progress {
                tracker.set_waiting_idle();
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    };
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(cancelled()),
        () = idle => Ok(()),
    }
}

fn valid_exclude_pattern(path: &str) -> bool {
    !(path.is_empty()
        || path.len() > 240
        || path.contains(',')
        || path.chars().any(char::is_control)
        || Path::new(path)
            .components()
            .any(|part| !matches!(part, Component::Normal(_))))
}

fn validate(settings: &mut ScanSettings) -> Result<()> {
    if settings.checks.is_empty()
        || settings.checks.contains(&crate::Check::Dast)
        || settings.checks.contains(&crate::Check::Edge)
        || !(1..=2).contains(&settings.parallelism)
        || !(256..=4096).contains(&settings.memory_mib)
        || !(10..=900).contains(&settings.timeout_secs)
    {
        return Err(Error::Invalid(
            "Select at least one check and use 1–2 workers, 256–4096 MiB, and 10–900 seconds."
                .into(),
        ));
    }
    if settings.excludes.len() > 64 || settings.excludes.iter().any(|p| !valid_exclude_pattern(p)) {
        return Err(Error::Invalid(
            "Use up to 64 relative exclude patterns without commas or parent directories.".into(),
        ));
    }
    if settings.excluded_roots.len() > 128 {
        return Err(Error::Invalid("Too many excluded project roots.".into()));
    }
    let mut clean_excluded_roots = Vec::with_capacity(settings.excluded_roots.len());
    for raw in &settings.excluded_roots {
        let trimmed = raw.trim();
        let normalized = if trimmed == "/" {
            trimmed
        } else {
            trimmed.trim_end_matches('/')
        };
        if normalized.is_empty()
            || normalized.len() > 1024
            || normalized.chars().any(char::is_control)
        {
            return Err(Error::Invalid(
                "Excluded roots must be non-empty paths.".into(),
            ));
        }
        if !clean_excluded_roots
            .iter()
            .any(|existing| existing == normalized)
        {
            clean_excluded_roots.push(normalized.to_owned());
        }
    }
    settings.excluded_roots = clean_excluded_roots;

    if settings.root_excludes.len() > 128 {
        return Err(Error::Invalid(
            "Too many per-root exclude configurations.".into(),
        ));
    }
    let mut clean_root_excludes = BTreeMap::new();
    for (raw_root, patterns) in &settings.root_excludes {
        let trimmed = raw_root.trim();
        let normalized = if trimmed == "/" {
            trimmed
        } else {
            trimmed.trim_end_matches('/')
        };
        if normalized.is_empty()
            || normalized.len() > 1024
            || normalized.chars().any(char::is_control)
        {
            return Err(Error::Invalid(
                "Per-root exclude keys must be non-empty paths.".into(),
            ));
        }
        if patterns.len() > 64 || patterns.iter().any(|p| !valid_exclude_pattern(p)) {
            return Err(Error::Invalid(
                "Use up to 64 relative exclude patterns per root without commas or parent directories."
                    .into(),
            ));
        }
        if !patterns.is_empty() {
            clean_root_excludes.insert(normalized.to_owned(), patterns.clone());
        }
    }
    settings.root_excludes = clean_root_excludes;

    crate::incremental::exclude_globs(settings)?;
    settings.checks.sort_unstable();
    settings.checks.dedup();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Check;

    #[test]
    fn settings_reject_invalid_scopes_and_resource_limits_and_deduplicate_checks() {
        for settings in [
            ScanSettings {
                checks: vec![],
                ..Default::default()
            },
            ScanSettings {
                checks: vec![Check::Dast],
                ..Default::default()
            },
            ScanSettings {
                parallelism: 3,
                ..Default::default()
            },
            ScanSettings {
                memory_mib: 255,
                ..Default::default()
            },
            ScanSettings {
                timeout_secs: 901,
                ..Default::default()
            },
            ScanSettings {
                excludes: vec!["../other".into()],
                ..Default::default()
            },
            ScanSettings {
                excludes: vec!["invalid[".into()],
                ..Default::default()
            },
            ScanSettings {
                excluded_roots: vec!["".into()],
                ..Default::default()
            },
            ScanSettings {
                root_excludes: BTreeMap::from([("/repo".into(), vec!["../escape".into()])]),
                ..Default::default()
            },
            ScanSettings {
                root_excludes: BTreeMap::from([("/repo".into(), vec!["bad[glob".into()])]),
                ..Default::default()
            },
        ] {
            assert!(
                matches!(validate(&mut settings.clone()), Err(Error::Invalid(_))),
                "{settings:?}"
            );
        }
        let mut settings = ScanSettings {
            checks: vec![Check::Sast, Check::Sast],
            excludes: vec!["generated/**".into()],
            include_tests: false,
            excluded_roots: vec!["/ws/legacy/".into(), "/ws/legacy".into()],
            root_excludes: BTreeMap::from([(
                "/ws/api/".into(),
                vec!["vendor/**".into(), "docs/*.md".into()],
            )]),
            ..Default::default()
        };
        validate(&mut settings).unwrap();
        assert_eq!(settings.checks, [Check::Sast]);
        assert_eq!(settings.excluded_roots, vec!["/ws/legacy"]);
        assert!(settings.is_root_excluded(Path::new("/ws/legacy")));
        assert!(!settings.is_root_excluded(Path::new("/ws/api")));

        let api_excludes = settings.effective_excludes_for_root(Path::new("/ws/api"));
        assert!(api_excludes.contains(&"generated/**".to_string()));
        assert!(api_excludes.contains(&"vendor/**".to_string()));
        assert!(api_excludes.contains(&"**/*_test.go".to_string()));

        let web_excludes = settings.effective_excludes_for_root(Path::new("/ws/web"));
        assert!(web_excludes.contains(&"generated/**".to_string()));
        assert!(!web_excludes.contains(&"vendor/**".to_string()));
        assert!(web_excludes.contains(&"**/*.spec.*".to_string()));
    }

    #[test]
    fn include_tests_false_matches_standard_test_paths_and_preserves_production_paths() {
        let settings = ScanSettings {
            include_tests: false,
            ..Default::default()
        };
        let globs =
            crate::incremental::exclude_globs_for_root(&settings, Path::new("/ws/app")).unwrap();
        for excluded in [
            "handler_test.go",
            "pkg/auth/handler_test.go",
            "src/app.test.ts",
            "src/app.spec.js",
            "src/__tests__/login.ts",
            "test/helper.go",
            "pkg/tests/integration.py",
            "pkg/testdata/sample.json",
            "fixtures/users.json",
            "mocks/db.go",
            "pkg/repo_mock.go",
            "pkg/mock_client.go",
            "src/UserServiceTest.java",
            "src/DepositITCase.java",
            "src/BonusCTCase.java",
            "tests/test_auth.py",
            "app/auth_test.py",
            "src/parser_test.rs",
        ] {
            assert!(
                globs.is_match(Path::new(excluded)),
                "expected test path {excluded} to be excluded"
            );
        }
        for included in [
            "main.go",
            "pkg/auth/handler.go",
            "src/app.ts",
            "src/UserService.java",
            "app/auth.py",
            "src/lib.rs",
            "go.mod",
        ] {
            assert!(
                !globs.is_match(Path::new(included)),
                "expected production path {included} NOT to be excluded"
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn queued_scan_yields_and_can_cancel_between_folder_launches() {
        use std::os::unix::fs::PermissionsExt;
        use tokio::sync::Notify;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let service = Arc::new(SecurityScans::new(&root.join("tools")));
        let tools = root.join("tools/security-trivy");
        let binary = tools.join("releases/1.2.3/trivy");
        std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
        std::fs::write(
            &binary,
            r#"#!/bin/sh
while [ "$1" != --output ]; do shift; done
printf '%s' '{"Results":[]}' > "$2"
"#,
        )
        .unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        crate::engine::write_json(
            &tools.join("engine.json"),
            &crate::EngineVersion {
                version: "1.2.3".into(),
                checked_at: store::now(),
                updated_at: store::now(),
            },
        )
        .await
        .unwrap();
        crate::engine::write_json(&tools.join("release-attempt.json"), &store::now())
            .await
            .unwrap();
        let roots = [root.join("first"), root.join("second")];
        for folder in &roots {
            std::fs::create_dir(folder).unwrap();
            std::fs::write(folder.join("test.txt"), "fixture").unwrap();
        }

        let pool = otto_state::db::test_pool().await;
        sqlx::query("INSERT INTO ide_named_projects (id) VALUES ('project')")
            .execute(&pool)
            .await
            .unwrap();
        service
            .configure(
                &pool,
                "project",
                ScanSettings {
                    checks: vec![Check::Secret],
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        let yielded = Arc::new(Notify::new());
        let cache = tools.join("result-cache");
        let scan = service
            .enqueue(
                pool.clone(),
                "project".into(),
                move || async move { Ok(Vec::from(roots)) },
                {
                    let cache = cache.clone();
                    let yielded = yielded.clone();
                    move || {
                        let cache = cache.clone();
                        let yielded = yielded.clone();
                        async move {
                            let busy = cache.exists();
                            if busy {
                                yielded.notify_one();
                            }
                            busy
                        }
                    }
                },
            )
            .await
            .unwrap();
        let observed = tokio::time::timeout(Duration::from_secs(5), yielded.notified()).await;
        let mut entries = tokio::fs::read_dir(cache)
            .await
            .expect("first folder did not complete");
        let mut files = 0;
        while entries.next_entry().await.unwrap().is_some() {
            files += 1;
        }
        assert!(
            observed.is_ok(),
            "checked no load after first folder; {files} folders completed"
        );
        assert_eq!(files, 1);
        let cancelled = service.cancel(&pool, "project", &scan.id).await.unwrap();
        assert_eq!(cancelled.status, crate::ScanStatus::Cancelled);
        tokio::time::timeout(Duration::from_secs(1), service.shutdown())
            .await
            .unwrap();
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn live_progress_updates_incrementally_across_multi_root_scan_and_filters_tests() {
        use std::os::unix::fs::PermissionsExt;
        use std::sync::atomic::{AtomicBool, Ordering};
        use tokio::sync::Notify;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let service = Arc::new(SecurityScans::new(&root.join("tools")));
        let tools = root.join("tools/security-trivy");
        let binary = tools.join("releases/1.2.3/trivy");
        std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
        // Stub Trivy emits a production misconfig AND a test-file misconfig for each root.
        std::fs::write(
            &binary,
            r#"#!/bin/sh
OUT=""
while [ "$#" -gt 0 ]; do
  if [ "$1" = "--output" ]; then OUT="$2"; shift 2; else shift; fi
done
printf '%s' '{"Results":[
  {"Target":"infra/Dockerfile","Misconfigurations":[{"ID":"DS001","Severity":"HIGH","Title":"Root user","Description":"Avoid root","Resolution":"Add USER"}]},
  {"Target":"pkg/foo_test.go","Misconfigurations":[{"ID":"DS002","Severity":"MEDIUM","Title":"Test file","Description":"Test only","Resolution":"Ignore"}]}
]}' > "$OUT"
"#,
        )
        .unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        crate::engine::write_json(
            &tools.join("engine.json"),
            &crate::EngineVersion {
                version: "1.2.3".into(),
                checked_at: store::now(),
                updated_at: store::now(),
            },
        )
        .await
        .unwrap();
        crate::engine::write_json(&tools.join("release-attempt.json"), &store::now())
            .await
            .unwrap();

        let first = root.join("repo-a");
        let second = root.join("repo-b");
        for folder in [&first, &second] {
            std::fs::create_dir_all(folder.join("infra")).unwrap();
            std::fs::write(folder.join("infra/Dockerfile"), "FROM scratch\n").unwrap();
        }
        let roots = vec![first.clone(), second.clone()];
        let root_strings: Vec<String> = roots
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();

        let pool = otto_state::db::test_pool().await;
        sqlx::query("INSERT INTO ide_named_projects (id) VALUES ('project')")
            .execute(&pool)
            .await
            .unwrap();
        service
            .configure(
                &pool,
                "project",
                ScanSettings {
                    checks: vec![Check::Misconfiguration],
                    include_tests: false,
                    ..Default::default()
                },
            )
            .await
            .unwrap();

        // Pause after first root completes so we can inspect live incremental findings & progress.
        let gate_busy = Arc::new(AtomicBool::new(false));
        let paused_notify = Arc::new(Notify::new());
        let cache = tools.join("result-cache");

        let scan = service
            .enqueue_with_options(
                pool.clone(),
                "project".into(),
                root_strings.clone(),
                RuntimeHints::default(),
                {
                    let roots = roots.clone();
                    move || async move { Ok(roots) }
                },
                {
                    let cache = cache.clone();
                    let gate_busy = gate_busy.clone();
                    let paused_notify = paused_notify.clone();
                    move || {
                        let cache = cache.clone();
                        let gate_busy = gate_busy.clone();
                        let paused_notify = paused_notify.clone();
                        async move {
                            if cache.exists() && !gate_busy.load(Ordering::SeqCst) {
                                paused_notify.notify_one();
                                return true;
                            }
                            false
                        }
                    }
                },
            )
            .await
            .unwrap();
        assert_eq!(scan.scanned_roots, root_strings);

        // Wait until first root completes and the second root pauses on busy.
        tokio::time::timeout(Duration::from_secs(5), paused_notify.notified())
            .await
            .unwrap();
        // Give the busy handler a brief moment to record WaitingIdle.
        tokio::time::sleep(Duration::from_millis(40)).await;

        let mid = service.detail(&pool, "project", &scan.id).await.unwrap();
        assert_eq!(mid.scan.status, ScanStatus::Running);
        let progress = mid.progress.expect("live progress during running scan");
        assert_eq!(progress.stage, ScanStage::WaitingIdle);
        assert_eq!(progress.roots_total, 2);
        assert_eq!(progress.roots_completed, 1);
        assert_eq!(progress.completed_steps, 1);
        assert_eq!(progress.total_steps, 2);
        assert_eq!(progress.findings_so_far, 1);
        assert_eq!(progress.by_severity.high, 1);
        assert_eq!(mid.findings.len(), 1);
        assert_eq!(mid.findings[0].path, "infra/Dockerfile");
        assert_eq!(mid.finding_count, Some(1));

        // Release the busy gate and wait for completion.
        gate_busy.store(true, Ordering::SeqCst);
        let final_detail = tokio::time::timeout(Duration::from_secs(8), async {
            loop {
                let d = service.detail(&pool, "project", &scan.id).await.unwrap();
                if d.scan.status == ScanStatus::Completed {
                    return d;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .await
        .unwrap();

        assert_eq!(final_detail.scan.scanned_roots, root_strings);
        assert!(final_detail.progress.is_none());
        assert!(final_detail.scan.progress.is_none());
        assert_eq!(final_detail.findings.len(), 2);
        assert!(final_detail
            .findings
            .iter()
            .all(|f| f.path == "infra/Dockerfile"));
        assert_eq!(final_detail.by_severity.unwrap().high, 2);
        assert_eq!(final_detail.finding_count, Some(2));
        // Live map must be cleaned up after completion.
        assert!(service.live.lock().unwrap().is_empty());
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn secret_scan_runs_native_detector_and_corroborates_trivy_overlap() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let service = SecurityScans::new(&root.join("tools"));
        // Disable external gitleaks download in this hermetic unit test so only stub Trivy + otto-secrets run.
        service.set_extra_scanners_enabled(false);

        let tools = root.join("tools/security-trivy");
        let binary = tools.join("releases/1.2.3/trivy");
        std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
        // Stub Trivy detects ONLY the AWS key on line 1 of src/config.ts (misses PEM key & jwt.sign).
        std::fs::write(
            &binary,
            r#"#!/bin/sh
OUT=""
while [ "$#" -gt 0 ]; do
  if [ "$1" = "--output" ]; then OUT="$2"; shift 2; else shift; fi
done
printf '%s' '{"Results":[{"Target":"src/config.ts","Secrets":[{"RuleID":"aws-access-key-id","Severity":"CRITICAL","StartLine":1,"EndLine":1,"Title":"AWS Key"}]}]}' > "$OUT"
"#,
        )
        .unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        crate::engine::write_json(
            &tools.join("engine.json"),
            &crate::EngineVersion {
                version: "1.2.3".into(),
                checked_at: store::now(),
                updated_at: store::now(),
            },
        )
        .await
        .unwrap();
        crate::engine::write_json(&tools.join("release-attempt.json"), &store::now())
            .await
            .unwrap();

        let repo = root.join("repo");
        std::fs::create_dir_all(repo.join("src")).unwrap();
        let content = format!(
            "const awsKey = \"{}3X9K2M7P4Q8R5T1W\";\nconst tok = jwt.sign(payload, \"hardcoded-jwt-signing-secret-42\");\nconst key = `-----BEGIN {}-----\nMIIEpAIBAAKCAQEA7VZn6v2k9q3xLmNpQrStUvWxYz\n-----END {}-----`;\n",
            "AKIA", "RSA PRIVATE KEY", "RSA PRIVATE KEY"
        );
        std::fs::write(repo.join("src/config.ts"), content).unwrap();

        let settings = ScanSettings {
            checks: vec![Check::Secret],
            ..Default::default()
        };
        let cancel = CancellationToken::new();
        let (runs, findings) = service
            .scan_sources(std::slice::from_ref(&repo), &settings, &cancel, &|| async {
                false
            })
            .await
            .unwrap();

        // Both trivy and otto-secrets recorded EngineRun entries.
        assert!(runs.iter().any(|r| r.name == "trivy"));
        assert!(runs
            .iter()
            .any(|r| r.name == crate::secrets_scanner::ENGINE_NAME));

        // 3 distinct secrets total: AWS key (deduplicated & corroborated by 2 engines),
        // hardcoded jwt.sign secret, and RSA PEM private key.
        assert_eq!(findings.len(), 3, "unexpected findings: {findings:?}");

        let aws = findings
            .iter()
            .find(|f| f.line == Some(1))
            .expect("corroborated AWS key on line 1");
        assert_eq!(aws.severity, crate::Severity::Critical);
        assert_eq!(aws.relevance, Some(crate::FindingRelevance::Applicable));
        assert_eq!(crate::consensus::corroborated_engines(aws).len(), 1);
        assert!(aws.description.contains("2 independent engines"));

        assert!(findings
            .iter()
            .any(|f| f.rule == "otto-secret-jwt-hardcoded" && f.line == Some(2)));
        assert!(findings
            .iter()
            .any(|f| f.rule == "otto-secret-private-key-pem" && f.line == Some(3)));
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    async fn gha_scanner_runs_only_when_workflows_exist() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        let service = SecurityScans::new(&root.join("tools"));
        service.set_extra_scanners_enabled(false);

        let tools = root.join("tools/security-trivy");
        let binary = tools.join("releases/1.2.3/trivy");
        std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
        std::fs::write(
            &binary,
            r#"#!/bin/sh
OUT=""
while [ "$#" -gt 0 ]; do
  if [ "$1" = "--output" ]; then OUT="$2"; shift 2; else shift; fi
done
printf '%s' '{"Results":[]}' > "$OUT"
"#,
        )
        .unwrap();
        std::fs::set_permissions(&binary, std::fs::Permissions::from_mode(0o700)).unwrap();
        crate::engine::write_json(
            &tools.join("engine.json"),
            &crate::EngineVersion {
                version: "1.2.3".into(),
                checked_at: store::now(),
                updated_at: store::now(),
            },
        )
        .await
        .unwrap();
        crate::engine::write_json(&tools.join("release-attempt.json"), &store::now())
            .await
            .unwrap();

        let settings = ScanSettings {
            checks: vec![Check::Misconfiguration],
            ..Default::default()
        };
        let cancel = CancellationToken::new();

        // Repo without .github/workflows -> otto-gha MUST NOT emit an EngineRun.
        let plain_repo = root.join("plain");
        std::fs::create_dir_all(&plain_repo).unwrap();
        std::fs::write(plain_repo.join("Dockerfile"), "FROM scratch\n").unwrap();
        let (runs_plain, _) = service
            .scan_sources(
                std::slice::from_ref(&plain_repo),
                &settings,
                &cancel,
                &|| async { false },
            )
            .await
            .unwrap();
        assert!(
            !runs_plain
                .iter()
                .any(|r| r.name == crate::gha_scanner::ENGINE_NAME),
            "otto-gha should not record an EngineRun when no workflows exist: {runs_plain:?}"
        );

        // Repo with .github/workflows/ci.yml -> otto-gha runs and finds CI/CD issues.
        let gha_repo = root.join("with-gha");
        std::fs::create_dir_all(gha_repo.join(".github/workflows")).unwrap();
        std::fs::write(
            gha_repo.join(".github/workflows/ci.yml"),
            "name: CI\non: pull_request_target\npermissions: write-all\njobs:\n  t:\n    runs-on: ubuntu-latest\n    steps:\n      - uses: org/act@v2\n",
        )
        .unwrap();
        let (runs_gha, findings_gha) = service
            .scan_sources(
                std::slice::from_ref(&gha_repo),
                &settings,
                &cancel,
                &|| async { false },
            )
            .await
            .unwrap();
        assert!(
            runs_gha
                .iter()
                .any(|r| r.name == crate::gha_scanner::ENGINE_NAME),
            "expected otto-gha EngineRun when workflows exist: {runs_gha:?}"
        );
        assert!(findings_gha
            .iter()
            .any(|f| f.rule == "otto-gha-excessive-permissions"));
        assert!(findings_gha
            .iter()
            .any(|f| f.rule == "otto-gha-unpinned-action"));
    }

    #[test]
    fn trivy_test_fixture_secrets_demote_jwt_in_tests_but_keep_real_cloud_keys_and_prod_jwt() {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path().to_string_lossy().into_owned();
        std::fs::create_dir_all(dir.path().join("src")).unwrap();
        std::fs::write(
            dir.path().join("src/jwt.rs"),
            concat!(
                "pub fn prod() { let _t = \"eyJhbGciOiJIUzI1NiJ9.e30.sig\"; }\n",
                "#[cfg(test)]\n",
                "mod tests {\n",
                "    const VEC: &str = \"eyJhbGciOiJIUzI1NiJ9.e30.sig\";\n",
                "    const LIVE_AWS: &str = \"AKIA",
                "3X9K2M7P4Q8R5T1W\";\n",
                "}\n",
            ),
        )
        .unwrap();
        let make = |path: &str, line: u64, rule: &str| Finding {
            sarif_source: None,
            fingerprint: format!("fp-{path}-{line}-{rule}"),
            engine: "trivy".into(),
            check: Check::Secret,
            severity: crate::Severity::High,
            root: root.clone(),
            path: path.into(),
            line: Some(line),
            end_line: None,
            rule: rule.into(),
            title: rule.into(),
            description: String::new(),
            fix: String::new(),
            cve_ids: Vec::new(),
            cwe_ids: vec!["CWE-798".into()],
            package_name: None,
            installed_version: None,
            fixed_version: None,
            references: Vec::new(),
            original_severity: None,
            relevance: None,
            mitigation_reason: None,
            reachability: None,
            suppressions: Vec::new(),
        };
        let mut findings = vec![
            make("src/jwt.rs", 1, "jwt"),
            make("src/jwt.rs", 4, "jwt"),
            make("src/jwt.rs", 5, "aws-access-key-id"),
        ];
        demote_synthetic_trivy_test_secrets(&mut findings);
        assert_eq!(findings[0].relevance, None, "prod JWT must remain active");
        assert_eq!(
            findings[1].relevance,
            Some(crate::FindingRelevance::LowConfidence),
            "test-module JWT fixture must be demoted"
        );
        assert_eq!(
            findings[2].relevance, None,
            "real cloud key inside test must remain active"
        );
    }
}
