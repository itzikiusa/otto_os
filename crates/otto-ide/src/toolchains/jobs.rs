//! Background toolchain install job tracking and runner methods for [`ToolchainManager`].

use std::path::Path;

use otto_core::{new_id, Error, Result};

use crate::target::TargetManager;
use crate::toolchains_catalog::{
    is_safe_version_token, resolve_sdk_download, CatalogSdkEntry, EcosystemKind, TargetPlatform,
};
use crate::types::{
    IdeInstallComponent, IdeInstallJob, IdeInstallJobStatus, IdeInstallToolchainReq, IdeSshSpec,
    IdeTargetKind,
};

use super::installer::install_local_sdk;
use super::installer_remote::run_ssh_streaming;
use super::installer_tools::{install_local_dap, install_local_lsp};
use super::{ToolchainManager, MAX_FINISHED_JOBS, MAX_JOB_LOGS};

impl ToolchainManager {
    pub fn list_jobs(&self) -> Vec<IdeInstallJob> {
        let mut jobs: Vec<IdeInstallJob> = self.jobs.iter().map(|e| e.value().clone()).collect();
        jobs.sort_by(|a, b| b.id.cmp(&a.id));
        jobs
    }

    pub fn get_job(&self, job_id: &str) -> Result<IdeInstallJob> {
        self.jobs
            .get(job_id)
            .map(|e| e.value().clone())
            .ok_or_else(|| Error::NotFound(format!("toolchain install job '{job_id}'")))
    }

    /// Spawn a background SDK / LSP / DAP installation job for `req.target`.
    pub async fn start_install(
        &self,
        targets: &TargetManager,
        req: IdeInstallToolchainReq,
        ssh: Option<IdeSshSpec>,
    ) -> Result<IdeInstallJob> {
        req.target.validate()?;
        if let Some(v) = req.version.as_deref().filter(|s| !s.trim().is_empty()) {
            if !is_safe_version_token(v) {
                return Err(Error::Invalid(format!(
                    "invalid toolchain version '{}'",
                    v.trim()
                )));
            }
        }
        let platform = match req.target.kind {
            IdeTargetKind::Local => TargetPlatform::host(),
            IdeTargetKind::Ssh => {
                let spec = ssh.as_ref().ok_or_else(|| {
                    Error::Invalid("SSH connection spec required for remote install".into())
                })?;
                let resolved =
                    targets.resolve_with_ssh(&req.target, "ide-toolchains", spec.clone())?;
                let info = targets.detect_platform(&resolved).await?;
                TargetPlatform::from_uname(&info.os, &info.arch)
                    .unwrap_or_else(TargetPlatform::host)
            }
        };

        let eco = EcosystemKind::from(req.ecosystem);
        let catalogs = self.catalog.fetch_all(platform).await;
        let eco_cat = catalogs.get(&eco).cloned().unwrap_or_default();
        let sdk_entry = if matches!(
            req.component,
            IdeInstallComponent::Sdk | IdeInstallComponent::All
        ) {
            Some(
                resolve_sdk_download(eco, req.version.as_deref(), platform, &eco_cat)
                    .map_err(Error::Invalid)?,
            )
        } else {
            None
        };

        let job_id = format!("tcjob_{}", new_id());
        let job = IdeInstallJob {
            id: job_id.clone(),
            ecosystem: req.ecosystem,
            component: req.component,
            version: sdk_entry
                .as_ref()
                .map(|e| e.version.clone())
                .or_else(|| req.version.clone()),
            target_os: platform.os.as_str().to_string(),
            target_arch: platform.arch.as_str().to_string(),
            status: IdeInstallJobStatus::Running,
            progress_pct: 5,
            log_lines: std::collections::VecDeque::from([format!(
                "Starting {} ({:?}) install for {}-{}...",
                eco.display_name(),
                req.component,
                platform.os.as_str(),
                platform.arch.as_str()
            )]),
            installed_path: None,
            error: None,
        };
        self.jobs.insert(job_id.clone(), job.clone());

        let mgr = self.clone();
        tokio::spawn(async move {
            let outcome = match req.target.kind {
                IdeTargetKind::Local => {
                    mgr.run_local_install(
                        &job_id,
                        eco,
                        req.component,
                        platform,
                        sdk_entry,
                        req.go_root.as_deref(),
                        req.zig_home.as_deref(),
                        req.dotnet_root.as_deref(),
                    )
                    .await
                }
                IdeTargetKind::Ssh => match ssh {
                    Some(spec) => {
                        mgr.run_ssh_install(
                            &job_id,
                            &spec,
                            eco,
                            req.component,
                            platform,
                            sdk_entry,
                            req.version.as_deref(),
                            req.zig_home.as_deref(),
                        )
                        .await
                    }
                    None => Err("missing SSH connection specification".to_string()),
                },
            };
            mgr.finish_job(&job_id, outcome);
        });

        Ok(job)
    }

    pub(super) fn log_progress(&self, job_id: &str, pct: u8, line: impl Into<String>) {
        if let Some(mut entry) = self.jobs.get_mut(job_id) {
            entry.progress_pct = pct.min(99);
            let text = line.into();
            if !text.trim().is_empty() {
                if entry.log_lines.len() >= MAX_JOB_LOGS {
                    entry.log_lines.pop_front();
                }
                entry.log_lines.push_back(text);
            }
        }
    }

    pub(super) fn finish_job(&self, job_id: &str, outcome: std::result::Result<String, String>) {
        if let Some(mut entry) = self.jobs.get_mut(job_id) {
            match outcome {
                Ok(path) => {
                    entry.status = IdeInstallJobStatus::Done;
                    entry.progress_pct = 100;
                    entry.installed_path = Some(path.clone());
                    entry
                        .log_lines
                        .push_back(format!("Completed cleanly: {path}"));
                }
                Err(err) => {
                    tracing::warn!(job_id, error = %err, "IDE toolchain install job failed");
                    entry.status = IdeInstallJobStatus::Error;
                    entry.error = Some(err.clone());
                    entry.log_lines.push_back(format!("ERROR: {err}"));
                }
            }
            entry.log_lines.shrink_to_fit();
        }
        let mut evicted = Vec::new();
        {
            let mut order = self
                .finished_order
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            order.push_back(job_id.to_string());
            while order.len() > MAX_FINISHED_JOBS {
                if let Some(old_id) = order.pop_front() {
                    evicted.push(old_id);
                }
            }
        }
        for old_id in evicted {
            self.jobs.remove(&old_id);
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_local_install(
        &self,
        job_id: &str,
        eco: EcosystemKind,
        component: IdeInstallComponent,
        platform: TargetPlatform,
        sdk_entry: Option<CatalogSdkEntry>,
        go_root: Option<&str>,
        zig_home: Option<&str>,
        dotnet_root: Option<&str>,
    ) -> std::result::Result<String, String> {
        let root = self.toolchains_dir();
        let go_root = go_root.map(Path::new);
        let mut effective_zig_home: Option<std::path::PathBuf> =
            zig_home.map(std::path::PathBuf::from);
        let dotnet_root = dotnet_root.map(Path::new);
        tokio::fs::create_dir_all(&root)
            .await
            .map_err(|e| format!("create toolchains dir: {e}"))?;
        if component == IdeInstallComponent::UnityDap {
            if eco != EcosystemKind::Dotnet {
                return Err("The Unity debugger is a .NET component".into());
            }
            return super::installer_unity::install_local_unity_dap(self, job_id, &root).await;
        }
        let mut final_path = root.join(eco.as_str()).to_string_lossy().into_owned();
        if matches!(
            component,
            IdeInstallComponent::Sdk | IdeInstallComponent::All
        ) {
            let entry = sdk_entry.ok_or_else(|| "missing SDK catalog entry".to_string())?;
            self.log_progress(job_id, 15, format!("Downloading {}...", entry.label));
            final_path = install_local_sdk(self, job_id, &root, eco, &entry).await?;
            if eco == EcosystemKind::Zig {
                effective_zig_home = resolve_lsp_zig_home(Some(&final_path), zig_home);
            }
        }
        if matches!(
            component,
            IdeInstallComponent::Lsp | IdeInstallComponent::All
        ) {
            self.log_progress(
                job_id,
                65,
                format!("Installing LSP ({})...", eco.lsp_name()),
            );
            let p = install_local_lsp(
                self,
                job_id,
                &root,
                eco,
                platform,
                go_root,
                effective_zig_home.as_deref(),
                dotnet_root,
            )
            .await?;
            if component == IdeInstallComponent::Lsp {
                final_path = p;
            }
        }
        if matches!(
            component,
            IdeInstallComponent::Dap | IdeInstallComponent::All
        ) {
            self.log_progress(
                job_id,
                85,
                format!("Installing DAP ({})...", eco.dap_name()),
            );
            let p = install_local_dap(self, job_id, &root, eco, platform, go_root).await?;
            if component == IdeInstallComponent::Dap {
                final_path = p;
            }
        }
        crate::lsp_host::servers::invalidate_detect_cache();
        Ok(final_path)
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_ssh_install(
        &self,
        job_id: &str,
        ssh: &IdeSshSpec,
        eco: EcosystemKind,
        component: IdeInstallComponent,
        platform: TargetPlatform,
        sdk_entry: Option<CatalogSdkEntry>,
        requested_version: Option<&str>,
        zig_home: Option<&str>,
    ) -> std::result::Result<String, String> {
        if component == IdeInstallComponent::UnityDap {
            return Err(
                "The Unity debugger installs on this Mac only (the Unity Editor is a desktop app)."
                    .into(),
            );
        }
        let zls_release = if eco == EcosystemKind::Zig
            && matches!(
                component,
                IdeInstallComponent::Lsp | IdeInstallComponent::All
            ) {
            let remote_zig_ver = match (
                sdk_entry.as_ref().map(|e| e.version.as_str()),
                requested_version.map(str::trim).filter(|s| !s.is_empty()),
            ) {
                (Some(v), _) | (None, Some(v)) => Some(v.to_string()),
                (None, None) => {
                    // Probe the selected/active Zig version on the SSH host so ZLS matches it.
                    let probe_cmd = build_remote_zig_version_probe_cmd(zig_home);
                    run_ssh_streaming(ssh, &probe_cmd, |_| {})
                        .await
                        .ok()
                        .map(|v| v.trim().to_string())
                        .filter(|v| super::discovery::zig_major_minor(v).is_some())
                }
            };
            let lookup_ver = remote_zig_ver
                .as_deref()
                .unwrap_or_else(|| EcosystemKind::Zig.default_sdk_version());
            let rel = self
                .catalog
                .fetch_zls_release(lookup_ver, platform)
                .await
                .ok_or_else(|| {
                    format!(
                        "Could not fetch verified ZLS release checksum for Zig {lookup_ver} ({}); retry when releases.zigtools.org is reachable",
                        platform.zig_index_key()
                    )
                })?;
            Some(rel)
        } else {
            None
        };
        let script = super::installer_remote::build_remote_install_script_with_zls(
            eco,
            component,
            platform,
            sdk_entry.as_ref(),
            zls_release.as_ref(),
        )?;
        self.log_progress(
            job_id,
            20,
            format!("Running remote installer on {}...", ssh.host),
        );
        run_ssh_streaming(ssh, &script, |line| self.log_progress(job_id, 60, line)).await
    }
}

/// Build the remote shell probe that resolves the selected Zig SDK version across
/// both supported layouts (`<home>/zig` and `<home>/bin/zig`) before falling back
/// to managed `current` or `PATH` (BUG-2).
pub(super) fn build_remote_zig_version_probe_cmd(zig_home: Option<&str>) -> String {
    let mut candidates: Vec<String> = Vec::new();
    if let Some(h) = zig_home
        .map(str::trim)
        .map(|s| s.trim_end_matches('/'))
        .filter(|s| !s.is_empty())
    {
        candidates.push(shell_words::quote(&format!("{h}/zig")).into_owned());
        candidates.push(shell_words::quote(&format!("{h}/bin/zig")).into_owned());
    }
    candidates.push("\"$HOME/.otto/toolchains/zig/current/zig\"".into());
    candidates.push("\"$HOME/.otto/toolchains/zig/current/bin/zig\"".into());
    candidates.push("zig".into());
    format!(
        "for z in {}; do if [ -x \"$z\" ] || command -v \"$z\" >/dev/null 2>&1; then v=$(\"$z\" version 2>/dev/null | head -n 1); [ -n \"$v\" ] && echo \"INSTALLED_PATH:$v\" && break; fi; done",
        candidates.join(" ")
    )
}

/// Prefer the Zig SDK path just installed in `All` mode over any stale request `zig_home` (BUG-3).
pub(super) fn resolve_lsp_zig_home(
    installed_sdk_path: Option<&str>,
    req_zig_home: Option<&str>,
) -> Option<std::path::PathBuf> {
    installed_sdk_path
        .or(req_zig_home)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(std::path::PathBuf::from)
}
