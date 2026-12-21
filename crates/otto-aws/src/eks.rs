//! EKS — list/describe clusters + nodegroups (View), import-kubeconfig
//! (Edit + `kubernetes:Admin`) (§2.6). The import writes an Otto-owned
//! kubeconfig to `<data_dir>/kube/<new_id>.yaml` (0600) via
//! `aws eks update-kubeconfig` and inserts a `k8s_clusters` row
//! (`source='eks'`, `aws_account_id`) so the Kubernetes console can drive it
//! with the linked account's credentials.

use std::os::unix::fs::PermissionsExt;

use chrono::{DateTime, Utc};
use otto_core::domain::Environment;
use otto_core::{new_id, Error, Id, Result};
use otto_state::{AwsAccountRow, DbPool};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::accounts::AwsService;

/// `list-clusters` → describe fan-out cap (§2.6).
const DESCRIBE_CAP: usize = 20;

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct EksCluster {
    pub name: String,
    pub status: String,
    pub version: Option<String>,
    pub endpoint: Option<String>,
    pub arn: Option<String>,
    pub created_at: Option<String>,
    /// True when discovery listed this cluster name without running
    /// `describe-cluster` yet (clusters beyond the initial enrichment cap).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub details_pending: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClustersResp {
    pub clusters: Vec<EksCluster>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_token: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ClustersQuery {
    pub region: Option<String>,
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default)]
    pub max: Option<u32>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct NodegroupError {
    pub name: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Nodegroup {
    pub name: String,
    pub status: String,
    pub desired: Option<u64>,
    pub min: Option<u64>,
    pub max: Option<u64>,
    pub instance_types: Vec<String>,
    pub ami_type: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ClusterDetail {
    pub cluster: Value,
    pub nodegroups: Vec<Nodegroup>,
    /// Per-nodegroup describe failures so failed reads never look like a
    /// Fargate-only cluster with zero managed node groups.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub nodegroup_errors: Vec<NodegroupError>,
    /// True when the cluster has more node groups than `DESCRIBE_CAP`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub nodegroups_truncated: bool,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct RegionQuery {
    pub region: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ImportReq {
    pub cluster_name_override: Option<String>,
    pub default_namespace: Option<String>,
}

/// `K8sCluster` DTO (§3.1) as returned by the import. Mirrors the shape the
/// Kubernetes console serves from `k8s_clusters`.
#[derive(Debug, Clone, Serialize)]
pub struct K8sCluster {
    pub id: Id,
    pub name: String,
    pub source: String,
    pub kubeconfig_path: Option<String>,
    pub context_name: String,
    pub default_namespace: Option<String>,
    pub aws_account_id: Option<Id>,
    pub environment: Environment,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Value>,
    pub created_by: Option<Id>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    pub last_used_at: Option<DateTime<Utc>>,
}

// ---------------------------------------------------------------------------
// Pure
// ---------------------------------------------------------------------------

fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(|x| x.as_str()).map(str::to_string)
}

pub fn cluster_names(v: &Value) -> Vec<String> {
    v.get("clusters")
        .and_then(|c| c.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|c| c.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

/// `describe-cluster` → summary row.
pub fn normalize_cluster(v: &Value) -> Option<EksCluster> {
    let c = v.get("cluster")?;
    Some(EksCluster {
        name: s(c, "name")?,
        status: s(c, "status").unwrap_or_else(|| "UNKNOWN".into()),
        version: s(c, "version"),
        endpoint: s(c, "endpoint"),
        arn: s(c, "arn"),
        created_at: s(c, "createdAt"),
        details_pending: false,
    })
}

/// `describe-nodegroup` → row.
pub fn normalize_nodegroup(v: &Value) -> Option<Nodegroup> {
    let n = v.get("nodegroup")?;
    let sc = n.get("scalingConfig").cloned().unwrap_or(Value::Null);
    Some(Nodegroup {
        name: s(n, "nodegroupName")?,
        status: s(n, "status").unwrap_or_else(|| "UNKNOWN".into()),
        desired: sc.get("desiredSize").and_then(|x| x.as_u64()),
        min: sc.get("minSize").and_then(|x| x.as_u64()),
        max: sc.get("maxSize").and_then(|x| x.as_u64()),
        instance_types: n
            .get("instanceTypes")
            .and_then(|t| t.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|t| t.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default(),
        ami_type: s(n, "amiType"),
    })
}

pub fn validate_cluster_name(n: &str) -> Result<()> {
    if n.is_empty()
        || n.len() > 100
        || !n
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err(Error::Invalid(format!("invalid EKS cluster name '{n}'")));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Calls
// ---------------------------------------------------------------------------

pub async fn list_clusters(
    svc: &AwsService,
    a: &AwsAccountRow,
    region: Option<&str>,
) -> Result<ClustersResp> {
    list_clusters_paged(
        svc,
        a,
        &ClustersQuery {
            region: region.map(str::to_string),
            token: None,
            max: None,
        },
    )
    .await
}

pub async fn list_clusters_paged(
    svc: &AwsService,
    a: &AwsAccountRow,
    q: &ClustersQuery,
) -> Result<ClustersResp> {
    use futures_util::StreamExt as _;

    let region = q.region.as_deref();
    let max_num = q.max.unwrap_or(100).clamp(1, 100);
    let raw_token = q.token.as_deref().filter(|t| !t.is_empty());
    if let Some(t) = raw_token {
        crate::cli::reject_url_param_expansion("token", t)?;
    }
    let native_tok = raw_token.and_then(crate::native::native_token);
    let is_cli_token = raw_token.is_some() && native_tok.is_none();

    let native = svc.native_target(a, region).await?;
    let v = if !is_cli_token {
        match &native {
            Some(t) => match crate::native::fallback(
                crate::native::eks_list_clusters_paged(t, Some(max_num), native_tok).await,
            )? {
                Some(v) => {
                    svc.touch(a).await;
                    Some(v)
                }
                None => None,
            },
            None => None,
        }
    } else {
        None
    };
    let v = match v {
        Some(v) => v,
        None => {
            if native_tok.is_some() {
                return Err(crate::native::foreign_token_error());
            }
            let max_s = max_num.to_string();
            let token_arg;
            let mut args: Vec<&str> = vec!["eks", "list-clusters", "--max-items", &max_s];
            if let Some(t) = raw_token {
                token_arg = format!("--starting-token={t}");
                args.push(token_arg.as_str());
            }
            svc.run_json(a, region, &args).await?
        }
    };

    let next_token = s(&v, "nextToken")
        .or_else(|| s(&v, "NextToken"))
        .filter(|t| !t.is_empty());
    let truncated = next_token.is_some();
    let mut all_names = cluster_names(&v);
    let overflow_names = if all_names.len() > DESCRIBE_CAP {
        all_names.split_off(DESCRIBE_CAP)
    } else {
        Vec::new()
    };

    let mut described: Vec<(usize, Option<EksCluster>)> =
        futures_util::stream::iter(all_names.into_iter().enumerate())
            .map(|(idx, name)| {
                let native = native.as_ref();
                async move {
                    let res = match native {
                        Some(t) => {
                            match crate::native::fallback(
                                crate::native::eks_describe_cluster(t, &name).await,
                            ) {
                                Ok(Some(v)) => Ok(v),
                                Ok(None) => {
                                    svc.run_json(
                                        a,
                                        region,
                                        &["eks", "describe-cluster", "--name", &name],
                                    )
                                    .await
                                }
                                Err(e) => Err(e),
                            }
                        }
                        None => {
                            svc.run_json(a, region, &["eks", "describe-cluster", "--name", &name])
                                .await
                        }
                    };
                    let row = match res {
                        Ok(d) => normalize_cluster(&d),
                        Err(e) => {
                            tracing::warn!(cluster = %name, "eks describe-cluster failed: {e}");
                            Some(EksCluster {
                                name,
                                status: "UNKNOWN".into(),
                                version: None,
                                endpoint: None,
                                arn: None,
                                created_at: None,
                                details_pending: false,
                            })
                        }
                    };
                    (idx, row)
                }
            })
            .buffer_unordered(8)
            .collect()
            .await;
    described.sort_unstable_by_key(|(idx, _)| *idx);
    let mut clusters: Vec<EksCluster> = described.into_iter().filter_map(|(_, c)| c).collect();
    // Preserve every discovered cluster past the initial detail cap so none are
    // hidden; the UI enriches visible or selected rows on demand.
    for name in overflow_names {
        clusters.push(EksCluster {
            name,
            status: "UNKNOWN".into(),
            version: None,
            endpoint: None,
            arn: None,
            created_at: None,
            details_pending: true,
        });
    }
    Ok(ClustersResp {
        clusters,
        next_token,
        truncated,
    })
}

pub async fn describe_cluster(
    svc: &AwsService,
    a: &AwsAccountRow,
    name: &str,
    region: Option<&str>,
) -> Result<ClusterDetail> {
    use futures_util::StreamExt as _;

    validate_cluster_name(name)?;
    let native = svc.native_target(a, region).await?;
    let desc_fut = async {
        match &native {
            Some(t) => {
                match crate::native::fallback(crate::native::eks_describe_cluster(t, name).await)? {
                    Some(v) => {
                        svc.touch(a).await;
                        Ok(v)
                    }
                    None => {
                        svc.run_json(a, region, &["eks", "describe-cluster", "--name", name])
                            .await
                    }
                }
            }
            None => {
                svc.run_json(a, region, &["eks", "describe-cluster", "--name", name])
                    .await
            }
        }
    };
    let list_ng_fut = async {
        match &native {
            Some(t) => {
                match crate::native::fallback(crate::native::eks_list_nodegroups(t, name).await)? {
                    Some(v) => Ok(v),
                    None => {
                        svc.run_json(
                            a,
                            region,
                            &["eks", "list-nodegroups", "--cluster-name", name],
                        )
                        .await
                    }
                }
            }
            None => {
                svc.run_json(
                    a,
                    region,
                    &["eks", "list-nodegroups", "--cluster-name", name],
                )
                .await
            }
        }
    };
    let (d, ng) = tokio::try_join!(desc_fut, list_ng_fut)?;
    let cluster = d
        .get("cluster")
        .cloned()
        .ok_or_else(|| Error::NotFound(format!("eks cluster {name}")))?;
    let raw_ng_names: Vec<String> = ng
        .get("nodegroups")
        .and_then(|n| n.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|n| n.as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    let nodegroups_truncated = raw_ng_names.len() > DESCRIBE_CAP
        || s(&ng, "nextToken")
            .or_else(|| s(&ng, "NextToken"))
            .is_some_and(|t| !t.is_empty());
    let names: Vec<String> = raw_ng_names.into_iter().take(DESCRIBE_CAP).collect();
    let mut outcomes: Vec<(usize, std::result::Result<Nodegroup, NodegroupError>)> =
        futures_util::stream::iter(names.into_iter().enumerate())
            .map(|(idx, g)| {
                let native = native.as_ref();
                async move {
                    let res = match native {
                        Some(t) => {
                            match crate::native::fallback(
                                crate::native::eks_describe_nodegroup(t, name, &g).await,
                            ) {
                                Ok(Some(v)) => Ok(v),
                                Ok(None) => {
                                    svc.run_json(
                                        a,
                                        region,
                                        &[
                                            "eks",
                                            "describe-nodegroup",
                                            "--cluster-name",
                                            name,
                                            "--nodegroup-name",
                                            &g,
                                        ],
                                    )
                                    .await
                                }
                                Err(e) => Err(e),
                            }
                        }
                        None => {
                            svc.run_json(
                                a,
                                region,
                                &[
                                    "eks",
                                    "describe-nodegroup",
                                    "--cluster-name",
                                    name,
                                    "--nodegroup-name",
                                    &g,
                                ],
                            )
                            .await
                        }
                    };
                    let item = match res {
                        Ok(v) => normalize_nodegroup(&v).ok_or_else(|| NodegroupError {
                            name: g.clone(),
                            message: "describe-nodegroup returned an empty payload".into(),
                        }),
                        Err(e) => {
                            tracing::warn!(cluster = %name, nodegroup = %g, "eks describe-nodegroup failed: {e}");
                            let message = match e {
                                Error::Invalid(m)
                                | Error::Forbidden(m)
                                | Error::Upstream(m)
                                | Error::Internal(m) => m,
                                other => other.to_string(),
                            };
                            Err(NodegroupError { name: g, message })
                        }
                    };
                    (idx, item)
                }
            })
            .buffer_unordered(8)
            .collect()
            .await;
    outcomes.sort_unstable_by_key(|(idx, _)| *idx);
    let mut nodegroups = Vec::new();
    let mut nodegroup_errors = Vec::new();
    for (_, outcome) in outcomes {
        match outcome {
            Ok(n) => nodegroups.push(n),
            Err(e) => nodegroup_errors.push(e),
        }
    }
    Ok(ClusterDetail {
        cluster,
        nodegroups,
        nodegroup_errors,
        nodegroups_truncated,
    })
}

/// The S11-303 exec-plugin allow-list over a generated kubeconfig file,
/// for the context `alias` it was written under.
fn check_generated_kubeconfig(path: &std::path::Path, alias: &str) -> Result<()> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| Error::Internal(format!("read generated kubeconfig: {e}")))?;
    let cfg: serde_json::Value = serde_yaml::from_str(&text)
        .map_err(|e| Error::Upstream(format!("generated kubeconfig is not valid YAML: {e}")))?;
    otto_core::kubeconfig_policy::check_kubeconfig(&cfg, Some(alias)).map_err(Error::Invalid)
}

async fn generate_config(
    svc: &AwsService,
    a: &AwsAccountRow,
    name: &str,
    region_str: &str,
    alias: &str,
    id: &Id,
) -> Result<std::path::PathBuf> {
    // Otto-owned location: <data_dir>/kube/<fresh ULID>.yaml — no request
    // field is a path component (see crate::paths).
    let kube_dir = crate::paths::owned_dir(&svc.data_dir, "kube")?;
    let path = crate::paths::owned_file(&kube_dir, id, "yaml")?;
    let path_s = path.to_string_lossy().into_owned();

    let result = async {
        svc.run(
            a,
            Some(region_str),
            &[
                "eks",
                "update-kubeconfig",
                "--name",
                name,
                "--kubeconfig",
                &path_s,
                "--alias",
                alias,
                "--region",
                region_str,
            ],
        )
        .await?;
        let is_file = tokio::fs::metadata(&path)
            .await
            .map(|m| m.is_file())
            .unwrap_or(false);
        if !is_file {
            return Err(Error::Upstream(
                "aws eks update-kubeconfig produced no kubeconfig file".into(),
            ));
        }
        tokio::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .await
            .map_err(|e| Error::Internal(format!("chmod kubeconfig: {e}")))?;
        // S11-303: what `aws eks update-kubeconfig` wrote must name an
        // allow-listed credential plugin (normally `aws eks get-token`) before the
        // cluster is registered — the token cache re-checks it on every use.
        let check_path = path.clone();
        let check_alias = alias.to_owned();
        tokio::task::spawn_blocking(move || check_generated_kubeconfig(&check_path, &check_alias))
            .await
            .map_err(|e| Error::Internal(format!("verify generated kubeconfig: {e}")))?
    }
    .await;
    if let Err(e) = result {
        let _ = tokio::fs::remove_file(&path).await;
        return Err(e);
    }

    Ok(path)
}

/// Regenerate from the stored EKS identity. Do not merge into the old
/// file or use the mutable display name as the EKS cluster name.
pub async fn refresh_kubeconfig(
    ctx: &dyn crate::AwsCtx,
    user: &otto_core::domain::User,
    cluster: &otto_state::K8sCluster,
) -> Result<otto_state::K8sCluster> {
    crate::access::require_setup_authority(user)?;
    if cluster.source != otto_state::K8sClusterSource::Eks {
        return Err(Error::Invalid("Expected an EKS cluster".into()));
    }
    let account = cluster
        .aws_account_id
        .as_ref()
        .ok_or_else(|| Error::Invalid("The linked AWS account is missing".into()))?;
    let pool = ctx.pool();
    crate::access::check(&pool, user, account, "eks_import", None).await?;
    let svc = AwsService::from_ctx(ctx);
    let a = svc.get_row(account).await?;
    let (name, region, alias) = refresh_target(&cluster.params, &cluster.context_name)?;
    let region = crate::accounts::resolve_region(&a, Some(region))?;
    if let Some(saved) = cluster.params["eks_principal"].as_str() {
        if Some(saved) != crate::accounts::principal_revision(&a).as_deref() {
            return Err(Error::Conflict("AWS identity changed since this EKS import. Review the account and re-import under a new context.".into()));
        }
    }
    let svc = svc.verified_for(&a, Some(region), None, user).await?;
    let path = generate_config(&svc, &a, name, region, alias, &new_id()).await?;
    let repo = otto_state::K8sClustersRepo::new(pool);
    match repo
        .replace_eks_config(cluster, &path.to_string_lossy())
        .await
    {
        Ok(updated) => {
            // Only retire a previous Otto-generated file. User files and
            // unrelated extensions in the kube directory are never removed.
            if let Some(old) = cluster.kubeconfig_path.as_deref().map(std::path::Path::new) {
                let dir = svc.data_dir.join("kube");
                if old != path
                    && old
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .and_then(|stem| crate::paths::owned_file(&dir, stem, "yaml").ok())
                        .as_deref()
                        == Some(old)
                    && repo.list().await.is_ok_and(|rows| {
                        rows.iter().all(|row| {
                            row.kubeconfig_path.as_deref().map(std::path::Path::new) != Some(old)
                        })
                    })
                {
                    let _ = tokio::fs::remove_file(old).await;
                }
            }
            Ok(updated)
        }
        Err(e) => {
            let _ = tokio::fs::remove_file(&path).await;
            Err(e)
        }
    }
}

fn refresh_target<'a>(params: &'a Value, context: &'a str) -> Result<(&'a str, &'a str, &'a str)> {
    let name = params["eks_cluster"].as_str().unwrap_or_default();
    validate_cluster_name(name)?;
    let region = params["eks_region"].as_str().unwrap_or_default();
    if region.trim().is_empty()
        || context.is_empty()
        || context.len() > 200
        || context.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(Error::Invalid(
            "Check the saved EKS region and context".into(),
        ));
    }
    Ok((name, region, context))
}

/// `aws eks update-kubeconfig` into an Otto-owned file + a `k8s_clusters`
/// row (via [`otto_state::K8sClustersRepo::create`]). `pool` is the daemon DB.
/// The file is removed again when any step before the row insert fails.
pub async fn import_kubeconfig(
    svc: &AwsService,
    pool: &DbPool,
    a: &AwsAccountRow,
    name: &str,
    req: &ImportReq,
    region: Option<&str>,
    creator: &Id,
) -> Result<K8sCluster> {
    let user = otto_state::UsersRepo::new(pool.clone())
        .get(creator)
        .await?;
    crate::access::require_setup_authority(&user)?;
    validate_cluster_name(name)?;
    let region_str = crate::accounts::resolve_region(a, region)?.to_string();
    let alias = req
        .cluster_name_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(name)
        .to_string();
    if alias.len() > 200 || alias.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err(Error::Invalid(
            "cluster_name_override must be a single token".into(),
        ));
    }
    let default_namespace = req
        .default_namespace
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    if otto_state::K8sClustersRepo::new(pool.clone())
        .list()
        .await?
        .iter()
        .any(|c| c.name == alias || c.context_name == alias)
    {
        return Err(Error::Conflict(
            "A Kubernetes cluster already uses this context. Choose another name.".into(),
        ));
    }
    let id = new_id();
    let path = generate_config(svc, a, name, &region_str, &alias, &id).await?;
    let path_s = path.to_string_lossy().into_owned();
    let params = serde_json::json!({ "eks_region": region_str, "eks_cluster": name, "eks_principal": crate::accounts::principal_revision(a) });
    let row = match otto_state::K8sClustersRepo::new(pool.clone())
        .create(otto_state::NewK8sCluster {
            id: id.clone(),
            name: alias.clone(),
            source: otto_state::K8sClusterSource::Eks,
            kubeconfig_path: Some(path_s),
            context_name: alias,
            default_namespace,
            aws_account_id: Some(a.id.clone()),
            environment: a.environment,
            color: None,
            params,
            created_by: Some(creator.clone()),
        })
        .await
    {
        Ok(row) => row,
        Err(e) => {
            let _ = tokio::fs::remove_file(&path).await;
            return Err(e);
        }
    };

    let capability = otto_state::GrantsRepo::new(pool.clone())
        .capability_of(&user, otto_core::domain::Feature::Kubernetes)
        .await?;
    let operations: Vec<String> =
        otto_core::access::operations_for(otto_core::access::ResourceKind::K8sCluster)
            .iter()
            .filter(|_| capability >= otto_core::domain::Capability::Admin)
            .map(|op| (*op).to_string())
            .collect();
    otto_state::resource_access::ResourceAccessRepo::new(pool.clone())
        .initialize_owner_policy(
            otto_core::access::ResourceKind::K8sCluster,
            &id,
            creator,
            &operations,
            &operations,
            &otto_core::access::AccessActor {
                real_user_id: creator.clone(),
                effective_user_id: None,
            },
        )
        .await?;
    Ok(K8sCluster::from(row))
}

impl From<otto_state::K8sCluster> for K8sCluster {
    fn from(c: otto_state::K8sCluster) -> Self {
        Self {
            id: c.id,
            name: c.name,
            source: c.source.as_str().to_string(),
            kubeconfig_path: c.kubeconfig_path,
            context_name: c.context_name,
            default_namespace: c.default_namespace,
            aws_account_id: c.aws_account_id,
            environment: c.environment,
            color: c.color,
            capabilities: c.capabilities,
            created_by: c.created_by,
            created_at: c.created_at,
            updated_at: c.updated_at,
            last_used_at: c.last_used_at,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_preserves_saved_identity_and_rejects_incomplete_targets() {
        let params = serde_json::json!({"eks_cluster":"orders","eks_region":"eu-west-1"});
        assert_eq!(
            refresh_target(&params, "otto-orders").unwrap(),
            ("orders", "eu-west-1", "otto-orders")
        );
        for key in ["eks_cluster", "eks_region"] {
            let mut missing = params.clone();
            missing[key] = Value::Null;
            assert!(refresh_target(&missing, "otto-orders").is_err());
        }
        for context in ["", "wrong\ncontext", " "] {
            assert!(refresh_target(&params, context).is_err());
        }
    }

    /// S11-303: the EKS import registers only a kubeconfig whose context
    /// authenticates with an allow-listed plugin (`aws eks get-token`).
    #[test]
    fn generated_kubeconfig_must_name_an_allowed_plugin() {
        let dir = std::env::temp_dir().join(format!("otto-eks-kc-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("k.yaml");
        let kc = |cmd: &str| {
            format!(
                "apiVersion: v1\nkind: Config\ncontexts:\n- name: prod\n  context: {{cluster: c, user: u}}\n\
                 users:\n- name: u\n  user:\n    exec:\n      command: {cmd}\n      args: [eks, get-token]\n"
            )
        };
        std::fs::write(&path, kc("aws")).unwrap();
        assert!(check_generated_kubeconfig(&path, "prod").is_ok());
        std::fs::write(&path, kc("/bin/bash")).unwrap();
        let err = check_generated_kubeconfig(&path, "prod").unwrap_err();
        assert!(err.to_string().contains("/bin/bash"), "{err}");
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(&dir);
    }

    #[test]
    fn cluster_and_nodegroup_normalize() {
        let l: Value = serde_json::json!({"clusters": ["prod-eu", "staging"]});
        assert_eq!(cluster_names(&l), vec!["prod-eu", "staging"]);
        let d: Value = serde_json::from_str(
            r#"{"cluster": {"name": "prod-eu", "arn": "arn:aws:eks:eu-west-1:123456789012:cluster/prod-eu", "createdAt": "2023-02-01T10:00:00+00:00", "version": "1.29", "endpoint": "https://ABC.gr7.eu-west-1.eks.amazonaws.com", "status": "ACTIVE", "certificateAuthority": {"data": "LS0t"}}}"#,
        )
        .unwrap();
        let c = normalize_cluster(&d).unwrap();
        assert_eq!(c.name, "prod-eu");
        assert_eq!(c.version.as_deref(), Some("1.29"));
        assert_eq!(c.status, "ACTIVE");
        let n: Value = serde_json::from_str(
            r#"{"nodegroup": {"nodegroupName": "workers", "status": "ACTIVE", "scalingConfig": {"minSize": 1, "maxSize": 5, "desiredSize": 3}, "instanceTypes": ["m5.large"], "amiType": "AL2_x86_64"}}"#,
        )
        .unwrap();
        let g = normalize_nodegroup(&n).unwrap();
        assert_eq!(g.name, "workers");
        assert_eq!((g.min, g.max, g.desired), (Some(1), Some(5), Some(3)));
        assert_eq!(g.instance_types, vec!["m5.large"]);
        assert_eq!(g.ami_type.as_deref(), Some("AL2_x86_64"));
    }

    #[test]
    fn cluster_name_validation() {
        assert!(validate_cluster_name("prod-eu_1").is_ok());
        assert!(validate_cluster_name("bad name").is_err());
        assert!(validate_cluster_name("").is_err());
    }
}
