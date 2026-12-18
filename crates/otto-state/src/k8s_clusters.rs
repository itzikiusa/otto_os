//! Kubernetes console — cluster (kubeconfig context) registry repository.
//!
//! One row = one `(kubeconfig file, context name)` pair plus UI defaults; see
//! migration `0114_k8s_clusters.sql` for the three `source`s (`kubeconfig`,
//! `imported`, `eks`) and `docs/design/aws-k8s-consoles.md` §3.1 for the wire
//! shape. The row IS the wire `K8sCluster` DTO (serde-derived) so the HTTP
//! layer never re-maps it. Secrets never live here — an imported kubeconfig is
//! a 0600 file under `<data_dir>/kube/`, and EKS token refresh goes through the
//! linked `aws_accounts` row.

use crate::DbPool;
use chrono::{DateTime, Utc};
use otto_core::domain::Environment;
use otto_core::{Error, Id, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sqlx::Row;

use crate::convert::{dberr, fmt, json, ts};

/// Where a cluster row came from — drives whether Otto owns the kubeconfig file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum K8sClusterSource {
    /// An existing context in `~/.kube/config` / `$KUBECONFIG` (user-owned file).
    Kubeconfig,
    /// YAML pasted in the UI → `<data_dir>/kube/<id>.yaml` (Otto-owned).
    Imported,
    /// Written by `aws eks update-kubeconfig` into `<data_dir>/kube/<id>.yaml`
    /// (Otto-owned, linked to an AWS account).
    Eks,
}

impl K8sClusterSource {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "kubeconfig" => Some(Self::Kubeconfig),
            "imported" => Some(Self::Imported),
            "eks" => Some(Self::Eks),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Kubeconfig => "kubeconfig",
            Self::Imported => "imported",
            Self::Eks => "eks",
        }
    }

    /// `true` when the kubeconfig file belongs to Otto and is removed with the row.
    pub fn otto_owned_kubeconfig(&self) -> bool {
        matches!(self, Self::Imported | Self::Eks)
    }
}

/// Wire + row shape of a registered cluster (contract §3.1 `K8sCluster`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct K8sCluster {
    pub id: Id,
    pub name: String,
    pub source: K8sClusterSource,
    /// `None` ⇒ kubectl's own default resolution (`~/.kube/config`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kubeconfig_path: Option<String>,
    pub context_name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub default_namespace: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub aws_account_id: Option<Id>,
    pub environment: Environment,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    /// Namespaces the user told Otto about. Rancher-style RBAC often forbids
    /// listing namespaces cluster-wide, so the picker cannot discover them;
    /// this list survives restarts (it used to live in the browser only).
    #[serde(default)]
    pub known_namespaces: Vec<String>,
    /// Non-secret extras (`eks_region`, `eks_cluster`, …) — `color` is lifted
    /// out of here into its own field for the UI.
    pub params: Value,
    /// Cached capability probe (`K8sCapabilities`), `None` until first probed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub capabilities: Option<Value>,
    pub created_by: Option<Id>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_used_at: Option<DateTime<Utc>>,
}

/// Insert payload. The caller picks the `id` up front because imported / EKS
/// kubeconfigs are written to `<data_dir>/kube/<id>.yaml` BEFORE the row exists
/// (the file must validate first).
pub struct NewK8sCluster {
    pub id: Id,
    pub name: String,
    pub source: K8sClusterSource,
    pub kubeconfig_path: Option<String>,
    pub context_name: String,
    pub default_namespace: Option<String>,
    pub aws_account_id: Option<Id>,
    pub environment: Environment,
    pub color: Option<String>,
    pub params: Value,
    pub created_by: Option<Id>,
}

/// Partial update — every `None` keeps the stored value. `Some(None)` on the
/// double-optional fields clears them.
#[derive(Debug, Default)]
pub struct K8sClusterPatch {
    /// Reject a change based on an older reviewed cluster.
    pub expected_updated_at: Option<DateTime<Utc>>,
    pub name: Option<String>,
    pub kubeconfig_path: Option<Option<String>>,
    pub context_name: Option<String>,
    pub default_namespace: Option<Option<String>>,
    pub environment: Option<Environment>,
    pub color: Option<Option<String>>,
    /// Replace the persisted namespace list (lowercased, deduped by the API).
    pub known_namespaces: Option<Vec<String>>,
}

fn row_to_cluster(r: &sqlx::sqlite::SqliteRow) -> Result<K8sCluster> {
    let params: Value = json(&r.get::<String, _>("params_json"))?;
    let color = params
        .get("color")
        .and_then(Value::as_str)
        .map(str::to_string);
    let known_namespaces: Vec<String> = params
        .get("known_namespaces")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let capabilities = r
        .get::<Option<String>, _>("capabilities_json")
        .as_deref()
        .map(json)
        .transpose()?;
    Ok(K8sCluster {
        id: r.get("id"),
        name: r.get("name"),
        source: K8sClusterSource::parse(&r.get::<String, _>("source"))
            .ok_or_else(|| Error::Internal("bad k8s cluster source".into()))?,
        kubeconfig_path: r.get("kubeconfig_path"),
        context_name: r.get("context_name"),
        default_namespace: r.get("default_namespace"),
        aws_account_id: r.get("aws_account_id"),
        environment: Environment::parse(&r.get::<String, _>("environment"))
            .ok_or_else(|| Error::Internal("bad k8s cluster environment".into()))?,
        color,
        known_namespaces,
        params,
        capabilities,
        created_by: r.get("created_by"),
        created_at: ts(&r.get::<String, _>("created_at"))?,
        updated_at: ts(&r.get::<String, _>("updated_at"))?,
        last_used_at: r
            .get::<Option<String>, _>("last_used_at")
            .as_deref()
            .map(ts)
            .transpose()?,
    })
}

/// Fold `color` into the stored `params_json` (it is a UI extra, not a column).
fn params_with_color(params: Value, color: Option<&str>) -> Value {
    let mut obj = match params {
        Value::Object(map) => map,
        _ => Default::default(),
    };
    match color.map(str::trim).filter(|c| !c.is_empty()) {
        Some(c) => {
            obj.insert("color".into(), Value::String(c.to_string()));
        }
        None => {
            obj.remove("color");
        }
    }
    Value::Object(obj)
}

#[derive(Clone)]
pub struct K8sClustersRepo {
    pool: DbPool,
}

impl K8sClustersRepo {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        let pool: DbPool = pool.into();
        Self { pool }
    }

    pub async fn create(&self, c: NewK8sCluster) -> Result<K8sCluster> {
        let now = fmt(Utc::now());
        let params = params_with_color(c.params, c.color.as_deref());
        sqlx::query(
            "INSERT INTO k8s_clusters (id, name, source, kubeconfig_path, context_name,
                                       default_namespace, aws_account_id, params_json,
                                       environment, created_by, created_at, updated_at)
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&c.id)
        .bind(c.name.trim())
        .bind(c.source.as_str())
        .bind(&c.kubeconfig_path)
        .bind(&c.context_name)
        .bind(&c.default_namespace)
        .bind(&c.aws_account_id)
        .bind(params.to_string())
        .bind(c.environment.as_str())
        .bind(&c.created_by)
        .bind(&now)
        .bind(&now)
        .execute(&self.pool)
        .await
        .map_err(dberr("create k8s cluster"))?;
        self.get(&c.id).await
    }

    pub async fn get(&self, id: &Id) -> Result<K8sCluster> {
        let r = sqlx::query(
            "SELECT id, name, source, kubeconfig_path, context_name, default_namespace, \
                    aws_account_id, environment, params_json, capabilities_json, created_by, \
                    created_at, updated_at, last_used_at \
             FROM k8s_clusters WHERE id = ?",
        )
        .bind(id)
        .fetch_one(&self.pool)
        .await
        .map_err(dberr("k8s cluster"))?;
        row_to_cluster(&r)
    }

    /// Cluster rows and the policy that governs each row in one SQLite read.
    pub async fn list_with_policies(
        &self,
    ) -> Result<Vec<(K8sCluster, Option<otto_core::access::AccessPolicy>)>> {
        use otto_core::access::{AccessMode, AccessPolicy, ResourceKind};
        let rows = sqlx::query(
            "SELECT c.id, c.name, c.source, c.kubeconfig_path, c.context_name, \
                    c.default_namespace, c.aws_account_id, c.environment, c.params_json, \
                    c.capabilities_json, c.created_by, c.created_at, c.updated_at, \
                    c.last_used_at, v.policy_json AS live_policy
               FROM k8s_clusters c
               LEFT JOIN resource_access_policies p
                 ON p.resource_kind = ? AND p.resource_id = c.id
               LEFT JOIN resource_access_policy_versions v
                 ON v.resource_kind = p.resource_kind AND v.resource_id = p.resource_id
                AND v.revision = p.revision
              ORDER BY c.name COLLATE NOCASE, c.id",
        )
        .bind(ResourceKind::K8sCluster.as_str())
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("list k8s clusters with policies"))?;
        rows.iter()
            .map(|row| {
                let cluster = row_to_cluster(row)?;
                let raw: Option<String> = row.get("live_policy");
                let policy = raw
                    .as_deref()
                    .map(serde_json::from_str::<AccessPolicy>)
                    .transpose()
                    .map_err(|e| Error::Internal(format!("decode cluster policy: {e}")))?
                    .filter(|policy| policy.mode == AccessMode::Enforced);
                Ok((cluster, policy))
            })
            .collect()
    }

    /// Every cluster (the registry is a global library), name-sorted.
    pub async fn list(&self) -> Result<Vec<K8sCluster>> {
        let rows = sqlx::query(
            "SELECT id, name, source, kubeconfig_path, context_name, default_namespace, \
                    aws_account_id, environment, params_json, capabilities_json, created_by, \
                    created_at, updated_at, last_used_at \
             FROM k8s_clusters ORDER BY name COLLATE NOCASE, id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(dberr("list k8s clusters"))?;
        rows.iter()
            .filter_map(|r| match row_to_cluster(r) {
                Ok(c) => Some(Ok(c)),
                Err(e) => {
                    tracing::warn!(id = %r.get::<String, _>("id"), "skipping unparseable k8s cluster row: {e}");
                    None
                }
            })
            .collect()
    }

    /// One UPDATE against the row as it is at write time: omitted columns
    /// `COALESCE` to themselves, the double-optional ones are a `CASE`, and
    /// `color` / `known_namespaces` are folded into `params_json` with an RFC 7396
    /// `json_patch` — so two PATCHes touching different fields (a rename racing
    /// a namespace add) never undo each other.
    pub async fn update(&self, id: &Id, p: K8sClusterPatch) -> Result<K8sCluster> {
        let name = p.name.map(|n| n.trim().to_string());
        let mut merge = serde_json::Map::new();
        if let Some(color) = &p.color {
            // `null` removes the key (a cleared or blank colour).
            let c = color.as_deref().map(str::trim).filter(|c| !c.is_empty());
            merge.insert(
                "color".into(),
                c.map_or(Value::Null, |c| Value::String(c.to_string())),
            );
        }
        if let Some(list) = p.known_namespaces {
            merge.insert(
                "known_namespaces".into(),
                Value::Array(list.into_iter().map(Value::String).collect()),
            );
        }
        let retarget = p.kubeconfig_path.is_some() || p.context_name.is_some();
        let expected = p.expected_updated_at.map(fmt);
        let result = sqlx::query(
            "UPDATE k8s_clusters SET name = COALESCE(?, name),
                    kubeconfig_path = CASE WHEN ? THEN ? ELSE kubeconfig_path END,
                    context_name = COALESCE(?, context_name),
                    default_namespace = CASE WHEN ? THEN ? ELSE default_namespace END,
                    environment = COALESCE(?, environment),
                    params_json = json_patch(CASE WHEN json_valid(params_json) THEN params_json ELSE '{}' END, ?),
                    capabilities_json = CASE WHEN ? THEN NULL ELSE capabilities_json END,
                    updated_at = ?
             WHERE id = ? AND (? IS NULL OR updated_at = ?)",
        )
        .bind(&name)
        .bind(p.kubeconfig_path.is_some())
        .bind(p.kubeconfig_path.flatten())
        .bind(&p.context_name)
        .bind(p.default_namespace.is_some())
        .bind(p.default_namespace.flatten())
        .bind(p.environment.map(|e| e.as_str()))
        .bind(Value::Object(merge).to_string())
        .bind(retarget)
        .bind(fmt(Utc::now()))
        .bind(id)
        .bind(&expected)
        .bind(&expected)
        .execute(&self.pool)
        .await
        .map_err(dberr("update k8s cluster"))?;
        // Keep the missing-record error distinct from a competing edit.
        let updated = self.get(id).await?;
        if result.rows_affected() == 0 && expected.is_some() {
            return Err(Error::Conflict(
                "Cluster changed. Reopen it before saving.".into(),
            ));
        }
        Ok(updated)
    }

    /// Publish a fully generated file only if the cluster has not changed
    /// while AWS was running. A competing refresh must never win twice.
    pub async fn replace_eks_config(&self, old: &K8sCluster, path: &str) -> Result<K8sCluster> {
        let mut tx = self
            .pool
            .begin()
            .await
            .map_err(dberr("begin EKS refresh"))?;
        let row = sqlx::query(
            "UPDATE k8s_clusters SET kubeconfig_path = ?, capabilities_json = NULL, updated_at = ?
             WHERE id = ? AND source = 'eks' AND updated_at = ? AND kubeconfig_path IS ?
             AND aws_account_id IS ? AND context_name = ? RETURNING *",
        )
        .bind(path)
        .bind(fmt(Utc::now()))
        .bind(&old.id)
        .bind(fmt(old.updated_at))
        .bind(&old.kubeconfig_path)
        .bind(&old.aws_account_id)
        .bind(&old.context_name)
        .fetch_optional(&mut *tx)
        .await
        .map_err(dberr("refresh EKS configuration"))?
        .ok_or_else(|| Error::Conflict("Cluster changed. Reload it before refreshing.".into()))?;
        let updated = row_to_cluster(&row)?;
        tx.commit().await.map_err(dberr("commit EKS refresh"))?;
        Ok(updated)
    }

    /// Discard a late probe from a previous configuration.
    pub async fn cache_probe(&self, cluster: &K8sCluster, caps: &Value) -> Result<()> {
        sqlx::query(
            "UPDATE k8s_clusters SET capabilities_json = ? WHERE id = ? AND updated_at = ?",
        )
        .bind(caps.to_string())
        .bind(&cluster.id)
        .bind(fmt(cluster.updated_at))
        .execute(&self.pool)
        .await
        .map_err(dberr("cache k8s probe"))?;
        Ok(())
    }

    /// Replace the cached capability probe.
    pub async fn set_capabilities(&self, id: &Id, caps: &Value) -> Result<()> {
        sqlx::query("UPDATE k8s_clusters SET capabilities_json = ? WHERE id = ?")
            .bind(caps.to_string())
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("set k8s capabilities"))?;
        Ok(())
    }

    /// Bump `last_used_at` (best-effort recency for the cluster cards).
    pub async fn touch(&self, id: &Id) -> Result<()> {
        sqlx::query("UPDATE k8s_clusters SET last_used_at = ? WHERE id = ?")
            .bind(fmt(Utc::now()))
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("touch k8s cluster"))?;
        Ok(())
    }

    /// Delete the row. Returns the deleted cluster so the caller can remove an
    /// Otto-owned kubeconfig file (`source.otto_owned_kubeconfig()`).
    pub async fn delete(&self, id: &Id) -> Result<K8sCluster> {
        let cur = self.get(id).await?;
        sqlx::query("DELETE FROM k8s_clusters WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(dberr("delete k8s cluster"))?;
        Ok(cur)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

    async fn pool() -> DbPool {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                SqliteConnectOptions::new()
                    .in_memory(true)
                    .foreign_keys(true),
            )
            .await
            .unwrap();
        crate::migrator().run(&pool).await.unwrap();
        pool.into()
    }

    fn new(id: &str, source: K8sClusterSource) -> NewK8sCluster {
        NewK8sCluster {
            id: id.into(),
            name: format!("cluster-{id}"),
            source,
            kubeconfig_path: Some("/tmp/kube.yaml".into()),
            context_name: "ctx".into(),
            default_namespace: Some("default".into()),
            aws_account_id: None,
            environment: Environment::Staging,
            color: Some("#f00".into()),
            params: serde_json::json!({"eks_region": "eu-west-1"}),
            created_by: None,
        }
    }

    #[tokio::test]
    async fn refresh_replaces_just_one_generation_and_ignores_late_probes() {
        let repo = K8sClustersRepo::new(pool().await);
        let old = repo
            .create(new("eks", K8sClusterSource::Eks))
            .await
            .unwrap();
        let caps = serde_json::json!({"metrics_server": true});
        repo.cache_probe(&old, &caps).await.unwrap();
        let fresh = repo.replace_eks_config(&old, "new.yaml").await.unwrap();
        assert_eq!(fresh.id, old.id);
        assert_eq!(fresh.params, old.params);
        assert_eq!(fresh.color, old.color);
        assert_eq!(fresh.default_namespace, old.default_namespace);
        assert_eq!(fresh.kubeconfig_path.as_deref(), Some("new.yaml"));
        assert!(fresh.capabilities.is_none());
        assert!(matches!(
            repo.replace_eks_config(&old, "late.yaml").await,
            Err(Error::Conflict(_))
        ));
        repo.cache_probe(&old, &caps).await.unwrap();
        assert!(repo.get(&old.id).await.unwrap().capabilities.is_none());
        repo.cache_probe(&fresh, &caps).await.unwrap();
        assert_eq!(repo.get(&old.id).await.unwrap().capabilities, Some(caps));
    }

    #[tokio::test]
    async fn stale_file_update_leaves_current_path_context_and_probe_untouched() {
        let repo = K8sClustersRepo::new(pool().await);
        let old = repo
            .create(new("file", K8sClusterSource::Kubeconfig))
            .await
            .unwrap();
        let patch = |target: &str| K8sClusterPatch {
            expected_updated_at: Some(old.updated_at),
            context_name: Some(target.into()),
            kubeconfig_path: Some(Some(format!("{target}.yaml"))),
            ..Default::default()
        };
        let saved = repo.update(&old.id, patch("current")).await.unwrap();
        let caps = serde_json::json!({"metrics_server":true});
        repo.cache_probe(&saved, &caps).await.unwrap();
        assert!(matches!(
            repo.update(&old.id, patch("stale")).await,
            Err(Error::Conflict(_))
        ));
        let current = repo.get(&old.id).await.unwrap();
        assert_eq!(current.kubeconfig_path.as_deref(), Some("current.yaml"));
        assert_eq!(current.context_name, "current");
        assert_eq!(current.updated_at, saved.updated_at);
        assert_eq!(current.capabilities, Some(caps));
    }

    #[tokio::test]
    async fn updating_a_saved_context_clears_its_probe_without_replacing_the_file() {
        let repo = K8sClustersRepo::new(pool().await);
        let saved = repo
            .create(new("file", K8sClusterSource::Kubeconfig))
            .await
            .unwrap();
        assert!(repo
            .replace_eks_config(&saved, "unrelated.yaml")
            .await
            .is_err());
        repo.cache_probe(&saved, &serde_json::json!({"metrics_server":true}))
            .await
            .unwrap();
        let next = repo
            .update(
                &saved.id,
                K8sClusterPatch {
                    context_name: Some("other".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert!(next.capabilities.is_none());
        assert_eq!(next.kubeconfig_path, saved.kubeconfig_path);
        assert_eq!(next.context_name, "other");
    }

    #[tokio::test]
    async fn crud_roundtrip_keeps_color_inside_params() {
        let repo = K8sClustersRepo::new(pool().await);
        let c = repo
            .create(new("a", K8sClusterSource::Imported))
            .await
            .unwrap();
        assert_eq!(c.color.as_deref(), Some("#f00"));
        assert_eq!(c.params["eks_region"], "eu-west-1");
        assert_eq!(c.params["color"], "#f00");
        assert_eq!(c.environment, Environment::Staging);
        assert!(c.capabilities.is_none());
        assert!(c.source.otto_owned_kubeconfig());

        let up = repo
            .update(
                &c.id,
                K8sClusterPatch {
                    name: Some(" renamed ".into()),
                    color: Some(None),
                    known_namespaces: None,
                    default_namespace: Some(None),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(up.name, "renamed");
        assert_eq!(up.color, None);
        assert!(up.params.get("color").is_none());
        assert_eq!(up.params["eks_region"], "eu-west-1");
        assert_eq!(up.default_namespace, None);
        assert_eq!(up.context_name, "ctx");
        // A namespace-only patch keeps the other params and the new name; a
        // colour patch then keeps the namespaces (no stale whole-row write).
        repo.update(
            &c.id,
            K8sClusterPatch {
                known_namespaces: Some(vec!["ns-a".into()]),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let up = repo
            .update(
                &c.id,
                K8sClusterPatch {
                    color: Some(Some(" #0f0 ".into())),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(up.name, "renamed");
        assert_eq!(up.color.as_deref(), Some("#0f0"));
        assert_eq!(up.known_namespaces, vec!["ns-a".to_string()]);
        assert_eq!(up.params["eks_region"], "eu-west-1");
        assert_eq!(up.environment, Environment::Staging);
        assert!(matches!(
            repo.update(&"missing".to_string(), K8sClusterPatch::default())
                .await,
            Err(Error::NotFound(_))
        ));

        repo.set_capabilities(&c.id, &serde_json::json!({"metrics_server": true}))
            .await
            .unwrap();
        repo.touch(&c.id).await.unwrap();
        let got = repo.get(&c.id).await.unwrap();
        assert_eq!(got.capabilities.unwrap()["metrics_server"], true);
        assert!(got.last_used_at.is_some());

        repo.create(new("b", K8sClusterSource::Kubeconfig))
            .await
            .unwrap();
        assert_eq!(repo.list().await.unwrap().len(), 2);

        let deleted = repo.delete(&c.id).await.unwrap();
        assert_eq!(deleted.id, "a");
        assert!(matches!(repo.get(&c.id).await, Err(Error::NotFound(_))));
        assert_eq!(repo.list().await.unwrap().len(), 1);
    }

    #[test]
    fn source_parse_roundtrip() {
        for s in ["kubeconfig", "imported", "eks"] {
            assert_eq!(K8sClusterSource::parse(s).unwrap().as_str(), s);
        }
        assert!(K8sClusterSource::parse("nope").is_none());
        assert!(!K8sClusterSource::Kubeconfig.otto_owned_kubeconfig());
    }

    #[test]
    fn wire_shape_omits_empty_optionals() {
        let c = K8sCluster {
            id: "x".into(),
            name: "n".into(),
            source: K8sClusterSource::Kubeconfig,
            kubeconfig_path: None,
            context_name: "c".into(),
            default_namespace: None,
            aws_account_id: None,
            environment: Environment::Dev,
            color: None,
            known_namespaces: Vec::new(),
            params: serde_json::json!({}),
            capabilities: None,
            created_by: None,
            created_at: Utc::now(),
            updated_at: Utc::now(),
            last_used_at: None,
        };
        let v = serde_json::to_value(&c).unwrap();
        assert_eq!(v["source"], "kubeconfig");
        assert_eq!(v["environment"], "dev");
        assert!(v.get("kubeconfig_path").is_none());
        assert!(v.get("capabilities").is_none());
        assert!(v["created_by"].is_null());
    }
}
