//! Run Configurations CRUD and Active Run Session management for [`super::EnvironmentManager`].

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};

use chrono::Utc;
use otto_core::domain::User;
use otto_core::{new_id, Error, Result};
use otto_state::DbPool;
use sqlx::Row;
use tokio::sync::{broadcast, watch};

use super::db_store::{
    clean_opt, is_dangerous_loader_env_key, is_reserved_internal_env_key, row_to_run_config,
    RESERVED_RUN_COVERAGE_KEY,
};
use super::discovery::discover_run_configs;
use super::runner::{evict_finished_runs, execute_run_task, ActiveRunHandle, RunStateInner};
use super::{EnvironmentManager, SecretAccess};
use crate::projects::ProjectStore;
use crate::target::TargetManager;
use crate::types::{
    IdeCoverageResp, IdeRunConfig, IdeRunState, IdeRunnerKind, IdeSshSpec, IdeStartRunReq,
    IdeTargetKind, IdeTargetSpec, IdeTestCaseResult, IdeTestCaseStatus, IdeTestHistoryResp,
    IdeUpsertRunConfigReq,
};

const SELECT_RUN_CONFIG_SQL: &str = r#"SELECT id, name, runner, command, args_json, build_flags_json, cwd,
       env_overrides_json, env_file, inherit_shell_env, sdk_path,
       toolchain_id, before_launch, target_path, test_filter, compound_ids_json,
       maven_profiles_json, spring_profiles_json, skip_tests, offline
FROM ide_run_configs"#;

impl EnvironmentManager {
    pub async fn list_run_configs(
        &self,
        pool: &DbPool,
        target: &IdeTargetSpec,
    ) -> Result<Vec<IdeRunConfig>> {
        target.validate()?;
        let sql = format!(
            "{SELECT_RUN_CONFIG_SQL} WHERE project_key = ? ORDER BY created_at ASC, name ASC"
        );
        let rows = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(target.project_key())
            .fetch_all(pool)
            .await
            .map_err(|e| Error::Internal(format!("list ide_run_configs: {e}")))?;

        Ok(rows.iter().map(row_to_run_config).collect())
    }

    pub async fn get_run_config(
        &self,
        pool: &DbPool,
        target: &IdeTargetSpec,
        id: &str,
    ) -> Result<IdeRunConfig> {
        target.validate()?;
        let sql = format!("{SELECT_RUN_CONFIG_SQL} WHERE id = ? AND project_key = ?");
        let row = sqlx::query(sqlx::AssertSqlSafe(sql))
            .bind(id)
            .bind(target.project_key())
            .fetch_optional(pool)
            .await
            .map_err(|e| Error::Internal(format!("get ide_run_config: {e}")))?
            .ok_or_else(|| Error::NotFound(format!("run config '{id}'")))?;
        Ok(row_to_run_config(&row))
    }

    pub async fn get_run_config_target(
        &self,
        pool: &DbPool,
        target_opt: Option<&IdeTargetSpec>,
        id: &str,
    ) -> Result<IdeTargetSpec> {
        let row = match target_opt {
            Some(target) => {
                target.validate()?;
                sqlx::query(
                    "SELECT target_kind, root_path, connection_id FROM ide_run_configs WHERE id = ? AND project_key = ?",
                )
                .bind(id)
                .bind(target.project_key())
                .fetch_optional(pool)
                .await
            }
            None => {
                sqlx::query(
                    "SELECT target_kind, root_path, connection_id FROM ide_run_configs WHERE id = ?",
                )
                .bind(id)
                .fetch_optional(pool)
                .await
            }
        }
        .map_err(|e| Error::Internal(format!("get ide_run_config target: {e}")))?
        .ok_or_else(|| Error::NotFound(format!("run config '{id}'")))?;

        let kind_str: String = row.try_get("target_kind").unwrap_or_default();
        let kind = if kind_str == "ssh" {
            IdeTargetKind::Ssh
        } else {
            IdeTargetKind::Local
        };
        Ok(IdeTargetSpec {
            kind,
            root: row.try_get("root_path").unwrap_or_default(),
            workspace_id: None,
            connection_id: row.try_get("connection_id").ok().flatten(),
            additional_roots: Vec::new(),
            project_folders: Vec::new(),
        })
    }

    pub async fn resolve_run_config_or_auto(
        &self,
        pool: &DbPool,
        target: &IdeTargetSpec,
        id: &str,
    ) -> Result<IdeRunConfig> {
        if let Ok(saved) = self.get_run_config(pool, target, id).await {
            return Ok(saved);
        }
        if id.starts_with("auto:") && target.kind == IdeTargetKind::Local {
            let mut enriched = target.clone();
            self.enrich_target_roots(pool, None, None, &mut enriched)
                .await;
            let extra = enriched.additional_roots.clone();
            let id_owned = id.to_string();
            let found = tokio::task::spawn_blocking(move || {
                discover_run_configs(&enriched, &extra)
                    .into_iter()
                    .find(|c| c.id == id_owned)
            })
            .await
            .ok()
            .flatten();
            if let Some(cfg) = found {
                return Ok(cfg);
            }
        }
        Err(Error::NotFound(format!("run config '{id}'")))
    }

    pub async fn upsert_run_config(
        &self,
        pool: &DbPool,
        req: IdeUpsertRunConfigReq,
    ) -> Result<IdeRunConfig> {
        self.upsert_run_config_parts_for_user(pool, &req.target, req.config, true)
            .await
    }

    pub async fn upsert_run_config_for_user(
        &self,
        pool: &DbPool,
        req: IdeUpsertRunConfigReq,
        caller_is_root: bool,
    ) -> Result<IdeRunConfig> {
        self.upsert_run_config_parts_for_user(pool, &req.target, req.config, caller_is_root)
            .await
    }

    /// Upsert a run configuration scoped strictly to `target.project_key()` so
    /// reusing or guessing an existing `id` can never overwrite another workspace's row.
    pub async fn upsert_run_config_parts(
        &self,
        pool: &DbPool,
        target: &IdeTargetSpec,
        cfg: IdeRunConfig,
    ) -> Result<IdeRunConfig> {
        self.upsert_run_config_parts_for_user(pool, target, cfg, true)
            .await
    }

    pub async fn upsert_run_config_parts_for_user(
        &self,
        pool: &DbPool,
        target: &IdeTargetSpec,
        mut cfg: IdeRunConfig,
        caller_is_root: bool,
    ) -> Result<IdeRunConfig> {
        target.validate()?;
        if cfg.name.trim().is_empty() {
            return Err(Error::Invalid(
                "run configuration name cannot be empty".into(),
            ));
        }
        for k in cfg.env_overrides.keys() {
            if is_reserved_internal_env_key(k) {
                return Err(Error::Invalid(format!(
                    "reserved environment variable key '{k}'"
                )));
            }
        }
        if !caller_is_root {
            validate_run_config_for_non_root(target, &cfg)?;
        }
        if cfg.id.trim().is_empty() || cfg.id.starts_with("auto:") {
            cfg.id = format!("rc_{}", new_id());
        }
        cfg.auto_detected = false;
        let runner_str = serde_json::to_value(cfg.runner)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_else(|| "custom".into());
        let args_json = serde_json::to_string(&cfg.args).unwrap_or_else(|_| "[]".into());
        let build_flags_json =
            serde_json::to_string(&cfg.build_flags).unwrap_or_else(|_| "[]".into());
        let mut persisted_env_overrides = cfg.env_overrides.clone();
        if cfg.coverage {
            persisted_env_overrides.insert(RESERVED_RUN_COVERAGE_KEY.into(), "1".into());
        }
        let env_overrides_json =
            serde_json::to_string(&persisted_env_overrides).unwrap_or_else(|_| "{}".into());
        let compound_ids_json =
            serde_json::to_string(&cfg.compound_configs).unwrap_or_else(|_| "[]".into());
        let maven_profiles_json =
            serde_json::to_string(&cfg.maven_profiles).unwrap_or_else(|_| "[]".into());
        let spring_profiles_json =
            serde_json::to_string(&cfg.spring_profiles).unwrap_or_else(|_| "[]".into());
        let now = Utc::now().to_rfc3339();

        let res = sqlx::query(
            r#"INSERT INTO ide_run_configs (
                   id, project_key, target_kind, connection_id, root_path, name, runner, command,
                   args_json, build_flags_json, cwd, env_overrides_json, env_file, inherit_shell_env,
                   sdk_path, toolchain_id, before_launch, target_path, test_filter, compound_ids_json,
                   maven_profiles_json, spring_profiles_json, skip_tests, offline, created_at, updated_at
               ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
               ON CONFLICT(id) DO UPDATE SET
                   target_kind = excluded.target_kind, connection_id = excluded.connection_id,
                   root_path = excluded.root_path, name = excluded.name, runner = excluded.runner,
                   command = excluded.command, args_json = excluded.args_json,
                   build_flags_json = excluded.build_flags_json, cwd = excluded.cwd,
                   env_overrides_json = excluded.env_overrides_json, env_file = excluded.env_file,
                   inherit_shell_env = excluded.inherit_shell_env, sdk_path = excluded.sdk_path,
                   toolchain_id = excluded.toolchain_id, before_launch = excluded.before_launch,
                   target_path = excluded.target_path, test_filter = excluded.test_filter,
                   compound_ids_json = excluded.compound_ids_json,
                   maven_profiles_json = excluded.maven_profiles_json,
                   spring_profiles_json = excluded.spring_profiles_json,
                   skip_tests = excluded.skip_tests, offline = excluded.offline,
                   updated_at = excluded.updated_at
               WHERE ide_run_configs.project_key = excluded.project_key"#,
        )
        .bind(&cfg.id)
        .bind(target.project_key())
        .bind(target.kind.as_str())
        .bind(&target.connection_id)
        .bind(&target.root)
        .bind(cfg.name.trim())
        .bind(&runner_str)
        .bind(clean_opt(&cfg.command))
        .bind(&args_json)
        .bind(&build_flags_json)
        .bind(clean_opt(&cfg.cwd))
        .bind(&env_overrides_json)
        .bind(clean_opt(&cfg.env_file))
        .bind(i32::from(cfg.inherit_shell_env))
        .bind(clean_opt(&cfg.sdk_path))
        .bind(clean_opt(&cfg.toolchain_id))
        .bind(clean_opt(&cfg.before_launch))
        .bind(clean_opt(&cfg.target_path))
        .bind(clean_opt(&cfg.test_filter))
        .bind(&compound_ids_json)
        .bind(&maven_profiles_json)
        .bind(&spring_profiles_json)
        .bind(i32::from(cfg.skip_tests))
        .bind(i32::from(cfg.offline))
        .bind(&now)
        .bind(&now)
        .execute(pool)
        .await
        .map_err(|e| Error::Internal(format!("upsert ide_run_config: {e}")))?;

        if res.rows_affected() == 0 {
            return Err(Error::Forbidden(format!(
                "run configuration '{}' belongs to another workspace",
                cfg.id
            )));
        }

        Ok(cfg)
    }

    pub async fn delete_run_config(
        &self,
        pool: &DbPool,
        target: &IdeTargetSpec,
        id: &str,
    ) -> Result<()> {
        target.validate()?;
        let res = sqlx::query("DELETE FROM ide_run_configs WHERE id = ? AND project_key = ?")
            .bind(id)
            .bind(target.project_key())
            .execute(pool)
            .await
            .map_err(|e| Error::Internal(format!("delete ide_run_config: {e}")))?;
        if res.rows_affected() == 0 {
            return Err(Error::NotFound(format!("run config '{id}'")));
        }
        Ok(())
    }

    #[cfg(test)]
    pub fn get_run(&self, run_id: &str) -> Result<IdeRunState> {
        self.get_run_with_tail(run_id, None)
    }

    #[cfg(test)]
    pub fn get_run_with_tail(
        &self,
        run_id: &str,
        tail_lines: Option<usize>,
    ) -> Result<IdeRunState> {
        self.runs
            .get(run_id)
            .map(|e| e.value().snapshot_with_tail(tail_lines))
            .ok_or_else(|| Error::NotFound(format!("IDE run '{run_id}'")))
    }

    pub fn has_live_security_run(
        &self,
        user: &User,
        spec: &IdeTargetSpec,
        config_id: &str,
        raw_url: &str,
    ) -> bool {
        let key = spec.project_key();
        self.runs.iter().any(|entry| {
            let run = entry.value();
            run.security_audit
                .as_ref()
                .is_some_and(|(root, config, url)| {
                    root == &key
                        && config == config_id
                        && url == raw_url
                        && can_access_run(run, user)
                        && run.finished_sort_key().is_none()
                })
        })
    }

    pub fn get_run_for_user(
        &self,
        user: &User,
        run_id: &str,
        tail_lines: Option<usize>,
    ) -> Result<IdeRunState> {
        let entry = self
            .runs
            .get(run_id)
            .ok_or_else(|| Error::NotFound(format!("IDE run '{run_id}'")))?;
        if !can_access_run(entry.value(), user) {
            return Err(Error::Forbidden(
                "cannot access an IDE run owned by another user".into(),
            ));
        }
        Ok(entry.value().snapshot_with_tail(tail_lines))
    }

    /// Subscribe to real-time SSE output and status frames for `run_id` after
    /// enforcing the same run-owner check as [`Self::get_run_for_user`].
    pub fn subscribe_run_for_user(
        &self,
        user: &User,
        run_id: &str,
    ) -> Result<(IdeRunState, broadcast::Receiver<IdeRunState>)> {
        let entry = self
            .runs
            .get(run_id)
            .ok_or_else(|| Error::NotFound(format!("IDE run '{run_id}'")))?;
        if !can_access_run(entry.value(), user) {
            return Err(Error::Forbidden(
                "cannot access an IDE run owned by another user".into(),
            ));
        }
        let rx = entry.value().events_tx.subscribe();
        let snap = entry.value().snapshot_with_tail(Some(500));
        Ok((snap, rx))
    }

    /// Subscribe to sequence-based delta SSE updates for `run_id`.
    pub fn subscribe_run_deltas_for_user(
        &self,
        user: &User,
        run_id: &str,
    ) -> Result<(IdeRunState, broadcast::Receiver<Arc<IdeRunState>>)> {
        let entry = self
            .runs
            .get(run_id)
            .ok_or_else(|| Error::NotFound(format!("IDE run '{run_id}'")))?;
        if !can_access_run(entry.value(), user) {
            return Err(Error::Forbidden(
                "cannot access an IDE run owned by another user".into(),
            ));
        }
        Ok(entry.value().subscribe_deltas(Some(500)))
    }

    fn accessible_run(&self, user: &User, run_id: &str) -> Result<Arc<ActiveRunHandle>> {
        let entry = self
            .runs
            .get(run_id)
            .ok_or_else(|| Error::NotFound(format!("IDE run '{run_id}'")))?;
        if !can_access_run(entry.value(), user) {
            return Err(Error::Forbidden(
                "cannot access an IDE run owned by another user".into(),
            ));
        }
        Ok(Arc::clone(entry.value()))
    }

    /// The failed tests of an earlier run, for "Rerun Failed Tests". An internal caller
    /// (no user) reads any run.
    fn failed_tests_of(&self, user: Option<&User>, run_id: &str) -> Result<Vec<IdeTestCaseResult>> {
        let handle = match user {
            Some(u) => self.accessible_run(u, run_id)?,
            None => self
                .runs
                .get(run_id)
                .map(|e| Arc::clone(e.value()))
                .ok_or_else(|| Error::NotFound(format!("IDE run '{run_id}'")))?,
        };
        let mut tests = handle.snapshot_with_tail(Some(0)).tests;
        tests.retain(|t| t.status == IdeTestCaseStatus::Failed);
        Ok(tests)
    }

    /// The "Run with Coverage" report of a finished run.
    pub fn coverage_for_user(&self, user: &User, run_id: &str) -> Result<IdeCoverageResp> {
        let report = self
            .accessible_run(user, run_id)?
            .coverage()
            .ok_or_else(|| Error::NotFound(format!("coverage report of IDE run '{run_id}'")))?;
        Ok(IdeCoverageResp {
            run_id: run_id.to_string(),
            report: (*report).clone(),
        })
    }

    /// The last test sessions of `run_id`'s configuration.
    pub fn test_history_for_user(&self, user: &User, run_id: &str) -> Result<IdeTestHistoryResp> {
        Ok(IdeTestHistoryResp {
            sessions: self.test_history.sessions_for(user, run_id)?,
        })
    }

    pub fn test_history_filtered_for_user(
        &self,
        user: &User,
        run_id: &str,
        summary_only: bool,
        session_id: Option<&str>,
        max_bytes: Option<usize>,
    ) -> Result<IdeTestHistoryResp> {
        let sessions = if let Some(target_id) = session_id {
            self.test_history
                .session_detail_for(user, run_id, target_id, max_bytes)?
                .into_iter()
                .collect()
        } else if summary_only {
            self.test_history.sessions_summary_for(user, run_id)?
        } else {
            self.test_history
                .sessions_for_bounded(user, run_id, max_bytes)?
        };
        Ok(IdeTestHistoryResp { sessions })
    }

    pub fn test_history_detail_for_user(
        &self,
        user: &User,
        run_id: &str,
        session_id: &str,
        max_bytes: Option<usize>,
    ) -> Result<crate::types::IdeTestSession> {
        self.test_history
            .session_detail_for(user, run_id, session_id, max_bytes)?
            .ok_or_else(|| Error::NotFound(format!("IDE test history session '{session_id}'")))
    }

    /// The caller's runs of the project `project_key`, newest first, without output or
    /// tests: the IDE's Services list.
    pub fn list_runs_for_user(&self, user: &User, project_key: &str) -> Vec<IdeRunState> {
        let mut runs: Vec<(u64, IdeRunState)> = self
            .runs
            .iter()
            .filter(|e| can_access_run(e.value(), user))
            .filter_map(|e| Some((e.value().seq, e.value().summary_in(project_key)?)))
            .collect();
        runs.sort_by_key(|r| std::cmp::Reverse(r.0));
        runs.into_iter().map(|(_, r)| r).collect()
    }

    pub fn subscribe_run_changes(&self) -> broadcast::Receiver<()> {
        self.run_changes.subscribe()
    }

    /// Stop a run: SIGTERM and a grace period, or `force` (or a second Stop) to kill it now.
    pub async fn stop_run_for_user(
        &self,
        user: &User,
        run_id: &str,
        force: bool,
    ) -> Result<IdeRunState> {
        let snap = {
            let entry = self
                .runs
                .get(run_id)
                .ok_or_else(|| Error::NotFound(format!("IDE run '{run_id}'")))?;
            if !can_access_run(entry.value(), user) {
                return Err(Error::Forbidden(
                    "cannot stop an IDE run owned by another user".into(),
                ));
            }
            entry.value().stop(force)
        };
        evict_finished_runs(&self.runs);
        Ok(snap)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn start_run_for_user<S: SecretAccess + ?Sized>(
        &self,
        pool: &DbPool,
        secrets: &S,
        targets: &TargetManager,
        projects: Option<&ProjectStore>,
        user: Option<&User>,
        req: IdeStartRunReq,
        ssh: Option<IdeSshSpec>,
    ) -> Result<IdeRunState> {
        self.start_run_with_netbridge(pool, secrets, targets, projects, user, req, ssh, None)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn start_run_with_netbridge<S: SecretAccess + ?Sized>(
        &self,
        pool: &DbPool,
        secrets: &S,
        targets: &TargetManager,
        projects: Option<&ProjectStore>,
        user: Option<&User>,
        mut req: IdeStartRunReq,
        ssh: Option<IdeSshSpec>,
        netbridge: Option<Arc<crate::netbridge::NetBridgeLease>>,
    ) -> Result<IdeRunState> {
        req.target.validate()?;
        for pf in &req.project_folders {
            if !pf.is_empty() && !req.target.project_folders.contains(pf) {
                req.target.project_folders.push(pf.clone());
            }
        }
        self.enrich_target_roots(pool, projects, user, &mut req.target)
            .await;

        let saved_config = req.config_id.clone().filter(|_| req.adhoc.is_none());
        let mut cfg = if let Some(adhoc) = req.adhoc {
            adhoc
        } else if let Some(cid) = req.config_id.as_deref().filter(|s| !s.is_empty()) {
            self.resolve_run_config_or_auto(pool, &req.target, cid)
                .await?
        } else {
            return Err(Error::Invalid(
                "start_run requires either config_id or adhoc configuration".into(),
            ));
        };

        for mp in req.maven_profiles {
            if !mp.is_empty() && !cfg.maven_profiles.contains(&mp) {
                cfg.maven_profiles.push(mp);
            }
        }
        for sp in req.spring_profiles {
            if !sp.is_empty() && !cfg.spring_profiles.contains(&sp) {
                cfg.spring_profiles.push(sp);
            }
        }
        if req.skip_tests {
            cfg.skip_tests = true;
        }
        if req.offline {
            cfg.offline = true;
        }
        if req.coverage {
            cfg.coverage = true;
        }
        if let Some(prev) = req.rerun_failed_of.as_deref() {
            let failed = self.failed_tests_of(user, prev)?;
            super::rerun_failed::select_failed(&mut cfg, &failed)?;
        }

        let caller_is_root = user.map(otto_core::auth::root_authority).unwrap_or(true);
        if !caller_is_root {
            validate_run_config_for_non_root(&req.target, &cfg)?;
        }
        let device_id = match req
            .device_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(s) if is_valid_mobile_device_id(s) => Some(s.to_string()),
            Some(_) => {
                return Err(Error::Invalid(
                    "invalid device_id: expected 1..=128 ASCII alphanumeric or [-_.:] characters without a leading '-'".into(),
                ));
            }
            None => None,
        };
        let device_platform = parse_mobile_device_platform(req.device_platform.as_deref())?;

        let inject_device = |env_map: &mut BTreeMap<String, String>| {
            if let Some(ref did) = device_id {
                env_map.insert("OTTO_MOBILE_DEVICE_ID".into(), did.clone());
                match device_platform.as_deref() {
                    Some("android") => {
                        env_map.insert("ANDROID_SERIAL".into(), did.clone());
                    }
                    Some("ios") => {
                        env_map.insert("OTTO_SIMULATOR_UDID".into(), did.clone());
                    }
                    _ => {}
                }
            }
        };

        if cfg.runner == IdeRunnerKind::UnityAttach {
            return Err(Error::Invalid("Attach targets can only be debugged".into()));
        }
        let mut steps: Vec<(IdeRunConfig, BTreeMap<String, String>)> = Vec::new();
        if cfg.runner == IdeRunnerKind::Compound && !cfg.compound_configs.is_empty() {
            for member_id in cfg.compound_configs.iter().take(12) {
                if member_id == &cfg.id {
                    continue;
                }
                let mut member_cfg = self
                    .resolve_run_config_or_auto(pool, &req.target, member_id)
                    .await?;
                if member_cfg.runner == IdeRunnerKind::Compound {
                    continue;
                }
                if !caller_is_root {
                    validate_run_config_for_non_root(&req.target, &member_cfg)?;
                }
                if member_cfg.maven_profiles.is_empty() {
                    member_cfg.maven_profiles = cfg.maven_profiles.clone();
                }
                if member_cfg.spring_profiles.is_empty() {
                    member_cfg.spring_profiles = cfg.spring_profiles.clone();
                }
                member_cfg.skip_tests |= cfg.skip_tests;
                member_cfg.offline |= cfg.offline;
                member_cfg.coverage |= cfg.coverage;
                let (member_proj, mut member_env) = self
                    .build_effective_env_with_loaded(
                        pool,
                        secrets,
                        &req.target,
                        Some(&member_cfg),
                        caller_is_root,
                    )
                    .await?;
                inject_device(&mut member_env);
                apply_project_go_build_tags_to_cfg(&mut member_cfg, &member_proj.go_build_tags);
                steps.push((member_cfg, member_env));
            }
            if steps.is_empty() {
                return Err(Error::Invalid(
                    "compound run configuration contains no runnable steps".into(),
                ));
            }
        } else {
            let (step_proj, mut env_map) = self
                .build_effective_env_with_loaded(
                    pool,
                    secrets,
                    &req.target,
                    Some(&cfg),
                    caller_is_root,
                )
                .await?;
            inject_device(&mut env_map);
            apply_project_go_build_tags_to_cfg(&mut cfg, &step_proj.go_build_tags);
            steps.push((cfg.clone(), env_map));
        }

        let run_id = format!("run_{}", new_id());
        let mut title = if cfg.name.trim().is_empty() {
            format!("{:?}", cfg.runner)
        } else {
            cfg.name.clone()
        };
        if cfg.coverage && !title.contains("(Coverage)") {
            title.push_str(" (Coverage)");
        }
        let started_at = Utc::now().to_rfc3339();
        let seq = self.run_seq.fetch_add(1, Ordering::Relaxed);
        let (stop_tx, stop_rx) = watch::channel(false);
        let (events_tx, _) = broadcast::channel(256);
        let owner_user_id = user.map(|u| u.id.clone()).unwrap_or_default();
        let security_audit = saved_config
            .as_ref()
            .filter(|_| req.target.kind == IdeTargetKind::Local)
            .and_then(|config_id| {
                cfg.env_overrides
                    .get(otto_security::passive::CONFIG_KEY)
                    .map(|url| (req.target.project_key(), config_id.clone(), url.clone()))
            });
        let mut state = RunStateInner::new(run_id.clone(), title, cfg.runner, started_at);
        state.config_id = Some(cfg.id.clone()).filter(|id| !id.is_empty());
        state.project_key = req.target.project_key();
        state.changes = Some(self.run_changes.clone());
        let handle = Arc::new(ActiveRunHandle {
            seq,
            owner_user_id,
            security_audit,
            state: Mutex::new(state),
            stop_tx,
            events_tx,
        });
        let initial = handle.snapshot();
        self.test_history.begin(
            &run_id,
            &handle.owner_user_id,
            &req.target.project_key(),
            &initial.title,
        );
        self.runs.insert(run_id, Arc::clone(&handle));
        evict_finished_runs(&self.runs);
        let _ = self.run_changes.send(());

        let runs_clone = Arc::clone(&self.runs);
        let history = Arc::clone(&self.test_history);
        let targets_clone = targets.clone();
        let target_spec = req.target;
        tokio::spawn(async move {
            execute_run_task(
                runs_clone,
                Arc::clone(&handle),
                targets_clone,
                target_spec,
                ssh,
                steps,
                netbridge,
                stop_rx,
            )
            .await;
            history.record(&handle.snapshot_with_tail(Some(0)));
        });

        Ok(initial)
    }
}

pub(crate) fn is_valid_mobile_device_id(raw: &str) -> bool {
    let s = raw.trim();
    !s.is_empty()
        && s.len() <= 128
        && !s.starts_with('-')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
}

fn can_access_run(handle: &ActiveRunHandle, user: &User) -> bool {
    otto_core::auth::root_authority(user)
        || (!handle.owner_user_id.is_empty() && handle.owner_user_id == user.id)
}

fn apply_project_go_build_tags_to_cfg(cfg: &mut IdeRunConfig, tags: &[String]) {
    if !tags.is_empty()
        && matches!(
            cfg.runner,
            IdeRunnerKind::GoTest | IdeRunnerKind::GoRun | IdeRunnerKind::GoBuild
        )
    {
        crate::lsp_service::merge_go_tags_into_args(&mut cfg.build_flags, tags);
    }
}

fn is_allowed_standard_runner_command(runner: IdeRunnerKind, cmd: &str) -> bool {
    match runner {
        IdeRunnerKind::GoTest | IdeRunnerKind::GoRun | IdeRunnerKind::GoBuild => cmd == "go",
        IdeRunnerKind::CargoTest | IdeRunnerKind::CargoRun => cmd == "cargo",
        IdeRunnerKind::ZigBuild | IdeRunnerKind::ZigRun | IdeRunnerKind::ZigTest => cmd == "zig",
        IdeRunnerKind::Cmake => cmd == "cmake",
        IdeRunnerKind::Ctest => matches!(cmd, "ctest" | "cmake"),
        IdeRunnerKind::CppRun => matches!(cmd, "clang" | "clang++" | "gcc" | "g++" | "sh"),
        IdeRunnerKind::Make => matches!(cmd, "make" | "gmake"),
        IdeRunnerKind::Meson => matches!(cmd, "meson" | "ninja"),
        IdeRunnerKind::Unreal => false,
        IdeRunnerKind::DotnetBuild | IdeRunnerKind::DotnetRun | IdeRunnerKind::DotnetTest => {
            cmd == "dotnet"
        }
        IdeRunnerKind::Python => matches!(cmd, "python" | "python3"),
        IdeRunnerKind::Pytest => matches!(cmd, "pytest" | "python" | "python3"),
        IdeRunnerKind::Node => cmd == "node",
        IdeRunnerKind::Npm => matches!(cmd, "npm" | "pnpm" | "yarn" | "bun"),
        IdeRunnerKind::Vitest => matches!(cmd, "npx" | "vitest" | "pnpm" | "yarn" | "bun"),
        IdeRunnerKind::Jest => matches!(cmd, "npx" | "jest" | "pnpm" | "yarn" | "bun"),
        IdeRunnerKind::Playwright => matches!(cmd, "npx" | "playwright" | "pnpm" | "yarn" | "bun"),
        IdeRunnerKind::Karma => matches!(cmd, "npx" | "ng" | "karma" | "pnpm" | "yarn"),
        IdeRunnerKind::JavaMain => cmd == "java",
        IdeRunnerKind::JavaJunit | IdeRunnerKind::Maven => matches!(cmd, "mvn" | "./mvnw"),
        IdeRunnerKind::Kotest => matches!(cmd, "mvn" | "./mvnw" | "gradle" | "./gradlew"),
        IdeRunnerKind::Gradle => matches!(cmd, "gradle" | "./gradlew"),
        IdeRunnerKind::Shell => matches!(cmd, "bash" | "sh" | "zsh" | "bats"),
        IdeRunnerKind::Xcode => matches!(cmd, "xcodebuild" | "swift"),
        IdeRunnerKind::Flutter => matches!(cmd, "flutter" | "dart"),
        IdeRunnerKind::ReactNative => matches!(cmd, "npx" | "npm" | "yarn" | "pnpm"),
        IdeRunnerKind::Compound => true,
        IdeRunnerKind::Custom | IdeRunnerKind::UnityAttach => false,
    }
}

#[allow(clippy::disallowed_methods)]
pub(super) fn validate_target_confined_subpath(
    target: &IdeTargetSpec,
    raw_subpath: &str,
    field_name: &str,
) -> Result<()> {
    let trimmed = raw_subpath.trim();
    if trimmed.is_empty() || trimmed == "." || trimmed == "./..." || trimmed == "..." {
        return Ok(());
    }
    if trimmed.chars().any(char::is_control) {
        return Err(Error::Invalid(format!(
            "invalid control characters in '{field_name}'"
        )));
    }
    let normalized = trimmed
        .strip_suffix("/...")
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    if normalized.is_empty() || normalized == "." {
        return Ok(());
    }
    if Path::new(normalized)
        .components()
        .any(|c| matches!(c, Component::ParentDir))
    {
        return Err(Error::Forbidden(format!(
            "'{field_name}' cannot traverse outside workspace roots"
        )));
    }

    let mut allowed = vec![target.root.clone()];
    for extra in target.merged_extra_roots() {
        if !extra.trim().is_empty() && !allowed.contains(&extra) {
            allowed.push(extra);
        }
    }

    match target.kind {
        IdeTargetKind::Local => {
            let cand = if normalized.starts_with('~') {
                otto_core::paths::expand_home_strict(normalized).map_err(Error::Forbidden)?
            } else if Path::new(normalized).is_absolute() {
                PathBuf::from(normalized)
            } else {
                Path::new(&target.root).join(normalized)
            };
            let canon = std::fs::canonicalize(&cand)
                .ok()
                .or_else(|| otto_core::secret_paths::canonicalize_prospective(&cand))
                .ok_or_else(|| {
                    Error::Forbidden(format!("'{field_name}' could not be confined to workspace"))
                })?;
            let in_roots = allowed.iter().any(|r| {
                let cr = std::fs::canonicalize(r).unwrap_or_else(|_| PathBuf::from(r));
                canon.starts_with(&cr)
            });
            if !in_roots {
                return Err(Error::Forbidden(format!(
                    "'{field_name}' escapes authorized workspace roots"
                )));
            }
            crate::target::enforce_non_root_path(&canon)?;
            Ok(())
        }
        IdeTargetKind::Ssh => {
            if normalized.starts_with('~') {
                return Err(Error::Forbidden(format!(
                    "'{field_name}' escapes remote workspace roots"
                )));
            }
            if normalized.starts_with('/') {
                let in_roots = allowed.iter().any(|r| {
                    let rt = r.trim().trim_end_matches('/');
                    !rt.is_empty()
                        && (normalized == rt || normalized.starts_with(&format!("{rt}/")))
                });
                if !in_roots {
                    return Err(Error::Forbidden(format!(
                        "'{field_name}' escapes remote workspace roots"
                    )));
                }
            }
            Ok(())
        }
    }
}

pub(super) fn validate_run_config_for_non_root(
    target: &IdeTargetSpec,
    cfg: &IdeRunConfig,
) -> Result<()> {
    if clean_opt(&cfg.sdk_path).is_some() {
        return Err(Error::Forbidden(
            "non-root users cannot override 'sdk_path' on run configurations".into(),
        ));
    }
    if clean_opt(&cfg.before_launch).is_some() {
        return Err(Error::Forbidden(
            "non-root users cannot configure 'before_launch' hooks".into(),
        ));
    }
    if cfg.runner == IdeRunnerKind::Custom {
        return Err(Error::Forbidden(
            "non-root users cannot execute custom command runners".into(),
        ));
    }
    if let Some(cmd) = clean_opt(&cfg.command) {
        if !is_allowed_standard_runner_command(cfg.runner, &cmd) {
            return Err(Error::Forbidden(format!(
                "non-root users cannot override runner binary to '{cmd}'"
            )));
        }
    }
    for k in cfg.env_overrides.keys() {
        if is_dangerous_loader_env_key(k) {
            return Err(Error::Forbidden(format!(
                "non-root users cannot set loader environment variable '{k}'"
            )));
        }
    }
    if let Some(cwd) = clean_opt(&cfg.cwd) {
        validate_target_confined_subpath(target, &cwd, "cwd")?;
    }
    if let Some(tp) = clean_opt(&cfg.target_path) {
        validate_target_confined_subpath(target, &tp, "target_path")?;
    }
    if let Some(ef) = clean_opt(&cfg.env_file) {
        validate_target_confined_subpath(target, &ef, "env_file")?;
    }
    Ok(())
}

pub(crate) fn parse_mobile_device_platform(raw: Option<&str>) -> Result<Option<String>> {
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        Some("ios") => Ok(Some("ios".to_string())),
        Some("android") => Ok(Some("android".to_string())),
        Some(_) => Err(Error::Invalid(
            "invalid device_platform: expected 'ios' or 'android'".into(),
        )),
        None => Ok(None),
    }
}
