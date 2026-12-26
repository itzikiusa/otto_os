//! Cluster registry service: CRUD over `k8s_clusters`, kubeconfig context
//! discovery, YAML import, connectivity test and the capability probe.
//!
//! Invariants (contract §0, §1, §3.1):
//! - Otto **never writes** the user's `~/.kube/config`; discovery only reads
//!   `contexts[]` + `clusters[].cluster.server` out of `kubectl config view -o json`
//!   (which itself omits certificate/token data) — no secrets are returned.
//! - Imported YAML lands in `<data_dir>/kube/<id>.yaml` with mode 0600 and is
//!   validated by kubectl BEFORE the row is created; the file is removed when
//!   the row is deleted (`imported` / `eks` sources only).
//! - Every kubectl call for a cluster goes through [`kubectl_for`], which builds
//!   the §4.1 base flags and, for `eks` clusters, injects the linked AWS
//!   account's environment so the kubeconfig's `aws eks get-token` exec plugin
//!   can authenticate.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use otto_core::domain::{Environment, User};
use otto_core::event::Event;
use otto_core::secrets::SecretStore;
use otto_core::signin::SigninSource;
use otto_core::{new_id, Error, Id, Result};
use otto_state::{
    DbPool, K8sCluster, K8sClusterPatch, K8sClusterSource, K8sClustersRepo, NewK8sCluster,
};
use serde::{Deserialize, Serialize};

/// The per-cluster lock [`Clusters::update`] holds.
static UPDATE_LOCKS: otto_core::keyed_lock::KeyedLocks<Id> =
    otto_core::keyed_lock::KeyedLocks::new();
use serde_json::{json, Value};
use sqlx::Row;

use crate::cli::{self, Kubectl};
use crate::gate::{through_signin, Reader};
use crate::install::{self, Tool};
use crate::K8sCtx;

/// Max accepted size of a pasted kubeconfig.
const IMPORT_MAX_BYTES: usize = 1024 * 1024;

/// `POST /k8s/clusters` body (contract §3.1 `UpsertK8sClusterReq`).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct UpsertK8sClusterReq {
    pub name: String,
    /// Only `kubeconfig` is accepted here; `imported` comes from `/import`,
    /// `eks` from the AWS module.
    #[serde(default)]
    pub source: Option<String>,
    pub kubeconfig_path: Option<String>,
    pub context_name: String,
    pub default_namespace: Option<String>,
    pub environment: Option<Environment>,
    pub color: Option<String>,
    /// Namespaces to offer in the picker even when the cluster forbids
    /// listing them (persisted on the row; lowercased + deduped on save).
    #[serde(default)]
    pub known_namespaces: Option<Vec<String>>,
}

/// Normalise a namespace list: trim, lowercase, drop blanks, dedupe, sort.
pub fn normalise_namespaces(list: &[String]) -> Vec<String> {
    let mut v: Vec<String> = list
        .iter()
        .map(|n| n.trim().to_ascii_lowercase())
        .filter(|n| !n.is_empty())
        .collect();
    v.sort();
    v.dedup();
    v
}

/// `PATCH /k8s/clusters/{id}` body — every field optional; `""` clears the
/// nullable strings.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct PatchK8sClusterReq {
    pub expected_updated_at: Option<DateTime<Utc>>,
    pub name: Option<String>,
    pub kubeconfig_path: Option<String>,
    pub context_name: Option<String>,
    pub default_namespace: Option<String>,
    pub environment: Option<Environment>,
    pub color: Option<String>,
    #[serde(default)]
    pub known_namespaces: Option<Vec<String>>,
    /// A full replacement kubeconfig for an `imported` (pasted) cluster. Blank
    /// or absent keeps the stored file. Validated like an import, then swapped
    /// in atomically under the same `<data_dir>/kube/<id>.yaml` (the id — and
    /// everything keyed by it — survives). Never echoed back.
    #[serde(default)]
    pub kubeconfig_yaml: Option<String>,
}

/// `POST /k8s/discover` body: the contexts of a kubeconfig that is not saved
/// yet — pasted YAML, or a file path — so the Edit dialog can offer the NEW
/// file's contexts before a replace. Exactly one of the two.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewKubeconfigReq {
    #[serde(default)]
    pub kubeconfig_yaml: Option<String>,
    #[serde(default)]
    pub kubeconfig_path: Option<String>,
}

/// `POST /k8s/clusters/import` body.
#[derive(Debug, Clone, Deserialize)]
pub struct ImportK8sClusterReq {
    pub name: String,
    pub kubeconfig_yaml: String,
    pub context_name: Option<String>,
    pub default_namespace: Option<String>,
    pub environment: Option<Environment>,
    pub color: Option<String>,
}

/// One entry of `GET /k8s/discover`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoveredContext {
    pub name: String,
    pub cluster: String,
    pub user: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
    pub kubeconfig_path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server: Option<String>,
    /// `true` for the file's `current-context`.
    pub current: bool,
}

/// `POST /k8s/clusters/{id}/test` response.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct K8sTestResp {
    pub ok: bool,
    pub latency_ms: u64,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_version: Option<String>,
}

/// `GET /k8s/clusters/{id}/capabilities` response (also the cached JSON).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct K8sCapabilities {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_version: Option<String>,
    pub metrics_server: bool,
    pub argo_rollouts: bool,
    pub argocd: bool,
    pub checked_at: DateTime<Utc>,
}

fn clean(s: Option<String>) -> Option<String> {
    s.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

/// Namespace names are DNS-1123 labels — always lowercase. Users type them
/// (and WebKit auto-capitalizes the first letter), so a stored "Mscasino"
/// makes every namespaced request 403 for a namespace that doesn't exist.
fn clean_ns(s: Option<String>) -> Option<String> {
    clean(s).map(|v| v.to_ascii_lowercase())
}

/// `~` / `~/x` → home-relative absolute path ([`otto_core::paths::expand_tilde`]
/// as a `PathBuf`).
pub fn expand_tilde(p: &str) -> PathBuf {
    PathBuf::from(otto_core::paths::expand_tilde(p))
}

/// Program path for kubectl: located binary, else bare `kubectl` (PATH).
pub fn kubectl_program(data_dir: &Path) -> String {
    install::locate(Tool::Kubectl, data_dir)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_else(|| "kubectl".to_string())
}

/// Build the kubectl handle for a cluster (base flags + AWS env for `eks`).
///
/// `eks` clusters use the cached-token kubeconfig overlay when one is fresh
/// (see [`crate::eks_token`]) — no `aws eks get-token` process and no
/// Keychain read per call; otherwise the AWS env is injected and, when the
/// plugin can be run once here, a new overlay is minted for the next calls.
///
/// A cluster that uses a sign-in gets a kubeconfig through [`crate::gate`].
pub async fn kubectl_for(ctx: &dyn K8sCtx, cluster: &K8sCluster) -> Result<Kubectl> {
    let program = kubectl_program(ctx.data_dir());
    if let Some(path) = crate::eks_token::cached(cluster) {
        // KS-2: a cached token can outlive the credentials that minted it (SSO
        // re-login, rotated keys). On "Unauthorized" the runner drops it and
        // retries once with a handle built from scratch (fresh mint).
        let data_dir = ctx.data_dir().to_path_buf();
        let pool = ctx.pool();
        let secrets = Arc::clone(ctx.secrets());
        let signins = ctx.signins();
        let cluster2 = cluster.clone();
        let reauth = crate::cli::Reauth(Arc::new(move || {
            let (data_dir, pool, secrets, signins, cluster) = (
                data_dir.clone(),
                pool.clone(),
                Arc::clone(&secrets),
                signins.clone(),
                cluster2.clone(),
            );
            let fut: crate::BoxFut<'static, Result<Kubectl>> = Box::pin(async move {
                crate::eks_token::forget(cluster.id.as_str(), &data_dir);
                kubectl_fresh_parts(&data_dir, &pool, &secrets, signins, &cluster).await
            });
            fut
        }));
        let cluster = with_kubeconfig(cluster, &path);
        let cluster = through_signin(
            ctx.signins(),
            &program,
            ctx.data_dir(),
            &cluster,
            &[],
            Reader::Kubectl,
        )
        .await?;
        return Ok(Kubectl::new(program, &cluster, vec![]).with_reauth(reauth));
    }
    kubectl_fresh_parts(
        ctx.data_dir(),
        &ctx.pool(),
        ctx.secrets(),
        ctx.signins(),
        cluster,
    )
    .await
}

/// [`kubectl_for`] without the cached-overlay shortcut: inject the AWS env and
/// mint (or skip) an overlay now.
async fn kubectl_fresh_parts(
    data_dir: &Path,
    pool: &DbPool,
    secrets: &Arc<dyn SecretStore>,
    signins: Option<Arc<dyn SigninSource>>,
    cluster: &K8sCluster,
) -> Result<Kubectl> {
    let program = kubectl_program(data_dir);
    let env = aws_env_for_parts(pool, secrets, cluster).await?;
    // `Err`: the context's credential plugin is not allow-listed (S11-303) —
    // no kubectl runs for this cluster at all.
    let cluster = match crate::eks_token::overlay_for(&program, cluster, &env, data_dir).await? {
        Some(path) => with_kubeconfig(cluster, &path),
        None => cluster.clone(),
    };
    let reader = Reader::Kubectl;
    let cluster = through_signin(signins, &program, data_dir, &cluster, &env, reader).await?;
    Ok(Kubectl::new(program, &cluster, env))
}

/// S11-303: the kubeconfig exec-plugin allow-list
/// ([`otto_core::kubeconfig_policy`]) over kubeconfig YAML. With `context`,
/// only that context's user is checked (every user if it is missing).
pub fn check_kubeconfig_yaml(yaml: &str, context: Option<&str>) -> Result<()> {
    if yaml.len() as u64 > KUBECONFIG_MAX_BYTES {
        return Err(Error::Invalid("kubeconfig exceeds the size limit".into()));
    }
    let cfg: Value = serde_yaml::from_str(yaml)
        .map_err(|e| Error::Invalid(format!("kubeconfig is not valid YAML: {e}")))?;
    otto_core::kubeconfig_policy::check_kubeconfig(&cfg, context).map_err(Error::Invalid)
}

/// Largest kubeconfig file Otto reads (a real one is a few KiB; imported
/// YAML is capped at [`IMPORT_MAX_BYTES`]).
const KUBECONFIG_MAX_BYTES: u64 = 4 * IMPORT_MAX_BYTES as u64;

/// The canonical form of a kubeconfig file Otto is about to read: it must
/// exist, resolve (symlinks included) to a REGULAR file — never a dir, FIFO
/// or device, which `read_to_string` would block on or misread — and fit
/// [`KUBECONFIG_MAX_BYTES`].
fn readable_kubeconfig(path: &Path) -> Result<PathBuf> {
    let canonical = std::fs::canonicalize(path).map_err(|e| {
        Error::Invalid(format!(
            "kubeconfig file not found: {} ({e})",
            path.display()
        ))
    })?;
    let meta = std::fs::metadata(&canonical)
        .map_err(|e| Error::Invalid(format!("kubeconfig {}: {e}", path.display())))?;
    if !meta.is_file() {
        return Err(Error::Invalid(format!(
            "kubeconfig {} is not a regular file",
            path.display()
        )));
    }
    if meta.len() > KUBECONFIG_MAX_BYTES {
        return Err(Error::Invalid(format!(
            "kubeconfig {} is too large to check",
            path.display()
        )));
    }
    Ok(canonical)
}

/// A kubeconfig path a person typed (cluster add / re-point), validated
/// before anything reads it. Only root authority reaches the two callers
/// (`add` needs `require_setup_authority`; `update` refuses a path change
/// from anyone else), so the path is chosen on purpose — kubeconfigs live
/// anywhere, not only in `~/.kube`. What it rules out is a path that is not
/// a kubeconfig at all: `~` is expanded, the target must be a readable
/// regular file under the size cap ([`readable_kubeconfig`]), and it must
/// not resolve into Otto's own data dir (`otto.db`, Keychain-backed
/// overlays, imported kubeconfigs Otto manages itself).
///
/// Returns the EXPANDED (not canonical) path: that is what is stored, so a
/// non-root resubmitting the same form value still compares equal.
pub fn validated_kubeconfig_path(raw: &str, data_dir: &Path) -> Result<PathBuf> {
    let expanded = expand_tilde(raw.trim());
    let canonical = readable_kubeconfig(&expanded)?;
    let data = std::fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
    if canonical.starts_with(&data) {
        return Err(Error::Invalid(format!(
            "kubeconfig {raw} is inside Otto's data directory; use /k8s/clusters/import for a pasted kubeconfig"
        )));
    }
    Ok(expanded)
}

/// [`check_kubeconfig_yaml`] over a kubeconfig file on disk (a validated
/// user path, or a stored one Otto wrote itself).
pub fn check_kubeconfig_file(path: &Path, context: Option<&str>) -> Result<()> {
    check_kubeconfig_yaml(&read_kubeconfig(path)?, context)
}

/// The text of a kubeconfig file, through the [`readable_kubeconfig`] gate.
fn read_kubeconfig(path: &Path) -> Result<String> {
    let canonical = readable_kubeconfig(path)?;
    use std::io::Read;
    let mut text = String::new();
    std::fs::File::open(&canonical)
        .and_then(|file| {
            file.take(KUBECONFIG_MAX_BYTES + 1)
                .read_to_string(&mut text)
        })
        .map_err(|e| Error::Invalid(format!("kubeconfig {}: {e}", path.display())))?;
    Ok(text)
}

/// Contexts of kubeconfig YAML (names, clusters, servers, namespaces only —
/// [`parse_config_view`] never reads key/cert/token material). The error
/// never quotes the YAML.
pub fn contexts_from_yaml(yaml: &str, kubeconfig_path: &str) -> Result<Vec<DiscoveredContext>> {
    if yaml.len() as u64 > KUBECONFIG_MAX_BYTES {
        return Err(Error::Invalid("kubeconfig exceeds the size limit".into()));
    }
    let v: Value = serde_yaml::from_str(yaml)
        .map_err(|e| Error::Invalid(format!("kubeconfig is not valid YAML: {e}")))?;
    Ok(parse_config_view(&v, kubeconfig_path))
}

/// `POST /k8s/discover` — the contexts of a kubeconfig not saved yet (the Edit
/// dialog's "Replace kubeconfig…"). Pasted YAML is checked against the
/// exec-plugin allow-list like an import (every user), so a refused plugin
/// shows before the save; a path goes through [`validated_kubeconfig_path`].
/// Root only, like discovery. Nothing is written and no kubectl runs.
pub async fn preview_contexts(
    data_dir: &Path,
    req: PreviewKubeconfigReq,
) -> Result<Vec<DiscoveredContext>> {
    let yaml = req.kubeconfig_yaml.filter(|y| !y.trim().is_empty());
    let path = clean(req.kubeconfig_path);
    let data_dir = data_dir.to_path_buf();
    match (yaml, path) {
        (Some(yaml), None) => {
            if yaml.trim().len() > IMPORT_MAX_BYTES {
                return Err(Error::PayloadTooLarge(
                    "kubeconfig_yaml exceeds 1 MiB".into(),
                ));
            }
            tokio::task::spawn_blocking(move || {
                let yaml = yaml.trim();
                check_kubeconfig_yaml(yaml, None)?;
                contexts_from_yaml(yaml, "")
            })
            .await
            .map_err(|e| Error::Internal(format!("kubeconfig preview task: {e}")))?
        }
        (None, Some(raw)) => tokio::task::spawn_blocking(move || {
            let abs = validated_kubeconfig_path(&raw, &data_dir)?;
            contexts_from_yaml(&read_kubeconfig(&abs)?, &abs.to_string_lossy())
        })
        .await
        .map_err(|e| Error::Internal(format!("kubeconfig preview task: {e}")))?,
        _ => Err(Error::Invalid(
            "send exactly one of kubeconfig_yaml or kubeconfig_path".into(),
        )),
    }
}

/// `cluster` pointed at another kubeconfig file (same context name).
fn with_kubeconfig(cluster: &K8sCluster, path: &Path) -> K8sCluster {
    let mut c = cluster.clone();
    c.kubeconfig_path = Some(path.to_string_lossy().into_owned());
    c
}

/// AWS credential environment for an `eks`-source cluster (contract §1 "Auth
/// injection"): profile accounts ⇒ `AWS_PROFILE`; access-key accounts ⇒ the
/// three `AWS_*` credential vars read from the Keychain (`aws-<id>`); the
/// account's custom `endpoint_url` too. Built by the same
/// [`otto_core::aws_env::build_aws_env`] otto-aws uses. Empty for every other
/// source or when the linked account is gone (FK set NULL). Spawns apply it
/// through [`otto_core::aws_env::apply_aws_env`], which first removes
/// [`otto_core::aws_env::AWS_ENV_REMOVE`] from the inherited environment.
pub async fn aws_env_for(ctx: &dyn K8sCtx, cluster: &K8sCluster) -> Result<Vec<(String, String)>> {
    aws_env_for_parts(&ctx.pool(), ctx.secrets(), cluster).await
}

async fn aws_env_for_parts(
    pool: &DbPool,
    secrets: &Arc<dyn SecretStore>,
    cluster: &K8sCluster,
) -> Result<Vec<(String, String)>> {
    if cluster.source != K8sClusterSource::Eks {
        return Ok(vec![]);
    }
    let Some(account_id) = cluster.aws_account_id.as_deref() else {
        return Ok(vec![]);
    };
    let row = sqlx::query(
        "SELECT auth_mode, profile, region, params_json, secret_ref FROM aws_accounts WHERE id = ?",
    )
    .bind(account_id)
    .fetch_optional(pool)
    .await
    .map_err(|e| Error::Internal(format!("aws account lookup: {e}")))?;
    let Some(row) = row else {
        return Ok(vec![]);
    };
    let auth_mode: String = row.get("auth_mode");
    let profile: Option<String> = row.get("profile");
    let region: String = row.get("region");
    let params: Value =
        serde_json::from_str(&row.get::<String, _>("params_json")).unwrap_or(Value::Null);
    let secret_ref: Option<String> = row.get("secret_ref");
    let secret = match &secret_ref {
        Some(r) => otto_core::secrets::get_async(secrets, r).await?,
        None => None,
    };
    Ok(aws_env_from_row(
        &auth_mode,
        profile.as_deref(),
        &region,
        &params,
        secret.as_deref(),
    ))
}

/// Pure half of [`aws_env_for`] — `params` / `secret_json` are the ACCOUNT's
/// `params_json` and Keychain payload. Access keys are passed only when both
/// halves are present (a partial pair can only fail the CLI's auth anyway).
pub fn aws_env_from_row(
    auth_mode: &str,
    profile: Option<&str>,
    region: &str,
    params: &Value,
    secret_json: Option<&str>,
) -> Vec<(String, String)> {
    use otto_core::aws_env::{AwsEnvAuth, AwsStaticCreds};
    let endpoint_url = params.get("endpoint_url").and_then(Value::as_str);
    if auth_mode == "profile" {
        return otto_core::aws_env::build_aws_env(
            AwsEnvAuth::Profile(profile),
            region,
            endpoint_url,
        );
    }
    let secret: Value = secret_json
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or(Value::Null);
    let creds = params
        .get("access_key_id")
        .and_then(Value::as_str)
        .filter(|k| !k.is_empty())
        .zip(secret.get("secret_access_key").and_then(Value::as_str))
        .map(|(key_id, secret_key)| AwsStaticCreds {
            access_key_id: key_id.to_string(),
            secret_access_key: secret_key.to_string(),
            session_token: secret
                .get("session_token")
                .and_then(Value::as_str)
                .map(str::to_string),
        });
    otto_core::aws_env::build_aws_env(AwsEnvAuth::AccessKeys(creds.as_ref()), region, endpoint_url)
}

/// The registry service — thin wrapper over the repo + kubectl.
pub struct Clusters<'a> {
    ctx: &'a dyn K8sCtx,
    repo: K8sClustersRepo,
}

impl<'a> Clusters<'a> {
    pub fn new(ctx: &'a dyn K8sCtx) -> Self {
        Self {
            ctx,
            repo: K8sClustersRepo::new(ctx.pool()),
        }
    }

    pub fn repo(&self) -> &K8sClustersRepo {
        &self.repo
    }

    fn kube_dir(&self) -> PathBuf {
        self.ctx.data_dir().join("kube")
    }

    fn broadcast(&self, id: &Id, deleted: bool) {
        let _ = self.ctx.events().send(Event::K8sClusterUpdated {
            cluster_id: id.clone(),
            deleted,
        });
    }

    pub async fn list(&self) -> Result<Vec<K8sCluster>> {
        self.repo.list().await
    }

    pub async fn get(&self, id: &Id) -> Result<K8sCluster> {
        self.repo.get(id).await
    }

    /// `POST /k8s/clusters` — register an existing kubeconfig context.
    pub async fn create(&self, user: &User, req: UpsertK8sClusterReq) -> Result<K8sCluster> {
        crate::access::require_setup_authority(user)?;
        let name = req.name.trim().to_string();
        if name.is_empty() {
            return Err(Error::Invalid("name is required".into()));
        }
        if let Some(src) = clean(req.source.clone()) {
            if src != "kubeconfig" {
                return Err(Error::Invalid(
                    "source must be 'kubeconfig' here — use /k8s/clusters/import for pasted YAML or the AWS module for EKS".into(),
                ));
            }
        }
        let context_name = req.context_name.trim().to_string();
        if context_name.is_empty() {
            return Err(Error::Invalid("context_name is required".into()));
        }
        let kubeconfig_path = match clean(req.kubeconfig_path) {
            Some(p) => {
                let data_dir = self.ctx.data_dir().to_path_buf();
                let ctx_name = context_name.clone();
                let abs = tokio::task::spawn_blocking(move || -> Result<PathBuf> {
                    let abs = validated_kubeconfig_path(&p, &data_dir)?;
                    // S11-303: refuse a context whose credential plugin is not
                    // allow-listed before the row exists.
                    check_kubeconfig_file(&abs, Some(&ctx_name))?;
                    Ok(abs)
                })
                .await
                .map_err(|e| Error::Internal(format!("kubeconfig check task: {e}")))??;
                Some(abs.to_string_lossy().to_string())
            }
            None => None,
        };
        let id = new_id();
        let c = self
            .repo
            .create(NewK8sCluster {
                id,
                name,
                source: K8sClusterSource::Kubeconfig,
                kubeconfig_path,
                context_name,
                default_namespace: clean_ns(req.default_namespace),
                aws_account_id: None,
                environment: req.environment.unwrap_or_default(),
                color: clean(req.color),
                params: match &req.known_namespaces {
                    Some(list) => json!({"known_namespaces": normalise_namespaces(list)}),
                    None => json!({}),
                },
                created_by: Some(user.id.clone()),
            })
            .await?;
        crate::access::initialize(&self.ctx.pool(), user, &c.id).await?;
        self.broadcast(&c.id, false);
        Ok(c)
    }

    /// `POST /k8s/clusters/import` — persist pasted YAML as an Otto-owned
    /// kubeconfig, validated by kubectl before the row exists.
    pub async fn import(&self, user: &User, req: ImportK8sClusterReq) -> Result<K8sCluster> {
        crate::access::require_setup_authority(user)?;
        let name = req.name.trim().to_string();
        if name.is_empty() {
            return Err(Error::Invalid("name is required".into()));
        }
        let yaml = req.kubeconfig_yaml.trim();
        if yaml.is_empty() {
            return Err(Error::Invalid("kubeconfig_yaml is required".into()));
        }
        if yaml.len() > IMPORT_MAX_BYTES {
            return Err(Error::PayloadTooLarge(
                "kubeconfig_yaml exceeds 1 MiB".into(),
            ));
        }
        // S11-303: every user of a pasted kubeconfig must use an allow-listed
        // credential plugin (or none) — checked off the async runtime before
        // anything is written.
        let yaml_owned = yaml.to_string();
        let id = new_id();
        let kube_dir = self.kube_dir();
        let id_for_write = id.clone();
        let path = tokio::task::spawn_blocking(move || -> Result<PathBuf> {
            check_kubeconfig_yaml(&yaml_owned, None)?;
            write_kubeconfig_in(&kube_dir, &id_for_write, &yaml_owned)
        })
        .await
        .map_err(|e| Error::Internal(format!("kubeconfig import task: {e}")))??;
        let path_str = path.to_string_lossy().to_string();

        // Validate with kubectl (also resolves the current-context default).
        let program = kubectl_program(self.ctx.data_dir());
        let view = cli::run(
            &program,
            &[
                "--kubeconfig".into(),
                path_str.clone(),
                "config".into(),
                "view".into(),
                "-o".into(),
                "json".into(),
            ],
            &[],
            Duration::from_secs(15),
            None,
        )
        .await
        .and_then(|o| cli::parse_json(&o.stdout));
        let view = match view {
            Ok(v) => v,
            Err(e) => {
                let _ = tokio::fs::remove_file(&path).await;
                return Err(match e {
                    Error::Invalid(m) if m.contains("not installed") => Error::Invalid(m),
                    other => Error::Invalid(format!("kubeconfig did not validate: {other}")),
                });
            }
        };
        let contexts = parse_config_view(&view, &path_str);
        if contexts.is_empty() {
            let _ = tokio::fs::remove_file(&path).await;
            return Err(Error::Invalid("kubeconfig has no contexts".into()));
        }
        let context_name = match clean(req.context_name) {
            Some(c) => {
                if !contexts.iter().any(|x| x.name == c) {
                    let _ = tokio::fs::remove_file(&path).await;
                    return Err(Error::Invalid(format!(
                        "context '{c}' not found in the pasted kubeconfig (has: {})",
                        contexts
                            .iter()
                            .map(|x| x.name.as_str())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )));
                }
                c
            }
            None => match contexts
                .iter()
                .find(|x| x.current)
                .or(contexts.first())
                .map(|x| x.name.clone())
            {
                Some(name) => name,
                None => {
                    let _ = tokio::fs::remove_file(&path).await;
                    return Err(Error::Invalid("kubeconfig has no contexts".into()));
                }
            },
        };
        let default_namespace = clean_ns(req.default_namespace).or_else(|| {
            contexts
                .iter()
                .find(|x| x.name == context_name)
                .and_then(|x| x.namespace.clone())
        });
        let created = self
            .repo
            .create(NewK8sCluster {
                id: id.clone(),
                name,
                source: K8sClusterSource::Imported,
                kubeconfig_path: Some(path_str),
                context_name,
                default_namespace,
                aws_account_id: None,
                environment: req.environment.unwrap_or_default(),
                color: clean(req.color),
                params: json!({}),
                created_by: Some(user.id.clone()),
            })
            .await;
        match created {
            Ok(c) => {
                crate::access::initialize(&self.ctx.pool(), user, &c.id).await?;
                self.broadcast(&c.id, false);
                Ok(c)
            }
            Err(e) => {
                let _ = tokio::fs::remove_file(&path).await;
                Err(e)
            }
        }
    }

    /// `PATCH /k8s/clusters/{id}`. One update per cluster at a time: a
    /// kubeconfig replace swaps the file, writes the row and — if the row
    /// write loses — puts back the file it replaced. Two replaces running
    /// together could otherwise roll back to the ORIGINAL file over the
    /// other's saved one, leaving the row and the file out of step.
    pub async fn update(
        &self,
        id: &Id,
        user: &User,
        req: PatchK8sClusterReq,
    ) -> Result<K8sCluster> {
        let _held = UPDATE_LOCKS.lock(id).await;
        self.update_locked(id, user, req).await
    }

    async fn update_locked(
        &self,
        id: &Id,
        user: &User,
        mut req: PatchK8sClusterReq,
    ) -> Result<K8sCluster> {
        crate::access::check(&self.ctx.pool(), user, id, "configure", None).await?;
        let cur = self.repo.get(id).await?;
        if req
            .expected_updated_at
            .is_some_and(|stamp| stamp != cur.updated_at)
        {
            return Err(Error::Conflict(
                "Cluster changed. Reopen it before saving.".into(),
            ));
        }
        // Blank = keep the stored kubeconfig.
        let replace_yaml = req
            .kubeconfig_yaml
            .take()
            .map(|y| y.trim().to_string())
            .filter(|y| !y.is_empty());
        if !otto_core::auth::root_authority(user) {
            if replace_yaml.is_some() {
                return Err(Error::Forbidden(
                    "only root can change Kubernetes identity or execution configuration".into(),
                ));
            }
            let path_changed = req.kubeconfig_path.as_deref().is_some_and(|p| {
                let p = p.trim();
                let normalized = if p.is_empty() {
                    None
                } else {
                    Some(expand_tilde(p).to_string_lossy().to_string())
                };
                normalized != cur.kubeconfig_path
            });
            if path_changed
                || req
                    .context_name
                    .as_deref()
                    .is_some_and(|name| name.trim() != cur.context_name)
                || req
                    .default_namespace
                    .as_ref()
                    .is_some_and(|ns| clean_ns(Some(ns.clone())) != cur.default_namespace)
                || req
                    .environment
                    .is_some_and(|environment| environment != cur.environment)
            {
                return Err(Error::Forbidden(
                    "only root can change Kubernetes identity or execution configuration".into(),
                ));
            }
            req.kubeconfig_path = None;
            req.context_name = None;
            req.default_namespace = None;
            req.environment = None;
        }
        let reloaded = req.context_name.is_some() || req.kubeconfig_path.is_some();
        let kubeconfig_path = match req.kubeconfig_path {
            None => None,
            Some(p) => {
                if cur.source.otto_owned_kubeconfig() {
                    return Err(Error::Invalid(
                        "kubeconfig_path of an imported/EKS cluster is managed by Otto".into(),
                    ));
                }
                match clean(Some(p)) {
                    Some(p) => {
                        let data_dir = self.ctx.data_dir().to_path_buf();
                        let abs = tokio::task::spawn_blocking(move || {
                            validated_kubeconfig_path(&p, &data_dir)
                        })
                        .await
                        .map_err(|e| Error::Internal(format!("kubeconfig path task: {e}")))??;
                        Some(Some(abs.to_string_lossy().to_string()))
                    }
                    None => Some(None),
                }
            }
        };
        if let Some(n) = &req.name {
            if n.trim().is_empty() {
                return Err(Error::Invalid("name cannot be empty".into()));
            }
        }
        if let Some(c) = &req.context_name {
            if c.trim().is_empty() {
                return Err(Error::Invalid("context_name cannot be empty".into()));
            }
        }
        // A replacement kubeconfig is fully validated in a private temp file
        // before anything changes; the context it will use is resolved against
        // the NEW file (the requested one, else the current one if it is still
        // there).
        let staged = match &replace_yaml {
            None => None,
            Some(yaml) => {
                match cur.source {
                    K8sClusterSource::Imported => {}
                    K8sClusterSource::Eks => {
                        return Err(Error::Invalid(
                            "an EKS cluster's kubeconfig is generated from its linked AWS account — refresh it from AWS instead".into(),
                        ))
                    }
                    K8sClusterSource::Kubeconfig => {
                        return Err(Error::Invalid(
                            "this cluster reads a kubeconfig file in place — change kubeconfig_path instead".into(),
                        ))
                    }
                }
                if yaml.len() > IMPORT_MAX_BYTES {
                    return Err(Error::PayloadTooLarge(
                        "kubeconfig_yaml exceeds 1 MiB".into(),
                    ));
                }
                let wanted = req
                    .context_name
                    .as_deref()
                    .map(str::trim)
                    .unwrap_or(&cur.context_name)
                    .to_string();
                Some(self.stage_kubeconfig(id, yaml, &wanted).await?)
            }
        };
        if let Some(st) = &staged {
            req.context_name = Some(st.context.clone());
        }
        // S11-303: re-pointing the cluster (path or context) re-checks the
        // credential plugin it will run (a staged file was checked already).
        if staged.is_none() && (kubeconfig_path.is_some() || req.context_name.is_some()) {
            let path = match &kubeconfig_path {
                Some(p) => p.clone(),
                None => cur.kubeconfig_path.clone(),
            };
            let context = req
                .context_name
                .as_deref()
                .map(str::trim)
                .unwrap_or(&cur.context_name);
            if let Some(path) = path {
                let ctx_owned = context.to_string();
                tokio::task::spawn_blocking(move || {
                    check_kubeconfig_file(Path::new(&path), Some(&ctx_owned))
                })
                .await
                .map_err(|e| Error::Internal(format!("kubeconfig check task: {e}")))??;
            }
        }
        // Publish the staged file (atomic rename over `<id>.yaml`), then the
        // row — pinned to the revision read above, so a competing edit can't
        // be overwritten. A failed row update puts the previous file back.
        let mut kubeconfig_path = kubeconfig_path;
        let mut expected_updated_at = req.expected_updated_at;
        let previous = match &staged {
            None => None,
            Some(st) => {
                let target = st.target.to_string_lossy().to_string();
                if cur.kubeconfig_path.as_deref() != Some(target.as_str()) {
                    kubeconfig_path = Some(Some(target));
                }
                expected_updated_at = expected_updated_at.or(Some(cur.updated_at));
                Some(st.commit().await?)
            }
        };
        let updated = self
            .repo
            .update(
                id,
                K8sClusterPatch {
                    expected_updated_at,
                    name: req.name,
                    kubeconfig_path,
                    context_name: req.context_name.map(|c| c.trim().to_string()),
                    default_namespace: req.default_namespace.map(|d| clean_ns(Some(d))),
                    environment: req.environment,
                    color: req.color.map(|c| clean(Some(c))),
                    known_namespaces: req.known_namespaces.as_deref().map(normalise_namespaces),
                },
            )
            .await;
        let replaced = staged.is_some();
        let c = match (updated, staged, previous) {
            (Ok(c), _, _) => c,
            (Err(e), Some(st), Some(previous)) => {
                st.restore(previous).await;
                return Err(e);
            }
            (Err(e), _, _) => return Err(e),
        };
        // Any change of the file or context drops what was cached for the
        // old target: list caches + the console's list `kubectl proxy`, EKS
        // token overlays, pod-HTTP proxies (the repo already cleared the
        // probed capabilities). The monitor's gateway restarts on its own (its
        // fingerprint includes the kubeconfig's mtime) and its scheduler wakes
        // on the broadcast below.
        if c.kubeconfig_path != cur.kubeconfig_path
            || c.context_name != cur.context_name
            || reloaded
            || replaced
        {
            self.forget_target(id).await;
        }
        self.broadcast(id, false);
        Ok(c)
    }

    pub async fn refresh_eks(
        &self,
        id: &Id,
        user: &User,
        expected: Option<DateTime<Utc>>,
    ) -> Result<K8sCluster> {
        let cluster = self.get(id).await?;
        if expected.is_some_and(|stamp| stamp != cluster.updated_at) {
            return Err(Error::Conflict(
                "Cluster changed. Reopen it before refreshing.".into(),
            ));
        }
        if cluster.source != K8sClusterSource::Eks {
            return Err(Error::Invalid(
                "Only EKS clusters can refresh from AWS".into(),
            ));
        }
        let updated = self.ctx.refresh_eks(user, &cluster).await?;
        self.forget_target(id).await;
        self.broadcast(id, false);
        Ok(updated)
    }

    /// Validate replacement YAML for cluster `id` the way an import does —
    /// size, the exec-plugin allow-list over EVERY user, then
    /// `kubectl config view` on a private (0600) temp file beside the stored
    /// one — and resolve `wanted_context` against the new file's contexts.
    /// Nothing visible changes until [`StagedKubeconfig::commit`]; dropping the
    /// stage (any error) removes the temp file.
    async fn stage_kubeconfig(
        &self,
        id: &Id,
        yaml: &str,
        wanted_context: &str,
    ) -> Result<StagedKubeconfig> {
        let kube_dir = self.kube_dir();
        let yaml_owned = yaml.to_string();
        let id_owned = id.clone();
        let mut staged = tokio::task::spawn_blocking(move || -> Result<StagedKubeconfig> {
            check_kubeconfig_yaml(&yaml_owned, None)?;
            let tmp = write_kubeconfig_tmp(&kube_dir, &id_owned, &yaml_owned)?;
            Ok(StagedKubeconfig {
                tmp,
                target: kube_dir.join(format!("{id_owned}.yaml")),
                context: String::new(),
            })
        })
        .await
        .map_err(|e| Error::Internal(format!("kubeconfig stage task: {e}")))??;
        let program = kubectl_program(self.ctx.data_dir());
        let view = cli::run(
            &program,
            &[
                "--kubeconfig".into(),
                staged.tmp.to_string_lossy().to_string(),
                "config".into(),
                "view".into(),
                "-o".into(),
                "json".into(),
            ],
            &[],
            Duration::from_secs(15),
            None,
        )
        .await
        .and_then(|o| cli::parse_json(&o.stdout))
        .map_err(|e| match e {
            Error::Invalid(m) if m.contains("not installed") => Error::Invalid(m),
            other => Error::Invalid(format!("kubeconfig did not validate: {other}")),
        })?;
        let contexts = parse_config_view(&view, "");
        if contexts.is_empty() {
            return Err(Error::Invalid("kubeconfig has no contexts".into()));
        }
        if !contexts.iter().any(|c| c.name == wanted_context) {
            return Err(Error::Invalid(format!(
                "context '{wanted_context}' not found in the new kubeconfig (has: {}) — choose one of them",
                contexts
                    .iter()
                    .map(|x| x.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
        staged.context = wanted_context.to_string();
        Ok(staged)
    }

    async fn forget_target(&self, id: &Id) {
        crate::list_cache::forget_cluster(id.as_str());
        crate::list_gateway::forget(id.as_str());
        crate::eks_token::forget(id.as_str(), self.ctx.data_dir());
        crate::pod_http::forget(id.as_str()).await;
        crate::forward::forget(id.as_str());
        crate::gate::forget(id, self.ctx.data_dir());
    }

    /// `DELETE /k8s/clusters/{id}` — removes the Otto-owned kubeconfig file for
    /// `imported` / `eks` sources; user files are never touched.
    pub async fn delete(&self, id: &Id) -> Result<()> {
        let c = self.repo.delete(id).await?;
        // Monitoring rows cascade in SQLite; the ClickHouse partitions do not —
        // best-effort purge so a re-imported cluster never inherits old series.
        if let Some(sink) = self.ctx.monitor_sink() {
            if sink.available() {
                let queries = crate::monitor::schema::purge_cluster_sql(id.as_str(), None);
                let futs = queries.into_iter().map(|q| {
                    let sink = sink.clone();
                    async move {
                        if let Err(e) = sink.exec(&q).await {
                            tracing::debug!("k8s monitor purge on delete: {e}");
                        }
                    }
                });
                futures_util::future::join_all(futs).await;
            }
        }
        if c.source.otto_owned_kubeconfig() {
            if let Some(p) = c.kubeconfig_path.as_deref() {
                let path = PathBuf::from(p);
                // Belt and braces: only delete inside our own kube dir.
                if path.starts_with(self.kube_dir()) {
                    if let Err(e) = tokio::fs::remove_file(&path).await {
                        if e.kind() != std::io::ErrorKind::NotFound {
                            tracing::warn!("k8s: could not remove {}: {e}", path.display());
                        }
                    }
                }
            }
        }
        self.forget_target(id).await;
        self.broadcast(id, true);
        Ok(())
    }

    /// `POST /k8s/clusters/{id}/test` — `kubectl version -o json --request-timeout=8s`.
    pub async fn test(&self, cluster: &K8sCluster) -> Result<K8sTestResp> {
        let k = kubectl_for(self.ctx, cluster).await?;
        let mut argv = k.argv_stream(["version", "-o", "json", "--request-timeout=8s"]);
        argv.retain(|a| a != "--request-timeout"); // (base_stream has none; explicit for clarity)
        let out = cli::run_raw(&k.program, &argv, &k.env, Duration::from_secs(15), None).await?;
        let parsed = cli::parse_json(&out.stdout).unwrap_or(Value::Null);
        let server_version = parsed
            .pointer("/serverVersion/gitVersion")
            .and_then(Value::as_str)
            .map(str::to_string);
        let ok = out.status == 0 && server_version.is_some();
        let message = if ok {
            format!(
                "connected to {} ({})",
                cluster.context_name,
                server_version.as_deref().unwrap_or("?")
            )
        } else {
            let err = cli::classify_failure(&k.program, &out.stderr);
            match err {
                Error::Invalid(m) if out.stderr.trim().is_empty() => m,
                e if e.code() == "signed_out" => e.public_message(),
                e => e.to_string(),
            }
        };
        if ok {
            let _ = self.repo.touch(&cluster.id).await;
        }
        Ok(K8sTestResp {
            ok,
            latency_ms: out.duration_ms,
            message,
            server_version,
        })
    }

    /// `GET /k8s/clusters/{id}/capabilities` — cached in `capabilities_json`.
    pub async fn capabilities(
        &self,
        cluster: &K8sCluster,
        refresh: bool,
    ) -> Result<K8sCapabilities> {
        if !refresh {
            if let Some(cached) = cluster
                .capabilities
                .as_ref()
                .and_then(|v| serde_json::from_value::<K8sCapabilities>(v.clone()).ok())
            {
                return Ok(cached);
            }
        }
        let k = kubectl_for(self.ctx, cluster).await?;
        let caps = probe_capabilities(&k).await?;
        // An open workspace re-probes every few minutes: a probe that reached
        // no API server must not wipe what the last good one found.
        if caps.server_version.is_none() && reached_before(cluster) {
            return Ok(caps);
        }
        self.repo
            .cache_probe(cluster, &serde_json::to_value(&caps).unwrap_or(Value::Null))
            .await?;
        Ok(caps)
    }

    /// Cached capabilities without probing (what list/nodes use to decide
    /// whether to ask metrics-server). Falls back to a probe when never cached.
    pub async fn cached_capabilities(&self, cluster: &K8sCluster) -> K8sCapabilities {
        match self.capabilities(cluster, false).await {
            Ok(c) => c,
            Err(_) => K8sCapabilities {
                server_version: None,
                metrics_server: false,
                argo_rollouts: false,
                argocd: false,
                checked_at: Utc::now(),
            },
        }
    }
}

/// Did an earlier probe of this cluster reach its API server?
fn reached_before(cluster: &K8sCluster) -> bool {
    cluster
        .capabilities
        .as_ref()
        .and_then(|v| v.get("server_version"))
        .is_some_and(|v| v.is_string())
}

/// Run the three capability probes concurrently (contract §1).
pub async fn probe_capabilities(k: &Kubectl) -> Result<K8sCapabilities> {
    let metrics_path = k.raw_path("/apis/metrics.k8s.io/v1beta1");
    let (version, metrics, argo) = tokio::join!(
        k.run_timeout(["version", "-o", "json"], Duration::from_secs(15)),
        k.run_timeout(
            ["get", "--raw", metrics_path.as_str()],
            Duration::from_secs(15)
        ),
        k.run_timeout(
            ["api-resources", "--api-group=argoproj.io", "-o", "name"],
            Duration::from_secs(20)
        ),
    );
    // If even `version` is a not-installed error, surface it (nothing else can work).
    if let Err(Error::Invalid(m)) = &version {
        if m.contains("not installed") {
            return Err(Error::Invalid(m.clone()));
        }
    }
    let server_version = version.ok().and_then(|o| {
        cli::parse_json(&o.stdout)
            .ok()?
            .pointer("/serverVersion/gitVersion")
            .and_then(Value::as_str)
            .map(str::to_string)
    });
    let metrics_server = metrics.is_ok();
    let (argo_rollouts, argocd) = argo
        .map(|o| parse_argo_resources(&o.stdout))
        .unwrap_or((false, false));
    Ok(K8sCapabilities {
        server_version,
        metrics_server,
        argo_rollouts,
        argocd,
        checked_at: Utc::now(),
    })
}

/// `(argo_rollouts, argocd)` from `kubectl api-resources --api-group=argoproj.io -o name`.
pub fn parse_argo_resources(stdout: &str) -> (bool, bool) {
    let mut rollouts = false;
    let mut apps = false;
    for line in stdout.lines() {
        let l = line.trim();
        if l == "rollouts.argoproj.io" || l.starts_with("rollouts.") {
            rollouts = true;
        }
        if l == "applications.argoproj.io" || l.starts_with("applications.") {
            apps = true;
        }
    }
    (rollouts, apps)
}

/// Kubeconfig files to scan: `~/.kube/config` + every `$KUBECONFIG` entry
/// (deduplicated, existing files only).
pub fn discovery_files() -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = Vec::new();
    if let Some(h) = dirs::home_dir() {
        files.push(h.join(".kube/config"));
    }
    if let Some(kc) = std::env::var_os("KUBECONFIG") {
        for p in std::env::split_paths(&kc) {
            if !p.as_os_str().is_empty() {
                files.push(expand_tilde(&p.to_string_lossy()));
            }
        }
    }
    let mut seen = std::collections::HashSet::new();
    files
        .into_iter()
        .filter(|p| p.is_file())
        .filter(|p| seen.insert(p.clone()))
        .collect()
}

/// `GET /k8s/discover` — contexts across every kubeconfig file.
/// Parses kubeconfig YAML/JSON files directly in pure Rust on the blocking pool
/// instead of spawning `kubectl config view -o json` serially per file.
pub async fn discover(_data_dir: &Path) -> Result<Vec<DiscoveredContext>> {
    let files = discovery_files();
    discover_from_files(files).await
}

/// Pure-Rust YAML parser for an explicit list of kubeconfig files (no `kubectl`
/// subprocesses; never reads or returns tokens/certificates).
pub(crate) async fn discover_from_files(files: Vec<PathBuf>) -> Result<Vec<DiscoveredContext>> {
    tokio::task::spawn_blocking(move || {
        use std::io::Read;
        let mut out = Vec::new();
        for file in files {
            let path = file.to_string_lossy().to_string();
            let canonical = match readable_kubeconfig(&file) {
                Ok(p) => p,
                Err(e) => {
                    tracing::warn!("k8s discover: {path}: {e}");
                    continue;
                }
            };
            let mut text = String::new();
            let read_res = std::fs::File::open(&canonical)
                .and_then(|f| f.take(KUBECONFIG_MAX_BYTES + 1).read_to_string(&mut text));
            if let Err(e) = read_res {
                tracing::warn!("k8s discover: {path}: {e}");
                continue;
            }
            if text.len() as u64 > KUBECONFIG_MAX_BYTES {
                tracing::warn!("k8s discover: {path}: exceeds kubeconfig size limit");
                continue;
            }
            match serde_yaml::from_str::<Value>(&text) {
                Ok(v) => out.extend(parse_config_view(&v, &path)),
                Err(e) => tracing::warn!("k8s discover: {path}: invalid YAML: {e}"),
            }
        }
        out
    })
    .await
    .map_err(|e| Error::Internal(format!("k8s discover task: {e}")))
}

/// Pure parser for `kubectl config view -o json`: reads `contexts[]` and joins
/// `clusters[].cluster.server`; certificate / token material is never read.
pub fn parse_config_view(v: &Value, kubeconfig_path: &str) -> Vec<DiscoveredContext> {
    let current = v
        .get("current-context")
        .and_then(Value::as_str)
        .unwrap_or("");
    let servers: std::collections::HashMap<&str, &str> = v
        .get("clusters")
        .and_then(Value::as_array)
        .map(|cs| {
            cs.iter()
                .filter_map(|c| {
                    Some((
                        c.get("name")?.as_str()?,
                        c.pointer("/cluster/server")?.as_str()?,
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    v.get("contexts")
        .and_then(Value::as_array)
        .map(|cs| {
            cs.iter()
                .filter_map(|c| {
                    let name = c.get("name")?.as_str()?.to_string();
                    let cluster = c
                        .pointer("/context/cluster")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    Some(DiscoveredContext {
                        server: servers.get(cluster.as_str()).map(|s| s.to_string()),
                        user: c
                            .pointer("/context/user")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_string(),
                        namespace: c
                            .pointer("/context/namespace")
                            .and_then(Value::as_str)
                            .map(str::to_string),
                        kubeconfig_path: kubeconfig_path.to_string(),
                        current: name == current,
                        cluster,
                        name,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Write `<dir>/<id>.yaml` (dir 0700, file 0600).
fn write_kubeconfig_in(dir: &Path, id: &Id, yaml: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(dir)
        .map_err(|e| Error::Internal(format!("create {}: {e}", dir.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    let path = dir.join(format!("{id}.yaml"));
    write_private(&path, yaml.as_bytes())?;
    Ok(path)
}

/// A validated replacement kubeconfig waiting in a private temp file next to
/// the stored `<id>.yaml` (same directory ⇒ the rename is atomic).
struct StagedKubeconfig {
    tmp: PathBuf,
    target: PathBuf,
    /// The context the cluster will use (present in the new file).
    context: String,
}

impl StagedKubeconfig {
    /// Swap the new file in with one `rename` (readers see the old or the new
    /// file, never a partial one). Returns the previous bytes for
    /// [`Self::restore`] (`None` when there was no file).
    async fn commit(&self) -> Result<Option<Vec<u8>>> {
        let (tmp, target) = (self.tmp.clone(), self.target.clone());
        tokio::task::spawn_blocking(move || -> Result<Option<Vec<u8>>> {
            let previous = match std::fs::read(&target) {
                Ok(b) => Some(b),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                Err(e) => return Err(Error::Internal(format!("read {}: {e}", target.display()))),
            };
            std::fs::rename(&tmp, &target)
                .map_err(|e| Error::Internal(format!("replace {}: {e}", target.display())))?;
            Ok(previous)
        })
        .await
        .map_err(|e| Error::Internal(format!("kubeconfig commit task: {e}")))?
    }

    /// Best-effort undo of [`Self::commit`] (the row update failed).
    async fn restore(&self, previous: Option<Vec<u8>>) {
        let target = self.target.clone();
        let res = tokio::task::spawn_blocking(move || -> Result<()> {
            match previous {
                Some(bytes) => {
                    let dir = target.parent().unwrap_or(Path::new("."));
                    let tmp = dir.join(format!(".restore.{}.tmp.yaml", new_id()));
                    write_private(&tmp, &bytes)?;
                    std::fs::rename(&tmp, &target).map_err(|e| {
                        let _ = std::fs::remove_file(&tmp);
                        Error::Internal(format!("restore {}: {e}", target.display()))
                    })
                }
                None => std::fs::remove_file(&target)
                    .map_err(|e| Error::Internal(format!("restore {}: {e}", target.display()))),
            }
        })
        .await;
        match res {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::warn!("k8s: kubeconfig restore failed: {e}"),
            Err(e) => tracing::warn!("k8s: kubeconfig restore task failed: {e}"),
        }
    }
}

impl Drop for StagedKubeconfig {
    /// An uncommitted stage leaves nothing behind (after a commit the temp
    /// path is gone and this is a no-op).
    fn drop(&mut self) {
        if let Err(e) = std::fs::remove_file(&self.tmp) {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::debug!("k8s: could not remove staged kubeconfig: {e}");
            }
        }
    }
}

/// Write `<dir>/.<id>.<rand>.tmp.yaml` (dir 0700, file 0600, flushed to disk).
fn write_kubeconfig_tmp(dir: &Path, id: &Id, yaml: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(dir)
        .map_err(|e| Error::Internal(format!("create {}: {e}", dir.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    let path = dir.join(format!(".{id}.{}.tmp.yaml", new_id()));
    write_private(&path, yaml.as_bytes())?;
    if let Err(e) = std::fs::File::open(&path).and_then(|f| f.sync_all()) {
        let _ = std::fs::remove_file(&path);
        return Err(Error::Internal(format!("sync {}: {e}", path.display())));
    }
    Ok(path)
}

/// Create/overwrite a file readable by the owner only.
fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    use std::io::Write;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut f = opts
        .open(path)
        .map_err(|e| Error::Internal(format!("write {}: {e}", path.display())))?;
    f.write_all(bytes)
        .map_err(|e| Error::Internal(format!("write {}: {e}", path.display())))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_ns_lowercases_and_trims() {
        assert_eq!(clean_ns(Some(" Mscasino ".into())), Some("mscasino".into()));
        assert_eq!(clean_ns(Some("   ".into())), None);
        assert_eq!(clean_ns(None), None);
    }

    #[test]
    fn config_view_parsing_reads_only_contexts_and_servers() {
        let v: Value = serde_json::from_str(include_str!("../testdata/config_view.json")).unwrap();
        let ctxs = parse_config_view(&v, "/Users/me/.kube/config");
        assert_eq!(ctxs.len(), 2);
        assert_eq!(
            ctxs[0],
            DiscoveredContext {
                name: "prod".into(),
                cluster: "prod-eks".into(),
                user: "prod-user".into(),
                namespace: Some("shop".into()),
                kubeconfig_path: "/Users/me/.kube/config".into(),
                server: Some("https://ABC.gr7.eu-west-1.eks.amazonaws.com".into()),
                current: false,
            }
        );
        assert_eq!(ctxs[1].name, "kind-kind");
        assert!(ctxs[1].current);
        assert_eq!(ctxs[1].namespace, None);
        let ser = serde_json::to_string(&ctxs).unwrap();
        assert!(
            !ser.contains("REDACTED") && !ser.contains("DATA+OMITTED") && !ser.contains("exec")
        );
        assert!(parse_config_view(&json!({}), "x").is_empty());
    }

    #[test]
    fn argo_resource_detection() {
        assert_eq!(parse_argo_resources(""), (false, false));
        assert_eq!(
            parse_argo_resources("analysisruns.argoproj.io\nrollouts.argoproj.io\n"),
            (true, false)
        );
        assert_eq!(
            parse_argo_resources("applications.argoproj.io\napplicationsets.argoproj.io\nappprojects.argoproj.io\nrollouts.argoproj.io"),
            (true, true)
        );
    }

    #[test]
    fn aws_env_rules() {
        let env = aws_env_from_row("profile", Some("dev-sso"), "eu-west-1", &json!({}), None);
        assert!(env.contains(&("AWS_PROFILE".into(), "dev-sso".into())));
        assert!(env.contains(&("AWS_REGION".into(), "eu-west-1".into())));
        assert!(env.contains(&("AWS_PAGER".into(), String::new())));
        assert!(env.contains(&("AWS_CLI_AUTO_PROMPT".into(), "off".into())));
        assert!(!env.iter().any(|(k, _)| k == "AWS_ACCESS_KEY_ID"));

        let env = aws_env_from_row(
            "access_keys",
            None,
            "us-east-1",
            &json!({"access_key_id": "AKIAEXAMPLE"}),
            Some(r#"{"secret_access_key": "s3cr3t", "session_token": "tok"}"#),
        );
        assert!(env.contains(&("AWS_ACCESS_KEY_ID".into(), "AKIAEXAMPLE".into())));
        assert!(env.contains(&("AWS_SECRET_ACCESS_KEY".into(), "s3cr3t".into())));
        assert!(env.contains(&("AWS_SESSION_TOKEN".into(), "tok".into())));
        // Never a blank AWS_PROFILE (CLI v2 reads it as a profile named "");
        // the spawn removes a stray one instead.
        assert!(!env.iter().any(|(k, _)| k == "AWS_PROFILE"));

        // The account's custom endpoint reaches the credential plugin too.
        let env = aws_env_from_row(
            "profile",
            Some("dev"),
            "us-east-1",
            &json!({"endpoint_url": "http://localhost:4566"}),
            None,
        );
        assert!(env.contains(&("AWS_ENDPOINT_URL".into(), "http://localhost:4566".into())));
    }

    /// CodeQL 457-460: the one gate for a typed kubeconfig path.
    #[test]
    fn kubeconfig_byte_limit_also_applies_at_the_parser() {
        let yaml = " ".repeat(KUBECONFIG_MAX_BYTES as usize + 1);
        assert!(check_kubeconfig_yaml(&yaml, None)
            .unwrap_err()
            .to_string()
            .contains("size limit"));
    }

    #[test]
    fn validated_kubeconfig_path_rules() {
        let tmp = tempfile::tempdir().unwrap();
        let data = tmp.path().join("otto-data");
        std::fs::create_dir_all(data.join("kube")).unwrap();
        let elsewhere = tmp.path().join("work").join("prod.yaml");
        std::fs::create_dir_all(elsewhere.parent().unwrap()).unwrap();
        std::fs::write(&elsewhere, "apiVersion: v1\n").unwrap();
        // Anywhere outside the data dir is fine, and the stored form is the
        // expanded (not canonical) path.
        assert_eq!(
            validated_kubeconfig_path(&format!(" {} ", elsewhere.display()), &data).unwrap(),
            elsewhere
        );
        // Missing, a directory, oversize.
        assert!(validated_kubeconfig_path("/definitely/not/here.yaml", &data).is_err());
        assert!(validated_kubeconfig_path(tmp.path().to_str().unwrap(), &data).is_err());
        let big = tmp.path().join("big.yaml");
        std::fs::File::create(&big)
            .unwrap()
            .set_len(KUBECONFIG_MAX_BYTES + 1)
            .unwrap();
        assert!(validated_kubeconfig_path(big.to_str().unwrap(), &data).is_err());
        // Inside Otto's data dir, directly or through a symlink.
        let inner = data.join("kube").join("imported.yaml");
        std::fs::write(&inner, "apiVersion: v1\n").unwrap();
        assert!(validated_kubeconfig_path(inner.to_str().unwrap(), &data).is_err());
        let link = tmp.path().join("work").join("link.yaml");
        std::os::unix::fs::symlink(&inner, &link).unwrap();
        assert!(validated_kubeconfig_path(link.to_str().unwrap(), &data).is_err());
        // A stored Otto-owned path is still checkable (no data-dir rule there).
        assert!(readable_kubeconfig(&inner).is_ok());
    }

    #[test]
    fn tilde_expansion() {
        let home = dirs::home_dir().unwrap();
        assert_eq!(expand_tilde("~/.kube/config"), home.join(".kube/config"));
        assert_eq!(expand_tilde("/abs/x"), PathBuf::from("/abs/x"));
    }

    #[test]
    fn an_unreachable_probe_keeps_the_last_good_one() {
        // `reached_before` decides whether a probe without a server version
        // may replace the cached one.
        let mut c = K8sCluster {
            id: "01".into(),
            name: "c".into(),
            source: K8sClusterSource::Kubeconfig,
            kubeconfig_path: None,
            context_name: "dev".into(),
            default_namespace: None,
            aws_account_id: None,
            environment: Environment::Dev,
            color: None,
            known_namespaces: Vec::new(),
            params: json!({}),
            capabilities: None,
            created_by: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            last_used_at: None,
        };
        assert!(!reached_before(&c), "never probed: store what we have");
        c.capabilities = Some(json!({ "metrics_server": false }));
        assert!(!reached_before(&c), "the earlier probe reached nothing");
        c.capabilities = Some(json!({ "server_version": "v1.30.2", "metrics_server": true }));
        assert!(reached_before(&c));
    }

    #[test]
    fn capabilities_roundtrip_through_cache_json() {
        let c = K8sCapabilities {
            server_version: Some("v1.30.2".into()),
            metrics_server: true,
            argo_rollouts: false,
            argocd: true,
            checked_at: Utc::now(),
        };
        let v = serde_json::to_value(&c).unwrap();
        let back: K8sCapabilities = serde_json::from_value(v).unwrap();
        assert!(back.metrics_server && back.argocd && !back.argo_rollouts);
    }

    #[tokio::test]
    async fn perf_guard_discover_14_kubeconfigs_pure_rust() {
        let dir = tempfile::tempdir().unwrap();
        let mut files = Vec::with_capacity(14);
        for i in 0..14 {
            let p = dir.path().join(format!("cluster-{i:02}.yaml"));
            let yaml = format!(
                concat!(
                    "apiVersion: v1\n",
                    "kind: Config\n",
                    "current-context: ctx-{i:02}\n",
                    "clusters:\n",
                    "- name: eks-{i:02}\n",
                    "  cluster:\n",
                    "    server: https://eks-{i:02}.example.internal:6443\n",
                    "    certificate-authority-data: LS0tLS1CRUdJTiBDRVJUSUZJQ0FURS0tLS0t\n",
                    "contexts:\n",
                    "- name: ctx-{i:02}\n",
                    "  context:\n",
                    "    cluster: eks-{i:02}\n",
                    "    user: user-{i:02}\n",
                    "    namespace: ns-{i:02}\n",
                    "users:\n",
                    "- name: user-{i:02}\n",
                    "  user:\n",
                    "    token: secret-token-{i:02}\n",
                ),
                i = i
            );
            std::fs::write(&p, yaml).unwrap();
            files.push(p);
        }
        let started = std::time::Instant::now();
        let contexts = discover_from_files(files).await.unwrap();
        let elapsed = started.elapsed();
        assert_eq!(contexts.len(), 14);
        assert_eq!(contexts[0].name, "ctx-00");
        assert_eq!(
            contexts[0].server.as_deref(),
            Some("https://eks-00.example.internal:6443")
        );
        assert_eq!(contexts[0].namespace.as_deref(), Some("ns-00"));
        assert!(contexts[0].current);
        assert_eq!(contexts[13].name, "ctx-13");
        eprintln!(
            "[IC-3] discover 14 kubeconfigs pure-Rust YAML: count={}, elapsed={:?} (was ~900ms via 14 serial kubectl spawns)",
            contexts.len(),
            elapsed
        );
    }
}
