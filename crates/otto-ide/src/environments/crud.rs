//! Project environment inspection and persistence (`get_environments` /
//! `update_environment`) for [`super::EnvironmentManager`].

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};

use chrono::Utc;
use otto_core::{Error, Result};
use otto_state::DbPool;

use super::crud_folders::redact_stored_vars;
use super::db_store::{
    clean_opt, discover_global_python_venvs, discover_local_dotenv_files,
    discover_root_python_venvs, is_dangerous_loader_env_key, is_reserved_internal_env_key,
    is_valid_env_key, load_stored_project_env, secret_key_ref, validate_attached_folder_path,
    StoredEnvVar, StoredMobileSdks, RESERVED_GO_BUILD_TAGS_KEY, RESERVED_MOBILE_SDKS_KEY,
    RESERVED_MODULE_GO_BUILD_TAGS_KEY, RESERVED_MODULE_SDKS_KEY, RESERVED_NETBRIDGE_KEY,
};
use super::discovery::discover_run_configs;
use super::module_sdks::{sanitize_module_go_build_tags, sanitize_module_sdks};
use super::{EnvironmentManager, SecretAccess};
use crate::netbridge::sanitize_network_bridge;
use crate::target::TargetManager;
use crate::types::{
    IdeEnvironmentsResp, IdeProjectEnvironment, IdeSshSpec, IdeTargetKind, IdeTargetSpec,
    IdeUpdateEnvironmentReq,
};

/// Whether a non-root `PUT /ide/environments` on a Local target touches a
/// root-only field. Only a real CHANGE counts: the UI echoes the whole loaded
/// env back with a one-field patch (e.g. Go build tags), so a field merely
/// present with its stored value must not need root. `network_bridge` is
/// root-only on Local because only root may Run/Debug there, so a non-root
/// edit would only ever reroute root's processes.
pub(crate) fn local_env_mutation_requires_root(
    raw_obj: Option<&serde_json::Map<String, serde_json::Value>>,
    req: &IdeUpdateEnvironmentReq,
    prev: &IdeProjectEnvironment,
) -> bool {
    let has_key = |keys: &[&str]| raw_obj.is_some_and(|o| keys.iter().any(|k| o.contains_key(*k)));
    fn trimmed_opt(opt: &Option<String>) -> Option<&str> {
        opt.as_deref().map(str::trim).filter(|s| !s.is_empty())
    }

    if has_key(&["env_vars", "vars", "env"]) && req.env_vars != prev.env_vars {
        return true;
    }
    if has_key(&["dotenv_path", "env_file"])
        && trimmed_opt(&req.dotenv_path) != prev.dotenv_path.as_deref()
    {
        return true;
    }
    if has_key(&["inherit_shell_env"])
        && req
            .inherit_shell_env
            .is_some_and(|v| v != prev.inherit_shell_env)
    {
        return true;
    }
    if has_key(&["sdk_path", "sdkPath"]) {
        return true;
    }
    if has_key(&["network_bridge", "networkBridge"])
        && sanitize_network_bridge(req.network_bridge.clone())
            .map_or(true, |nb| nb != prev.network_bridge)
    {
        return true;
    }
    for (key, req_v, prev_v) in [
        (
            "java_home",
            trimmed_opt(&req.java_home),
            prev.java_home.as_deref(),
        ),
        (
            "go_root",
            trimmed_opt(&req.go_root),
            prev.go_root.as_deref(),
        ),
        (
            "rust_toolchain",
            trimmed_opt(&req.rust_toolchain),
            prev.rust_toolchain.as_deref(),
        ),
        (
            "zig_home",
            trimmed_opt(&req.zig_home),
            prev.zig_home.as_deref(),
        ),
        (
            "cpp_toolchain",
            trimmed_opt(&req.cpp_toolchain),
            prev.cpp_toolchain.as_deref(),
        ),
        (
            "kotlin_home",
            trimmed_opt(&req.kotlin_home),
            prev.kotlin_home.as_deref(),
        ),
        (
            "dotnet_root",
            trimmed_opt(&req.dotnet_root),
            prev.dotnet_root.as_deref(),
        ),
        (
            "node_home",
            trimmed_opt(&req.node_home),
            prev.node_home.as_deref(),
        ),
        (
            "python_interpreter",
            trimmed_opt(&req.python_interpreter),
            prev.python_interpreter.as_deref(),
        ),
        (
            "android_home",
            trimmed_opt(&req.android_home),
            prev.android_home.as_deref(),
        ),
        (
            "flutter_root",
            trimmed_opt(&req.flutter_root),
            prev.flutter_root.as_deref(),
        ),
        (
            "xcode_developer_dir",
            trimmed_opt(&req.xcode_developer_dir),
            prev.xcode_developer_dir.as_deref(),
        ),
        (
            "extra_path",
            trimmed_opt(&req.extra_path),
            prev.extra_path.as_deref(),
        ),
    ] {
        if has_key(&[key]) && req_v != prev_v {
            return true;
        }
    }
    has_key(&["module_sdks", "moduleSdks"])
        && req
            .module_sdks
            .as_ref()
            .is_some_and(|m| sanitize_module_sdks(m) != prev.module_sdks)
}

fn validate_environment_update_permissions(
    req: &IdeUpdateEnvironmentReq,
    prev_proj: &IdeProjectEnvironment,
    caller_is_root: bool,
) -> Result<()> {
    if !caller_is_root {
        for (field_name, req_val, prev_val) in [
            (
                "java_home",
                clean_opt(&req.java_home),
                prev_proj.java_home.clone(),
            ),
            (
                "go_root",
                clean_opt(&req.go_root),
                prev_proj.go_root.clone(),
            ),
            (
                "rust_toolchain",
                clean_opt(&req.rust_toolchain),
                prev_proj.rust_toolchain.clone(),
            ),
            (
                "zig_home",
                clean_opt(&req.zig_home),
                prev_proj.zig_home.clone(),
            ),
            (
                "cpp_toolchain",
                clean_opt(&req.cpp_toolchain),
                prev_proj.cpp_toolchain.clone(),
            ),
            (
                "kotlin_home",
                clean_opt(&req.kotlin_home),
                prev_proj.kotlin_home.clone(),
            ),
            (
                "node_home",
                clean_opt(&req.node_home),
                prev_proj.node_home.clone(),
            ),
            (
                "python_interpreter",
                clean_opt(&req.python_interpreter),
                prev_proj.python_interpreter.clone(),
            ),
            (
                "android_home",
                clean_opt(&req.android_home),
                prev_proj.android_home.clone(),
            ),
            (
                "flutter_root",
                clean_opt(&req.flutter_root),
                prev_proj.flutter_root.clone(),
            ),
            (
                "xcode_developer_dir",
                clean_opt(&req.xcode_developer_dir),
                prev_proj.xcode_developer_dir.clone(),
            ),
            (
                "extra_path",
                clean_opt(&req.extra_path),
                prev_proj.extra_path.clone(),
            ),
        ] {
            if let Some(ref next_v) = req_val {
                if Some(next_v.as_str()) != prev_val.as_deref() {
                    return Err(Error::Forbidden(format!(
                        "non-root users cannot override '{field_name}'"
                    )));
                }
            }
        }
        if let Some(ref explicit_sdks) = req.module_sdks {
            let sanitized = sanitize_module_sdks(explicit_sdks);
            if !sanitized.is_empty() && sanitized != prev_proj.module_sdks {
                return Err(Error::Forbidden(
                    "non-root users cannot override 'module_sdks'".into(),
                ));
            }
        }
        if let Some(ref raw_dotenv) = clean_opt(&req.dotenv_path) {
            let mut check_target = req.target.clone();
            if let Some(ref explicit_roots) = req.additional_roots {
                for r in explicit_roots {
                    let tr = r.trim();
                    if !tr.is_empty()
                        && tr != check_target.root
                        && !check_target.additional_roots.iter().any(|x| x == tr)
                    {
                        check_target.additional_roots.push(tr.to_string());
                    }
                }
            }
            super::run_configs::validate_target_confined_subpath(
                &check_target,
                raw_dotenv,
                "dotenv_path",
            )?;
        }
    } else if let Some(ref raw_dotenv) = clean_opt(&req.dotenv_path) {
        if raw_dotenv.chars().any(char::is_control) {
            return Err(Error::Invalid(
                "invalid control characters in 'dotenv_path'".into(),
            ));
        }
    }
    Ok(())
}

impl EnvironmentManager {
    pub async fn get_environments<S: SecretAccess + ?Sized>(
        &self,
        pool: &DbPool,
        secrets: &S,
        targets: &TargetManager,
        target: &IdeTargetSpec,
        ssh: Option<&IdeSshSpec>,
    ) -> Result<IdeEnvironmentsResp> {
        self.get_environments_for_user(pool, secrets, targets, target, ssh, true)
            .await
    }

    pub async fn get_environments_for_user<S: SecretAccess + ?Sized>(
        &self,
        pool: &DbPool,
        secrets: &S,
        targets: &TargetManager,
        target: &IdeTargetSpec,
        ssh: Option<&IdeSshSpec>,
        caller_is_root: bool,
    ) -> Result<IdeEnvironmentsResp> {
        self.get_environments_for_user_with_mode(
            pool,
            secrets,
            targets,
            target,
            ssh,
            caller_is_root,
            false,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn get_environments_for_user_with_mode<S: SecretAccess + ?Sized>(
        &self,
        pool: &DbPool,
        _secrets: &S,
        targets: &TargetManager,
        target: &IdeTargetSpec,
        ssh: Option<&IdeSshSpec>,
        caller_is_root: bool,
        fast_mode: bool,
    ) -> Result<IdeEnvironmentsResp> {
        target.validate()?;
        let project_key = target.project_key();
        let (mut env, stored_vars) = load_stored_project_env(pool, &project_key).await?;
        self.record_snapshot(&project_key, &env, &stored_vars);
        let req_extra = target.merged_extra_roots();
        if !caller_is_root && target.kind == IdeTargetKind::Local {
            env.additional_roots = req_extra;
        } else {
            for extra in req_extra {
                if !extra.is_empty()
                    && extra != target.root
                    && !env.additional_roots.contains(&extra)
                {
                    env.additional_roots.push(extra);
                }
            }
        }
        env.env_vars = redact_stored_vars(&stored_vars);

        let saved_configs = self.list_run_configs(pool, target).await?;

        if fast_mode {
            return Ok(IdeEnvironmentsResp {
                env,
                python_venvs: Vec::new(),
                dotenv_files: Vec::new(),
                configs: saved_configs,
                detected_configs: Vec::new(),
                effective_env: BTreeMap::new(),
                accelerators: Vec::new(),
            });
        }

        let (dotenv_files, python_venvs, detected_configs, accelerators) = match target.kind {
            IdeTargetKind::Local => {
                let target_clone = target.clone();
                let extra_roots = env.additional_roots.clone();
                let data_dir = self.data_dir.clone();
                tokio::task::spawn_blocking(move || {
                    let root = PathBuf::from(&target_clone.root);
                    let dotenvs = discover_local_dotenv_files(&root);
                    let mut venvs = discover_root_python_venvs(&root);
                    let mut seen_paths: HashSet<PathBuf> = venvs
                        .iter()
                        .map(|v| {
                            let p = PathBuf::from(&v.path);
                            std::fs::canonicalize(&p).unwrap_or(p)
                        })
                        .collect();
                    for er in &extra_roots {
                        for mv in discover_root_python_venvs(Path::new(er)) {
                            let p = PathBuf::from(&mv.path);
                            let canon = std::fs::canonicalize(&p).unwrap_or(p);
                            if seen_paths.insert(canon) {
                                venvs.push(mv);
                            }
                        }
                    }
                    for gv in discover_global_python_venvs(&data_dir) {
                        let p = PathBuf::from(&gv.path);
                        let canon = std::fs::canonicalize(&p).unwrap_or(p);
                        if seen_paths.insert(canon) {
                            venvs.push(gv);
                        }
                    }
                    let detected = discover_run_configs(&target_clone, &extra_roots);
                    let accels = crate::notebooks::detect_local_accelerators();
                    (dotenvs, venvs, detected, accels)
                })
                .await
                .map_err(|e| Error::Internal(format!("local environment discovery: {e}")))?
            }
            IdeTargetKind::Ssh => {
                let dotenvs = self
                    .discover_dotenv_files(targets, target, ssh)
                    .await
                    .unwrap_or_default();
                let venvs = self
                    .discover_python_venvs(targets, target, ssh)
                    .await
                    .unwrap_or_default();
                (dotenvs, venvs, Vec::new(), Vec::new())
            }
        };

        let mut configs = saved_configs;
        for det in &detected_configs {
            let duplicate = configs.iter().any(|c| {
                c.id == det.id
                    || (c.runner == det.runner
                        && c.name.eq_ignore_ascii_case(&det.name)
                        && c.cwd == det.cwd)
            });
            if !duplicate {
                configs.push(det.clone());
            }
        }

        let effective_env = self
            .resolve_env_layers(
                &env,
                &stored_vars,
                None::<&S>,
                target,
                None,
                false,
                caller_is_root,
            )
            .await?;

        Ok(IdeEnvironmentsResp {
            env,
            python_venvs,
            dotenv_files,
            configs,
            detected_configs,
            effective_env,
            accelerators,
        })
    }

    pub async fn update_environment<S: SecretAccess + ?Sized>(
        &self,
        pool: &DbPool,
        secrets: &S,
        req: IdeUpdateEnvironmentReq,
    ) -> Result<IdeProjectEnvironment> {
        self.update_environment_for_user(pool, secrets, req, true)
            .await
    }

    pub async fn update_environment_for_user<S: SecretAccess + ?Sized>(
        &self,
        pool: &DbPool,
        secrets: &S,
        req: IdeUpdateEnvironmentReq,
        caller_is_root: bool,
    ) -> Result<IdeProjectEnvironment> {
        req.target.validate()?;
        let project_key = req.target.project_key();
        let (prev_proj, prev_stored) = load_stored_project_env(pool, &project_key).await?;
        validate_environment_update_permissions(&req, &prev_proj, caller_is_root)?;

        let prev_map: BTreeMap<String, StoredEnvVar> = prev_stored
            .into_iter()
            .map(|e| (e.key.clone(), e))
            .collect();

        let mut next_stored = Vec::with_capacity(req.env_vars.len() + 4);
        let mut kept_refs = HashSet::new();

        for item in &req.env_vars {
            let key = item.key.trim().to_string();
            if key.is_empty() || is_reserved_internal_env_key(&key) || !is_valid_env_key(&key) {
                return Err(Error::Invalid(format!(
                    "invalid environment variable name '{key}'"
                )));
            }
            if !caller_is_root && is_dangerous_loader_env_key(&key) {
                return Err(Error::Forbidden(format!(
                    "non-root users cannot set loader environment variable '{key}'"
                )));
            }
            if item.secret {
                let sref = secret_key_ref(&project_key, &key);
                if let Some(val) = item.value.as_deref().filter(|v| !v.is_empty()) {
                    secrets.put_secret(&sref, val).await?;
                    kept_refs.insert(sref.clone());
                    next_stored.push(StoredEnvVar {
                        key,
                        value: None,
                        secret: true,
                        secret_ref: Some(sref),
                    });
                } else if let Some(prev_ref) = prev_map.get(&key).and_then(|p| p.secret_ref.clone())
                {
                    kept_refs.insert(prev_ref.clone());
                    next_stored.push(StoredEnvVar {
                        key,
                        value: None,
                        secret: true,
                        secret_ref: Some(prev_ref),
                    });
                } else {
                    next_stored.push(StoredEnvVar {
                        key,
                        value: None,
                        secret: true,
                        secret_ref: None,
                    });
                }
            } else {
                next_stored.push(StoredEnvVar {
                    key,
                    value: Some(item.value.clone().unwrap_or_default()),
                    secret: false,
                    secret_ref: None,
                });
            }
        }

        for old in prev_map.values() {
            if let Some(r) = &old.secret_ref {
                if !kept_refs.contains(r) {
                    let _ = secrets.delete_secret(r).await;
                }
            }
        }

        let inherit_shell_env = req.inherit_shell_env.unwrap_or(prev_proj.inherit_shell_env);
        let roots_writable = caller_is_root || req.target.kind != IdeTargetKind::Local;
        let next_roots = match &req.additional_roots {
            Some(explicit_roots) if roots_writable => {
                let mut validated = Vec::new();
                for r in explicit_roots {
                    if r.trim().is_empty() || r.trim() == req.target.root {
                        continue;
                    }
                    let norm = validate_attached_folder_path(&req.target, r)?;
                    if norm != req.target.root && !validated.contains(&norm) {
                        validated.push(norm);
                    }
                }
                validated
            }
            // Non-root Local callers only ever see their RBAC-filtered roots, so
            // echoing them back must not drop the stored ones; folders change
            // through `/ide/projects/folders` instead.
            _ => prev_proj.additional_roots,
        };

        let next_module_sdks = if caller_is_root {
            match &req.module_sdks {
                Some(explicit_map) => sanitize_module_sdks(explicit_map),
                None => prev_proj.module_sdks,
            }
        } else {
            prev_proj.module_sdks
        };
        if !next_module_sdks.is_empty() {
            let encoded = serde_json::to_string(&next_module_sdks)
                .map_err(|e| Error::Internal(format!("serialize module_sdks: {e}")))?;
            next_stored.push(StoredEnvVar {
                key: RESERVED_MODULE_SDKS_KEY.into(),
                value: Some(encoded),
                secret: false,
                secret_ref: None,
            });
        }

        let next_go_build_tags = match &req.go_build_tags {
            Some(raw_tags) => crate::lsp_service::validate_go_build_tags(raw_tags)?,
            None => prev_proj.go_build_tags,
        };
        if !next_go_build_tags.is_empty() {
            let encoded = serde_json::to_string(&next_go_build_tags)
                .map_err(|e| Error::Internal(format!("serialize go_build_tags: {e}")))?;
            next_stored.push(StoredEnvVar {
                key: RESERVED_GO_BUILD_TAGS_KEY.into(),
                value: Some(encoded),
                secret: false,
                secret_ref: None,
            });
        }

        let next_module_go_build_tags = match &req.module_go_build_tags {
            Some(raw_map) => sanitize_module_go_build_tags(raw_map)?,
            None => prev_proj.module_go_build_tags,
        };
        if !next_module_go_build_tags.is_empty() {
            let encoded = serde_json::to_string(&next_module_go_build_tags)
                .map_err(|e| Error::Internal(format!("serialize module_go_build_tags: {e}")))?;
            next_stored.push(StoredEnvVar {
                key: RESERVED_MODULE_GO_BUILD_TAGS_KEY.into(),
                value: Some(encoded),
                secret: false,
                secret_ref: None,
            });
        }

        let next_network_bridge = match req.network_bridge {
            Some(explicit_nb) => sanitize_network_bridge(Some(explicit_nb))?,
            None => prev_proj.network_bridge,
        };
        if let Some(ref nb) = next_network_bridge {
            let encoded = serde_json::to_string(nb)
                .map_err(|e| Error::Internal(format!("serialize network_bridge: {e}")))?;
            next_stored.push(StoredEnvVar {
                key: RESERVED_NETBRIDGE_KEY.into(),
                value: Some(encoded),
                secret: false,
                secret_ref: None,
            });
        }

        let next_mobile_sdks = if caller_is_root {
            StoredMobileSdks {
                android_home: clean_opt(&req.android_home),
                flutter_root: clean_opt(&req.flutter_root),
                xcode_developer_dir: clean_opt(&req.xcode_developer_dir),
                zig_home: clean_opt(&req.zig_home),
                cpp_toolchain: clean_opt(&req.cpp_toolchain),
                kotlin_home: clean_opt(&req.kotlin_home),
                dotnet_root: clean_opt(&req.dotnet_root),
            }
        } else {
            StoredMobileSdks {
                android_home: prev_proj.android_home.clone(),
                flutter_root: prev_proj.flutter_root.clone(),
                xcode_developer_dir: prev_proj.xcode_developer_dir.clone(),
                zig_home: prev_proj.zig_home.clone(),
                cpp_toolchain: prev_proj.cpp_toolchain.clone(),
                kotlin_home: prev_proj.kotlin_home.clone(),
                dotnet_root: prev_proj.dotnet_root.clone(),
            }
        };
        if next_mobile_sdks.android_home.is_some()
            || next_mobile_sdks.flutter_root.is_some()
            || next_mobile_sdks.xcode_developer_dir.is_some()
            || next_mobile_sdks.zig_home.is_some()
            || next_mobile_sdks.cpp_toolchain.is_some()
            || next_mobile_sdks.kotlin_home.is_some()
            || next_mobile_sdks.dotnet_root.is_some()
        {
            let encoded = serde_json::to_string(&next_mobile_sdks)
                .map_err(|e| Error::Internal(format!("serialize mobile_sdks: {e}")))?;
            next_stored.push(StoredEnvVar {
                key: RESERVED_MOBILE_SDKS_KEY.into(),
                value: Some(encoded),
                secret: false,
                secret_ref: None,
            });
        }

        let java_home_db = if caller_is_root {
            clean_opt(&req.java_home)
        } else {
            prev_proj.java_home
        };
        let go_root_db = if caller_is_root {
            clean_opt(&req.go_root)
        } else {
            prev_proj.go_root
        };
        let rust_toolchain_db = if caller_is_root {
            clean_opt(&req.rust_toolchain)
        } else {
            prev_proj.rust_toolchain
        };
        let node_home_db = if caller_is_root {
            clean_opt(&req.node_home)
        } else {
            prev_proj.node_home
        };
        let python_interpreter_db = if caller_is_root {
            clean_opt(&req.python_interpreter)
        } else {
            prev_proj.python_interpreter
        };
        let extra_path_db = if caller_is_root {
            clean_opt(&req.extra_path)
        } else {
            prev_proj.extra_path
        };

        let env_vars_json = serde_json::to_string(&next_stored)
            .map_err(|e| Error::Internal(format!("serialize env_vars_json: {e}")))?;
        let roots_json = serde_json::to_string(&next_roots)
            .map_err(|e| Error::Internal(format!("serialize additional_roots_json: {e}")))?;
        let now = Utc::now().to_rfc3339();

        sqlx::query(
            r#"INSERT INTO ide_project_environments (
                   project_key, target_kind, root_path, connection_id,
                   java_home, go_root, rust_toolchain, node_home,
                   python_interpreter, dotenv_path, extra_path, env_vars_json,
                   additional_roots_json, inherit_shell_env, updated_at
               ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
               ON CONFLICT(project_key) DO UPDATE SET
                   target_kind = excluded.target_kind,
                   root_path = excluded.root_path,
                   connection_id = excluded.connection_id,
                   java_home = excluded.java_home,
                   go_root = excluded.go_root,
                   rust_toolchain = excluded.rust_toolchain,
                   node_home = excluded.node_home,
                   python_interpreter = excluded.python_interpreter,
                   dotenv_path = excluded.dotenv_path,
                   extra_path = excluded.extra_path,
                   env_vars_json = excluded.env_vars_json,
                   additional_roots_json = excluded.additional_roots_json,
                   inherit_shell_env = excluded.inherit_shell_env,
                   updated_at = excluded.updated_at"#,
        )
        .bind(&project_key)
        .bind(req.target.kind.as_str())
        .bind(&req.target.root)
        .bind(&req.target.connection_id)
        .bind(java_home_db)
        .bind(go_root_db)
        .bind(rust_toolchain_db)
        .bind(node_home_db)
        .bind(python_interpreter_db)
        .bind(clean_opt(&req.dotenv_path))
        .bind(extra_path_db)
        .bind(&env_vars_json)
        .bind(&roots_json)
        .bind(i32::from(inherit_shell_env))
        .bind(&now)
        .execute(pool)
        .await
        .map_err(|e| Error::Internal(format!("upsert ide_project_environments: {e}")))?;

        self.get_project_env(pool, &req.target).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::IdeEnvVarEntry;

    fn guard(body: serde_json::Value, prev: &IdeProjectEnvironment) -> bool {
        let req: IdeUpdateEnvironmentReq = serde_json::from_value(body.clone()).unwrap();
        local_env_mutation_requires_root(body.as_object(), &req, prev)
    }

    #[test]
    fn echoing_the_stored_env_with_a_build_tag_patch_needs_no_root() {
        let prev = IdeProjectEnvironment {
            java_home: Some("/opt/jdk".into()),
            inherit_shell_env: false,
            env_vars: vec![IdeEnvVarEntry {
                key: "TOKEN".into(),
                value: None,
                secret: true,
                has_secret: true,
            }],
            ..Default::default()
        };
        let mut body = serde_json::to_value(&prev).unwrap();
        body["target"] = serde_json::json!({ "kind": "local", "root": "/w" });
        body["go_build_tags"] = serde_json::json!(["integration"]);
        assert!(!guard(body.clone(), &prev));

        body["java_home"] = serde_json::json!("/evil/jdk");
        assert!(
            guard(body.clone(), &prev),
            "a changed SDK home is root-only"
        );

        body["java_home"] = serde_json::json!("/opt/jdk");
        body["network_bridge"] = serde_json::json!({
            "enabled": true,
            "host_mappings": [{ "from_host": "localhost", "from_port": 5432, "to_host": "x.example", "to_port": 5432 }],
        });
        assert!(
            guard(body, &prev),
            "a Local network bridge edit is root-only"
        );
    }
}
