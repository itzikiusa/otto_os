//! Brokers service — the façade the HTTP handlers call.
//!
//! Owns cluster CRUD (secrets → Keychain), a per-cluster `rdkafka` client pool
//! (evicted on edit/delete), the schema-registry clients, and the metrics
//! sampler state. Blocking librdkafka calls run on `spawn_blocking`; admin /
//! producer calls are awaited directly.

use crate::decode::{
    avro_payload, avro_to_json_with, confluent_frame, decode_payload, to_preview,
    undecoded_schema_payload,
};
use crate::group_lag_cache::{GroupLagCache, LAG_WAIT};
use crate::kafka::{is_internal, KafkaClient, KafkaConnSpec, MAX_CONSUME_BYTES};
use crate::metrics::{self, ClusterMetricState};
use crate::proxy::BrokerTunnel;
use crate::schema_registry::SchemaRegistry;
use crate::types::*;
use dashmap::DashMap;
use otto_core::redact;
use otto_core::secrets::SecretStore;
use otto_core::{Error, Id, Result};
use otto_state::{
    BrokerAuditRepo, BrokerClusterRow, BrokerClustersRepo, BrokerOpsRepo, LagAlertRow,
    NewBrokerCluster, NewLagAlert, UpdateBrokerCluster,
};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const POOL_TTL: Duration = Duration::from_secs(30 * 60);
const POLICY_TTL: Duration = Duration::from_secs(10 * 60);
const MAX_CONSUME: usize = 5000;
/// Cap on a peek's client-sent `max_wait_ms`. The poll runs on an
/// uncancellable blocking thread holding a pooled consumer, so a dropped
/// request cannot stop it; 30 s is the largest internal caller's wait.
const MAX_CONSUME_WAIT_MS: u64 = 30_000;

/// `req` with its client-controlled bounds clamped: `limit` to
/// `1..=MAX_CONSUME` and `max_wait_ms` to `MAX_CONSUME_WAIT_MS`.
fn bounded_consume_req(req: &ConsumeReq) -> ConsumeReq {
    ConsumeReq {
        limit: req.limit.clamp(1, MAX_CONSUME),
        max_wait_ms: req.max_wait_ms.map(|w| w.min(MAX_CONSUME_WAIT_MS)),
        ..req.clone()
    }
}

/// One operation owns all resources needed by its client, including across
/// uncancellable blocking calls. Eviction only prevents future reuse.
struct ConnectionLease {
    client: KafkaClient,
    registry: Option<Arc<SchemaRegistry>>,
    tunnel: Option<Arc<BrokerTunnel>>,
    /// Scrape settings belong to the same profile revision as the transport.
    metrics: Option<(String, bool)>,
}
impl std::ops::Deref for ConnectionLease {
    type Target = KafkaClient;
    fn deref(&self) -> &Self::Target {
        &self.client
    }
}

struct Pooled {
    lease: Arc<ConnectionLease>,
    created: Instant,
    /// Last time `client_for` handed this entry out. Drives the idle reaper
    /// (`reap_idle`) so an untouched cluster's librdkafka handles + SSH SOCKS
    /// child are torn down instead of lingering until edit/delete/restart.
    last_used: Instant,
}

/// Transient Kafka export payload (no `Debug`: may hold opted-in secrets).
#[derive(Clone)]
pub struct BrokerExportRecord {
    pub record: serde_json::Value,
    pub sasl_password: Option<String>,
    pub schema_registry_password: Option<String>,
}

/// Normalized portable Kafka cluster import item (no `Debug`: may carry opted-in secrets).
#[derive(Clone)]
pub struct PortableKafkaImport {
    pub name: String,
    pub params: serde_json::Value,
    pub sasl_password: Option<String>,
    pub schema_registry_password: Option<String>,
    pub section_id: Option<Id>,
    pub environment: Option<otto_core::domain::Environment>,
    pub read_only: Option<bool>,
}

pub struct BrokersService {
    repo: BrokerClustersRepo,
    secrets: Arc<dyn SecretStore>,
    pool: DashMap<Id, Pooled>,
    /// Per-cluster SSH tunnel + Kafka proxy (only for clusters with `ssh`).
    tunnels: DashMap<Id, Arc<BrokerTunnel>>,
    /// Per-cluster single-flight locks for the MISS paths of [`Self::client_for`]
    /// and [`Self::tunnel_for`]. Without them, concurrent first opens (the page
    /// loading topics, groups and metrics together) each opened a tunnel and a
    /// client; the later insert replaced the earlier one in both maps, the
    /// earlier tunnel's last `Arc` went with its evicted pool entry, and its ssh
    /// child died under a client still in use ("broker transport failure").
    /// Two maps, because `client_for`'s miss path calls `tunnel_for`.
    client_locks: DashMap<Id, Arc<tokio::sync::Mutex<()>>>,
    tunnel_locks: DashMap<Id, Arc<tokio::sync::Mutex<()>>>,
    samplers: DashMap<Id, Arc<Mutex<ClusterMetricState>>>,
    /// Per-cluster single-flight gate for the metrics watermark sweep. Held by
    /// the (uncancellable) blocking sweep itself, so a poll that arrives while
    /// one runs — or after its HTTP request was dropped — serves the cached
    /// total instead of starting a second cluster-wide ListOffsets pass.
    sweep_locks: DashMap<Id, Arc<tokio::sync::Mutex<()>>>,
    /// Per-cluster single-flight gate for Prometheus scrapes so multiple windows
    /// share one timed scrape and off-mutex blocking parse.
    prom_locks: DashMap<Id, Arc<tokio::sync::Mutex<()>>>,
    /// `(cluster, topic)` → (fetched_at, cleanup.policy). The policy almost
    /// never changes; the Topics tab refreshes counts every 5 s and used to
    /// re-describe 50 topic configs serially each time.
    policy_cache: DashMap<(Id, String), (Instant, Option<String>)>,
    /// Per-cluster negative cache: present once a consumer-group operation has
    /// been refused by the broker's ACLs (`GroupAuthorizationFailed`). While
    /// present we short-circuit group ops instead of re-hitting the broker (no
    /// repeated auth errors); cleared on cluster edit/delete so a re-grant or
    /// credential change re-probes.
    group_denied: DashMap<Id, ()>,
    /// Per-group total lag for the Groups list (bounded job + short TTL).
    group_lags: Arc<GroupLagCache>,
    audit: Option<BrokerAuditRepo>,
    /// Broker operator workflow tables (lag alerts + replay evidence). Optional
    /// so the crate can be constructed without a state pool in unit tests.
    ops: Option<BrokerOpsRepo>,
}

fn secret_ref_for(id: &Id) -> String {
    format!("broker-{id}")
}
fn sr_secret_ref_for(id: &Id) -> String {
    format!("broker-sr-{id}")
}
fn join(e: tokio::task::JoinError) -> Error {
    Error::Internal(format!("broker task: {e}"))
}
/// The single-flight lock for `id` in `locks` (created on first use).
fn open_lock(
    locks: &DashMap<Id, Arc<tokio::sync::Mutex<()>>>,
    id: &Id,
) -> Arc<tokio::sync::Mutex<()>> {
    locks
        .entry(id.clone())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

impl BrokersService {
    /// Kafka tunnels (SSH + local proxy) a daemon restart closes; clients
    /// connected through them disconnect (the restart dialog).
    pub fn restart_impact(&self) -> Vec<otto_core::restart::ImpactItem> {
        let labels = ("Kafka tunnel", "Kafka tunnels");
        vec![otto_core::restart::ImpactItem::new(
            false,
            "broker_tunnels",
            labels,
            self.tunnels.len(),
            vec![],
        )]
    }

    pub fn new(
        repo: BrokerClustersRepo,
        secrets: Arc<dyn SecretStore>,
        audit: Option<BrokerAuditRepo>,
    ) -> Self {
        Self {
            repo,
            secrets,
            pool: DashMap::new(),
            tunnels: DashMap::new(),
            client_locks: DashMap::new(),
            tunnel_locks: DashMap::new(),
            samplers: DashMap::new(),
            sweep_locks: DashMap::new(),
            prom_locks: DashMap::new(),
            policy_cache: DashMap::new(),
            group_denied: DashMap::new(),
            group_lags: Arc::default(),
            audit,
            ops: None,
        }
    }

    /// Attach the operator-workflow repo (lag alerts + replay evidence). The
    /// daemon wiring (`otto-server` `boot/build.rs`) and its test fixture chain
    /// this; without it every lag-alert call fails "ops repo not initialised".
    ///
    /// Attaching it at boot also marks replays left `running` by a previous
    /// daemon as `interrupted` (data-integrity-4-05): only rows created
    /// before this instant, so a replay started right after boot is safe.
    /// (`new` has no ops repo, so the sweep lives here; both run once at boot.)
    pub fn with_ops(mut self, ops: BrokerOpsRepo) -> Self {
        if let Ok(rt) = tokio::runtime::Handle::try_current() {
            let (sweep, boot) = (ops.clone(), chrono::Utc::now());
            rt.spawn(async move {
                match sweep.mark_interrupted_replays(boot).await {
                    Ok(0) => {}
                    Ok(n) => {
                        tracing::warn!(count = n, "broker replays interrupted by a daemon stop")
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "marking interrupted broker replays failed")
                    }
                }
            });
        }
        self.ops = Some(ops);
        self
    }

    /// Record/clear the group-access verdict from a group-op result, returning
    /// the result unchanged. A `Forbidden` from a group op is the ACL denial
    /// (only `kafka::group_err` produces it); a success clears any stale denial.
    fn note_group_result<T>(&self, id: &Id, res: Result<T>) -> Result<T> {
        match &res {
            Err(Error::Forbidden(_)) => {
                self.group_denied.insert(id.clone(), ());
            }
            Ok(_) => {
                self.group_denied.remove(id);
            }
            Err(_) => {}
        }
        res
    }

    /// Persist an audit row for a broker write (best-effort; no-op without an
    /// audit repo). Called from the HTTP write handlers, which hold the
    /// authenticated `user_id`.
    pub(crate) async fn audit_write(
        &self,
        cluster_id: &Id,
        user_id: &Id,
        op: &str,
        detail: serde_json::Value,
    ) {
        if let Some(ref a) = self.audit {
            let _ = a.record(cluster_id, user_id, op, detail).await;
        }
    }

    // ---- cluster CRUD -----------------------------------------------------

    pub async fn list_clusters(&self, ws: &Id) -> Result<Vec<BrokerCluster>> {
        Ok(self
            .repo
            .list_visible(ws)
            .await?
            .into_iter()
            .map(row_to_cluster)
            .collect())
    }

    /// Fetch the persisted row (handlers need `workspace_id` for the role gate).
    pub async fn get_row(&self, id: &Id) -> Result<BrokerClusterRow> {
        self.repo.get(id).await
    }

    pub async fn get_cluster(&self, id: &Id) -> Result<BrokerCluster> {
        Ok(row_to_cluster(self.repo.get(id).await?))
    }

    /// Explicit root-only portable export of saved Kafka clusters. Mirrors
    /// `ConnectionsService::export_profiles_batch`: verifies active root once,
    /// loads clusters in `(name, id)` order, never touches Keychain when
    /// `include_passwords` is false (or the format does not support `"kafka"`),
    /// and reads referenced SASL + Schema Registry secrets concurrently with
    /// fail-closed semantics when opted in.
    #[allow(clippy::too_many_arguments)]
    pub async fn export_profiles_batch(
        &self,
        actor_id: &Id,
        pool: &otto_state::DbPool,
        scope_all: bool,
        workspace_ids: &[Id],
        connection_ids: &[Id],
        include_passwords: bool,
        password_kinds: &[&str],
    ) -> Result<Vec<BrokerExportRecord>> {
        use futures_util::stream::{self, StreamExt};
        use std::collections::HashSet;

        const MAX_PROFILES: usize = 10_000;
        const SECRET_CONCURRENCY: usize = 8;

        let actor = otto_state::UsersRepo::new(pool.clone())
            .get(actor_id)
            .await?;
        if actor.disabled || !actor.is_root {
            return Err(Error::Forbidden(
                "connection export requires an active root user".into(),
            ));
        }

        let rows = self
            .repo
            .list_all_ordered((MAX_PROFILES + 1) as i64)
            .await?;
        if rows.len() > MAX_PROFILES {
            return Err(Error::Invalid(
                "Connection export exceeds 10,000 profiles".into(),
            ));
        }

        let ws_set: HashSet<&str> = workspace_ids.iter().map(String::as_str).collect();
        let conn_set: HashSet<&str> = connection_ids.iter().map(String::as_str).collect();
        let wants_kafka_secrets = include_passwords
            && (password_kinds.contains(&"*") || password_kinds.contains(&"kafka"));

        #[derive(Clone, Copy)]
        enum SecretSlot {
            Sasl,
            SchemaRegistry,
        }

        let mut records: Vec<serde_json::Value> = Vec::with_capacity(rows.len());
        let mut secret_jobs: Vec<(usize, SecretSlot, String)> = Vec::new();
        for row in rows {
            if !conn_set.is_empty() && !conn_set.contains(row.id.as_str()) {
                continue;
            }
            if !scope_all
                && row
                    .workspace_id
                    .as_deref()
                    .is_some_and(|w| !ws_set.contains(w))
            {
                continue;
            }
            let ssh: Option<SshTunnelConfig> = row
                .ssh_config
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok());
            let mut params = serde_json::json!({
                "bootstrap_servers": row.bootstrap_servers,
                "security_protocol": row.security_protocol,
                "tls_skip_verify": row.tls_skip_verify,
            });
            if let Some(m) = &row.sasl_mechanism {
                params["sasl_mechanism"] = serde_json::json!(m);
            }
            if let Some(u) = &row.sasl_username {
                params["sasl_username"] = serde_json::json!(u);
            }
            if let Some(u) = &row.schema_registry_url {
                params["schema_registry_url"] = serde_json::json!(u);
            }
            if let Some(u) = &row.schema_registry_username {
                params["schema_registry_username"] = serde_json::json!(u);
            }
            if let Some(u) = &row.metrics_url {
                params["metrics_url"] = serde_json::json!(u);
            }
            if let Some(c) = &row.color {
                params["color"] = serde_json::json!(c);
            }
            if let Some(s) = ssh {
                params["ssh"] = serde_json::to_value(s).unwrap_or(serde_json::Value::Null);
            }
            let record = serde_json::json!({
                "id": row.id,
                "workspace_id": row.workspace_id,
                "name": row.name,
                "kind": "kafka",
                "params": params,
                "section_id": row.section_id,
                "environment": row.environment,
                "read_only": row.read_only,
                "created_by": row.created_by,
                "created_at": row.created_at,
            });
            let idx = records.len();
            if wants_kafka_secrets {
                if let Some(r) = row.secret_ref {
                    secret_jobs.push((idx, SecretSlot::Sasl, r));
                }
                if let Some(r) = row.sr_secret_ref {
                    secret_jobs.push((idx, SecretSlot::SchemaRegistry, r));
                }
            }
            records.push(record);
        }

        let mut sasl_pws: Vec<Option<String>> = vec![None; records.len()];
        let mut sr_pws: Vec<Option<String>> = vec![None; records.len()];
        if !secret_jobs.is_empty() {
            let secrets = Arc::clone(&self.secrets);
            let fetched: Vec<Result<(usize, SecretSlot, String)>> = stream::iter(secret_jobs)
                .map(move |(idx, slot, reference)| {
                    let secrets = Arc::clone(&secrets);
                    async move {
                        let secret = otto_core::secrets::get_async(&secrets, &reference)
                            .await
                            .map_err(|_| {
                                Error::Internal(
                                    "Could not read a saved connection credential; no export was produced"
                                        .into(),
                                )
                            })?
                            .ok_or_else(|| {
                                Error::Conflict(
                                    "A saved connection credential is missing; reconnect it or export without passwords"
                                        .into(),
                                )
                            })?;
                        Ok((idx, slot, secret))
                    }
                })
                .buffer_unordered(SECRET_CONCURRENCY)
                .collect()
                .await;
            for item in fetched {
                let (idx, slot, secret) = item?;
                match slot {
                    SecretSlot::Sasl => sasl_pws[idx] = Some(secret),
                    SecretSlot::SchemaRegistry => sr_pws[idx] = Some(secret),
                }
            }
        }

        Ok(records
            .into_iter()
            .zip(sasl_pws)
            .zip(sr_pws)
            .map(
                |((record, sasl_password), schema_registry_password)| BrokerExportRecord {
                    record,
                    sasl_password,
                    schema_registry_password,
                },
            )
            .collect())
    }

    /// Parse a portable import item into a validated [`UpsertClusterReq`],
    /// preserving unspecified fields when updating an existing cluster.
    pub fn parse_portable_import_req(
        item: PortableKafkaImport,
        existing: Option<&BrokerCluster>,
    ) -> Result<UpsertClusterReq> {
        let p = item
            .params
            .as_object()
            .ok_or_else(|| Error::Invalid("kafka params must be an object".into()))?;
        let opt_str = |k: &str| -> Option<String> {
            p.get(k)
                .and_then(|v| v.as_str())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        };
        let bootstrap_servers = opt_str("bootstrap_servers")
            .or_else(|| existing.map(|e| e.bootstrap_servers.clone()))
            .ok_or_else(|| Error::Invalid("kafka profile requires bootstrap_servers".into()))?;
        let security_protocol = match p.get("security_protocol").and_then(|v| v.as_str()) {
            Some(raw) => SecurityProtocol::parse(raw)
                .ok_or_else(|| Error::Invalid(format!("unknown security_protocol: {raw}")))?,
            None => existing
                .map(|e| e.security_protocol)
                .unwrap_or(SecurityProtocol::Plaintext),
        };
        let sasl_mechanism =
            match p.get("sasl_mechanism") {
                Some(serde_json::Value::Null) => None,
                Some(v) => {
                    let raw = v
                        .as_str()
                        .ok_or_else(|| Error::Invalid("invalid sasl_mechanism".into()))?;
                    if raw.is_empty() {
                        None
                    } else {
                        Some(SaslMechanism::parse(raw).ok_or_else(|| {
                            Error::Invalid(format!("unknown sasl_mechanism: {raw}"))
                        })?)
                    }
                }
                None => existing.and_then(|e| e.sasl_mechanism),
            };
        let ssh: Option<Option<SshTunnelConfig>> = match p.get("ssh") {
            Some(serde_json::Value::Null) => Some(None),
            Some(v) => Some(Some(serde_json::from_value(v.clone()).map_err(|e| {
                Error::Invalid(format!("invalid kafka ssh config: {e}"))
            })?)),
            None => None,
        };
        let merged_opt = |k: &str, prev: Option<&String>| -> Option<String> {
            if p.contains_key(k) {
                opt_str(k)
            } else {
                prev.cloned()
            }
        };
        Ok(UpsertClusterReq {
            name: existing.map_or(item.name, |e| e.name.clone()),
            bootstrap_servers,
            security_protocol,
            sasl_mechanism,
            sasl_username: merged_opt(
                "sasl_username",
                existing.and_then(|e| e.sasl_username.as_ref()),
            ),
            sasl_password: if existing.is_some() {
                None
            } else {
                item.sasl_password
            },
            tls_skip_verify: p
                .get("tls_skip_verify")
                .and_then(|v| v.as_bool())
                .or_else(|| existing.map(|e| e.tls_skip_verify)),
            schema_registry_url: merged_opt(
                "schema_registry_url",
                existing.and_then(|e| e.schema_registry_url.as_ref()),
            ),
            schema_registry_username: merged_opt(
                "schema_registry_username",
                existing.and_then(|e| e.schema_registry_username.as_ref()),
            ),
            schema_registry_password: if existing.is_some() {
                None
            } else {
                item.schema_registry_password
            },
            metrics_url: merged_opt("metrics_url", existing.and_then(|e| e.metrics_url.as_ref())),
            color: merged_opt("color", existing.and_then(|e| e.color.as_ref())),
            ssh,
            section_id: item.section_id.map(Some),
            environment: item.environment,
            read_only: item.read_only,
        })
    }

    pub async fn create_from_portable_import(
        &self,
        created_by: Id,
        item: PortableKafkaImport,
    ) -> Result<serde_json::Value> {
        let req = Self::parse_portable_import_req(item, None)?;
        let cluster = self.create_cluster(None, created_by, req).await?;
        serde_json::to_value(cluster)
            .map_err(|e| Error::Internal(format!("serialize cluster: {e}")))
    }

    pub async fn update_from_portable_import(
        &self,
        id: &Id,
        item: PortableKafkaImport,
    ) -> Result<serde_json::Value> {
        let existing = self.get_cluster(id).await?;
        let req = Self::parse_portable_import_req(item, Some(&existing))?;
        let cluster = self.update_cluster(id, req).await?;
        serde_json::to_value(cluster)
            .map_err(|e| Error::Internal(format!("serialize cluster: {e}")))
    }

    pub async fn create_cluster(
        &self,
        workspace_id: Option<Id>,
        created_by: Id,
        req: UpsertClusterReq,
    ) -> Result<BrokerCluster> {
        validate(&req)?;
        let row = self
            .repo
            .create(NewBrokerCluster {
                workspace_id,
                name: req.name.clone(),
                bootstrap_servers: req.bootstrap_servers.clone(),
                security_protocol: req.security_protocol.as_str().to_string(),
                sasl_mechanism: req.sasl_mechanism.map(|m| m.as_str().to_string()),
                sasl_username: norm(req.sasl_username.clone()),
                secret_ref: None,
                tls_skip_verify: req.tls_skip_verify.unwrap_or(false),
                schema_registry_url: norm(req.schema_registry_url.clone()),
                schema_registry_username: norm(req.schema_registry_username.clone()),
                sr_secret_ref: None,
                metrics_url: norm(req.metrics_url.clone()),
                color: norm(req.color.clone()),
                ssh_config: ssh_to_json(req.ssh.clone().flatten().as_ref()),
                section_id: req.section_id.clone().flatten(),
                environment: req.environment.unwrap_or_default().as_str().to_string(),
                read_only: req.read_only.unwrap_or(false),
                created_by,
            })
            .await?;

        // Stash secrets now that we have an id, then point the row at the refs.
        let mut secret_ref = None;
        let mut sr_secret_ref = None;
        if let Some(pw) = nonempty(req.sasl_password) {
            let r = secret_ref_for(&row.id);
            otto_core::secrets::put_async(&self.secrets, &r, &pw).await?;
            secret_ref = Some(Some(r));
        }
        if let Some(pw) = nonempty(req.schema_registry_password) {
            let r = sr_secret_ref_for(&row.id);
            otto_core::secrets::put_async(&self.secrets, &r, &pw).await?;
            sr_secret_ref = Some(Some(r));
        }
        if secret_ref.is_some() || sr_secret_ref.is_some() {
            let updated = self
                .repo
                .update(
                    &row.id,
                    full_update(&row, secret_ref, sr_secret_ref, None, None, None),
                )
                .await?;
            return Ok(row_to_cluster(updated));
        }
        Ok(row_to_cluster(row))
    }

    pub async fn update_cluster(&self, id: &Id, req: UpsertClusterReq) -> Result<BrokerCluster> {
        validate(&req)?;
        let gate = open_lock(&self.client_locks, id);
        let _changing = gate.lock().await;
        let row = self.repo.get(id).await?;
        // A stored password goes only to the address it was saved for (B-5,
        // as AZ2-02 for connections): moving the brokers, the protocol or
        // mechanism (TLS / SASL off would send it in clear), certificate
        // checks or the tunnel needs the SASL password again; moving the
        // Schema Registry needs its password again.
        let (sasl_moved, sr_moved) = secret_moves(&row, &req);
        otto_core::secrets::require_secret_for_moved_address(
            sasl_moved,
            req.sasl_password.is_some(),
            row.secret_ref.is_some(),
        )?;
        otto_core::secrets::require_secret_for_moved_address(
            sr_moved,
            req.schema_registry_password.is_some(),
            row.sr_secret_ref.is_some(),
        )?;

        // Secret handling: absent password = keep; non-empty = set; empty = clear.
        // A new password goes under a FRESH key; the superseded / cleared key is
        // deleted only after the row update succeeds, and the fresh keys are
        // deleted if it fails (R8) — the row and its passwords never disagree.
        let mut change = SecretChanges::default();
        let secret_ref = match self
            .secret_change(
                &secret_ref_for(id),
                row.secret_ref.clone(),
                req.sasl_password,
                &mut change,
            )
            .await
        {
            Ok(r) => r,
            Err(e) => return Err(change.rollback(&self.secrets, e).await),
        };
        let sr_secret_ref = match self
            .secret_change(
                &sr_secret_ref_for(id),
                row.sr_secret_ref.clone(),
                req.schema_registry_password,
                &mut change,
            )
            .await
        {
            Ok(r) => r,
            Err(e) => return Err(change.rollback(&self.secrets, e).await),
        };

        let u = UpdateBrokerCluster {
            name: req.name,
            bootstrap_servers: req.bootstrap_servers,
            security_protocol: req.security_protocol.as_str().to_string(),
            sasl_mechanism: req.sasl_mechanism.map(|m| m.as_str().to_string()),
            sasl_username: norm(req.sasl_username),
            tls_skip_verify: req.tls_skip_verify.unwrap_or(row.tls_skip_verify),
            schema_registry_url: norm(req.schema_registry_url),
            schema_registry_username: norm(req.schema_registry_username),
            metrics_url: norm(req.metrics_url),
            color: norm(req.color),
            // absent ssh = keep; null = clear; object = set.
            ssh_config: req.ssh.map(|inner| ssh_to_json(inner.as_ref())),
            // absent section = keep; null = ungroup; id = file under section.
            section_id: req.section_id,
            secret_ref,
            sr_secret_ref,
            // absent environment/read_only PRESERVE the write-guard.
            environment: req.environment.map(|e| e.as_str().to_string()),
            read_only: req.read_only,
        };
        let updated = match self.repo.update(id, u).await {
            Ok(u) => u,
            Err(e) => return Err(change.rollback(&self.secrets, e).await),
        };
        for old in change.retire {
            let _ = otto_core::secrets::delete_async(&self.secrets, &old).await;
        }
        self.evict(id);
        Ok(row_to_cluster(updated))
    }

    pub async fn delete_cluster(&self, id: &Id) -> Result<()> {
        let gate = open_lock(&self.client_locks, id);
        let _changing = gate.lock().await;
        let row = self.repo.get(id).await?;
        if let Some(r) = &row.secret_ref {
            let _ = otto_core::secrets::delete_async(&self.secrets, r).await;
        }
        if let Some(r) = &row.sr_secret_ref {
            let _ = otto_core::secrets::delete_async(&self.secrets, r).await;
        }
        self.repo.delete(id).await?;
        self.evict(id);
        self.samplers.remove(id);
        self.prom_locks.remove(id);
        self.policy_cache.retain(|(cid, _), _| cid != id);
        Ok(())
    }

    /// Stage a secret change and return the repo three-state ref update. A
    /// new value is written under a fresh key (recorded in `change.written`);
    /// the key it supersedes, or a cleared one, goes to `change.retire` for
    /// deletion once the row update has succeeded.
    async fn secret_change(
        &self,
        base_key: &str,
        existing: Option<String>,
        provided: Option<String>,
        change: &mut SecretChanges,
    ) -> Result<Option<Option<String>>> {
        match provided {
            None => Ok(None), // keep
            Some(pw) if pw.is_empty() => {
                // explicit clear
                change.retire.extend(existing);
                Ok(Some(None))
            }
            Some(pw) => {
                let key = format!("{base_key}-{}", otto_core::new_id());
                otto_core::secrets::put_async(&self.secrets, &key, &pw).await?;
                change.written.push(key.clone());
                change.retire.extend(existing);
                Ok(Some(Some(key)))
            }
        }
    }

    fn evict(&self, id: &Id) {
        let evicted = (self.pool.remove(id), self.tunnels.remove(id));
        // librdkafka destruction can join threads; keep it off runtime workers.
        tokio::task::spawn_blocking(move || drop(evicted));
        self.policy_cache.retain(|(cid, _), _| cid != id);
        self.samplers.remove(id);
        self.prom_locks.remove(id);
        // Re-probe group access after a credential/config change.
        self.group_denied.remove(id);
        self.group_lags.forget_cluster(id);
    }

    // ---- connection pool --------------------------------------------------

    /// Get-or-open the cached SSH tunnel + Kafka proxy for a cluster.
    async fn tunnel_for(
        &self,
        id: &Id,
        ssh: &SshTunnelConfig,
        bootstrap: &str,
        uses_tls: bool,
        skip_verify: bool,
    ) -> Result<Arc<BrokerTunnel>> {
        if let Some(t) = self.live_tunnel(id) {
            return Ok(t);
        }
        // Single-flight: one opener per cluster; the others wait and reuse it.
        let lock = open_lock(&self.tunnel_locks, id);
        let _opening = lock.lock().await;
        if let Some(t) = self.live_tunnel(id) {
            return Ok(t);
        }
        let t = Arc::new(BrokerTunnel::open(ssh, bootstrap, uses_tls, skip_verify).await?);
        self.tunnels.insert(id.clone(), t.clone());
        Ok(t)
    }

    /// The cached tunnel for `id`, when its ssh child is still alive.
    fn live_tunnel(&self, id: &Id) -> Option<Arc<BrokerTunnel>> {
        let t = self.tunnels.get(id)?;
        t.is_alive().then(|| t.clone())
    }

    /// Resolve a cluster row into a librdkafka spec + schema-registry client,
    /// establishing the SSH tunnel first when the profile carries one. With a
    /// tunnel, librdkafka talks plaintext to the local proxy (TLS/SASL ride
    /// through it), and the registry/metrics clients use the SOCKS proxy.
    async fn prepare(
        &self,
        row: &BrokerClusterRow,
    ) -> Result<(
        KafkaConnSpec,
        Option<Arc<SchemaRegistry>>,
        Option<Arc<BrokerTunnel>>,
    )> {
        let sasl_password = match &row.secret_ref {
            Some(r) => otto_core::secrets::get_async(&self.secrets, r).await?,
            None => None,
        };
        let security = SecurityProtocol::parse(&row.security_protocol).unwrap_or_default();
        let mut spec = KafkaConnSpec {
            bootstrap_servers: row.bootstrap_servers.clone(),
            security_protocol: security,
            sasl_mechanism: row.sasl_mechanism.as_deref().and_then(SaslMechanism::parse),
            sasl_username: row.sasl_username.clone(),
            sasl_password,
            tls_skip_verify: row.tls_skip_verify,
        };

        let ssh: Option<SshTunnelConfig> = row
            .ssh_config
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok());

        let (tunnel, socks_url) = match &ssh {
            Some(cfg) => {
                let t = self
                    .tunnel_for(
                        &row.id,
                        cfg,
                        &row.bootstrap_servers,
                        security.uses_tls(),
                        row.tls_skip_verify,
                    )
                    .await?;
                // librdkafka connects in plaintext to the local proxy; the proxy
                // performs the real TLS to the broker and relays SASL untouched.
                spec.bootstrap_servers = t.local_bootstrap();
                spec.security_protocol = local_security(security);
                spec.tls_skip_verify = false;
                let url = t.socks_url();
                (Some(t), Some(url))
            }
            None => (None, None),
        };

        let registry = match &row.schema_registry_url {
            Some(url) if !url.is_empty() => {
                let pw = match &row.sr_secret_ref {
                    Some(r) => otto_core::secrets::get_async(&self.secrets, r).await?,
                    None => None,
                };
                Some(Arc::new(SchemaRegistry::new(
                    url,
                    row.schema_registry_username.clone(),
                    pw,
                    row.tls_skip_verify,
                    socks_url.clone(),
                )?))
            }
            _ => None,
        };
        Ok((spec, registry, tunnel))
    }

    /// Pooled client for a cluster (reconnects if missing, stale, or its tunnel
    /// has died).
    async fn client_for(
        &self,
        id: &Id,
    ) -> Result<(Arc<ConnectionLease>, Option<Arc<SchemaRegistry>>)> {
        if let Some(hit) = self.pooled_client(id) {
            return Ok(hit);
        }
        // Single-flight: one opener per cluster; concurrent misses wait and then
        // take the entry it inserted instead of replacing it (see
        // `client_locks`).
        let lock = open_lock(&self.client_locks, id);
        let _opening = lock.lock().await;
        if let Some(hit) = self.pooled_client(id) {
            return Ok(hit);
        }
        let row = self.repo.get(id).await?;
        let (spec, registry, tunnel) = self.prepare(&row).await?;
        let client = Arc::new(ConnectionLease {
            client: tokio::task::spawn_blocking(move || KafkaClient::connect(&spec))
                .await
                .map_err(join)??,
            registry: registry.clone(),
            tunnel,
            metrics: row
                .metrics_url
                .clone()
                .map(|url| (url, row.tls_skip_verify)),
        });
        let now = Instant::now();
        let replaced = self.pool.insert(
            id.clone(),
            Pooled {
                lease: client.clone(),
                created: now,
                last_used: now,
            },
        );
        // Dropping the superseded `Pooled` can be the last `Arc` ref to an old
        // `KafkaClient`, running `rd_kafka_destroy` (blocking thread join).
        // Keep it off runtime workers just like `evict` and `reap_idle`.
        if let Some(old) = replaced {
            match tokio::runtime::Handle::try_current() {
                Ok(h) => {
                    h.spawn_blocking(move || drop(old));
                }
                Err(_) => drop(old),
            }
        }
        Ok((client, registry))
    }

    /// The pooled client for `id` when it is fresh and its tunnel (if any) is
    /// alive. `get_mut` so a hit refreshes `last_used` (keeps an actively-used
    /// cluster off the idle reaper); the guard is dropped on return, before any
    /// miss path touches the same shard, so there's no self-deadlock.
    fn pooled_client(
        &self,
        id: &Id,
    ) -> Option<(Arc<ConnectionLease>, Option<Arc<SchemaRegistry>>)> {
        let mut p = self.pool.get_mut(id)?;
        let tunnel_ok = p.lease.tunnel.as_ref().is_none_or(|t| t.is_alive());
        if p.created.elapsed() < POOL_TTL && tunnel_ok {
            p.last_used = Instant::now();
            return Some((p.lease.clone(), p.lease.registry.clone()));
        }
        None
    }

    /// Evict pooled clients (and their SSH tunnels) idle longer than `idle`.
    /// Nothing else closes an untouched cluster's librdkafka handles or its
    /// `ssh -D` SOCKS child — `POOL_TTL` is only a reconnect gate checked on the
    /// next `client_for`, which an idle cluster never triggers. A background
    /// reaper calls this on a timer so those resources are reclaimed. Returns the
    /// number of clusters reaped.
    pub fn reap_idle(&self, idle: Duration) -> usize {
        let stale: Vec<Id> = self
            .pool
            .iter()
            .filter(|e| e.value().last_used.elapsed() > idle)
            .map(|e| e.key().clone())
            .collect();
        let mut evicted = Vec::with_capacity(stale.len());
        for id in &stale {
            let gate = open_lock(&self.client_locks, id);
            let Ok(_reaping) = gate.try_lock() else {
                continue;
            };
            if !self
                .pool
                .get(id)
                .is_some_and(|p| p.last_used.elapsed() > idle)
            {
                continue;
            }
            // Dropping the `Pooled` frees the librdkafka handles; dropping the
            // tunnel entry (the other Arc holder) tears down the ssh child +
            // proxy tasks. Leave the sampler/negative-cache — cheap in-memory
            // state that a re-open reuses.
            evicted.push((self.pool.remove(id), self.tunnels.remove(id)));
        }
        // `rd_kafka_destroy` (run by the last client drop) flushes and joins
        // librdkafka's threads and can block for seconds — never on a runtime
        // worker. Off-runtime callers (tests) just drop inline.
        let count = evicted.len();
        if !evicted.is_empty() {
            match tokio::runtime::Handle::try_current() {
                Ok(h) => {
                    h.spawn_blocking(move || drop(evicted));
                }
                Err(_) => drop(evicted),
            }
        }
        count
    }

    // ---- operations -------------------------------------------------------

    pub async fn test(&self, id: &Id) -> Result<TestClusterResp> {
        let gate = open_lock(&self.client_locks, id);
        let _opening = gate.lock().await;
        let row = self.repo.get(id).await?;
        // `_tunnel` keeps the SSH proxy alive across the blocking connect/test.
        let (spec, _registry, _tunnel) = self.prepare(&row).await?;
        // Transient client so a bad config never poisons the pool.
        let res = tokio::task::spawn_blocking(move || {
            let _transport = _tunnel;
            KafkaClient::connect(&spec).and_then(|c| c.test())
        })
        .await
        .map_err(join)?;
        match res {
            Ok(r) => Ok(r),
            Err(e) => {
                if matches!(e, Error::Internal(_)) {
                    tracing::error!(cluster_id = %id, error = %e, "broker cluster test internal error");
                }
                Ok(TestClusterResp {
                    ok: false,
                    latency_ms: 0,
                    message: e.public_message(),
                    broker_count: 0,
                })
            }
        }
    }

    pub async fn overview(&self, id: &Id) -> Result<ClusterOverview> {
        let (client, _) = self.client_for(id).await?;
        let tunnel = client.tunnel.clone();
        let mut ov = tokio::task::spawn_blocking(move || client.overview())
            .await
            .map_err(join)??;
        // Over a tunnel the metadata is rewritten to 127.0.0.1:<local>; show the
        // real broker addresses by reverse-mapping through the proxy.
        if let Some(t) = tunnel {
            for b in &mut ov.brokers {
                if let Some((host, port)) = t.real_endpoint(b.port as u16) {
                    b.host = host;
                    b.port = port as i32;
                }
            }
        }
        Ok(ov)
    }

    pub async fn list_topics(&self, id: &Id) -> Result<Vec<TopicSummary>> {
        let (client, _) = self.client_for(id).await?;
        tokio::task::spawn_blocking(move || client.list_topics())
            .await
            .map_err(join)?
    }

    pub async fn topic_detail(&self, id: &Id, topic: &str) -> Result<TopicDetail> {
        let (client, _) = self.client_for(id).await?;
        let t = topic.to_string();
        let parts_fut = {
            let client = client.clone();
            let t = t.clone();
            async move {
                tokio::task::spawn_blocking(move || client.topic_partitions(&t))
                    .await
                    .map_err(join)?
            }
        };
        let ((partitions, message_count), configs) =
            tokio::try_join!(parts_fut, client.topic_configs(&t))?;
        Ok(TopicDetail {
            name: t.clone(),
            internal: is_internal(&t),
            partitions,
            configs,
            message_count,
        })
    }

    /// Lazily-loaded stats for one topic (message count + cleanup policy). The
    /// topic list is metadata-only; the UI calls this per row in the background.
    pub async fn topic_stats(&self, id: &Id, topic: &str) -> Result<TopicStats> {
        let (client, _) = self.client_for(id).await?;
        let count = {
            let client = client.clone();
            let t = topic.to_string();
            tokio::task::spawn_blocking(move || client.topic_message_count(&t))
                .await
                .map_err(join)??
        };
        // Cleanup policy comes from topic config; some clusters/users can't read
        // configs (e.g. MSK without DESCRIBE_CONFIGS) — degrade gracefully.
        let cleanup_policy = self
            .cleanup_policies(id, &client, &[topic.to_string()])
            .await
            .remove(topic)
            .flatten();
        let msg_per_sec = {
            let sampler = self.sampler(id);
            let mut state = sampler.lock().unwrap_or_else(|p| p.into_inner());
            state.topic_rate(topic, count)
        };
        Ok(TopicStats {
            message_count: count,
            cleanup_policy,
            msg_per_sec,
        })
    }

    /// Batch-load message counts for multiple topics in parallel, reusing the
    /// same shared `KafkaClient` (thread-safe). This replaces N individual
    /// `/topics/{name}/stats` calls with a single HTTP round-trip from the UI.
    /// Cleanup policy is best-effort (skipped on DESCRIBE_CONFIGS permission errors).
    pub async fn batch_topic_stats(
        &self,
        id: &Id,
        names: Vec<String>,
    ) -> Result<std::collections::HashMap<String, TopicStats>> {
        if names.is_empty() {
            return Ok(std::collections::HashMap::new());
        }
        let (client, _) = self.client_for(id).await?;
        // One metadata pass + one batched watermark pass for every partition
        // of every requested topic (was a per-topic, per-partition fan-out).
        let counts: std::collections::HashMap<String, i64> = {
            let client = client.clone();
            let ns = names.clone();
            tokio::task::spawn_blocking(move || client.topics_message_counts(&ns))
                .await
                .map_err(join)?
                .unwrap_or_else(|_| names.iter().map(|n| (n.clone(), -1)).collect())
        };

        // Derive per-topic msg/s from the previous sample. Done in one sync pass
        // (no await) so we never hold the state lock across the config fetch.
        let rates: std::collections::HashMap<String, Option<f64>> = {
            let sampler = self.sampler(id);
            let mut state = sampler.lock().unwrap_or_else(|p| p.into_inner());
            names
                .iter()
                .map(|name| {
                    let c = counts.get(name).copied().unwrap_or(-1);
                    (name.clone(), state.topic_rate(name, c))
                })
                .collect()
        };

        // Cleanup policies: cached per topic, misses fetched in ONE batched
        // DescribeConfigs. Only for topics whose count succeeded (avoids
        // double-erroring when the cluster can't be reached at all).
        let reachable: Vec<String> = names
            .iter()
            .filter(|n| counts.get(*n).copied().unwrap_or(-1) >= 0)
            .cloned()
            .collect();
        let mut policies = self.cleanup_policies(id, &client, &reachable).await;
        let mut out = std::collections::HashMap::with_capacity(names.len());
        for name in &names {
            out.insert(
                name.clone(),
                TopicStats {
                    message_count: counts.get(name).copied().unwrap_or(-1),
                    cleanup_policy: policies.remove(name).flatten(),
                    msg_per_sec: rates.get(name).copied().flatten(),
                },
            );
        }
        Ok(out)
    }

    /// Fetch ONLY `cleanup.policy` for the requested topic names (reusing the
    /// 10-minute `policy_cache` and batching misses via `DescribeConfigs`),
    /// without running watermark sweeps. Used by the UI policy filter across
    /// unvisited pages.
    pub async fn batch_topic_policies(
        &self,
        id: &Id,
        names: Vec<String>,
    ) -> Result<std::collections::HashMap<String, TopicStats>> {
        if names.is_empty() {
            return Ok(std::collections::HashMap::new());
        }
        let (client, _) = self.client_for(id).await?;
        let mut policies = self.cleanup_policies(id, &client, &names).await;
        let mut out = std::collections::HashMap::with_capacity(names.len());
        for name in &names {
            out.insert(
                name.clone(),
                TopicStats {
                    message_count: -1,
                    cleanup_policy: policies.remove(name).flatten(),
                    msg_per_sec: None,
                },
            );
        }
        Ok(out)
    }

    /// `cleanup.policy` per topic from the 10-minute cache, fetching all misses
    /// in one batched DescribeConfigs. Denied/failed topics are cached as
    /// `None` too, so a principal without DESCRIBE_CONFIGS isn't re-probed
    /// every refresh.
    async fn cleanup_policies(
        &self,
        id: &Id,
        client: &KafkaClient,
        topics: &[String],
    ) -> std::collections::HashMap<String, Option<String>> {
        let mut out = std::collections::HashMap::with_capacity(topics.len());
        let mut misses = Vec::new();
        for t in topics {
            match self.policy_cache.get(&(id.clone(), t.clone())) {
                Some(e) if e.0.elapsed() < POLICY_TTL => {
                    out.insert(t.clone(), e.1.clone());
                }
                _ => misses.push(t.clone()),
            }
        }
        if !misses.is_empty() {
            let fetched = client.topics_cleanup_policy(&misses).await;
            let now = Instant::now();
            for t in misses {
                let v = fetched.get(&t).cloned().flatten();
                self.policy_cache
                    .insert((id.clone(), t.clone()), (now, v.clone()));
                out.insert(t, v);
            }
        }
        out
    }

    /// The (shared) metrics state for a cluster, created on first use.
    fn sampler(&self, id: &Id) -> Arc<Mutex<ClusterMetricState>> {
        self.samplers
            .entry(id.clone())
            .or_insert_with(|| Arc::new(Mutex::new(ClusterMetricState::default())))
            .clone()
    }

    pub async fn topic_configs(&self, id: &Id, topic: &str) -> Result<Vec<TopicConfigEntry>> {
        let (client, _) = self.client_for(id).await?;
        client.topic_configs(topic).await
    }

    pub async fn alter_configs(
        &self,
        id: &Id,
        topic: &str,
        kvs: &[ConfigKv],
    ) -> Result<Vec<TopicConfigEntry>> {
        let (client, _) = self.client_for(id).await?;
        client.alter_topic_configs(topic, kvs).await?;
        client.topic_configs(topic).await
    }

    pub async fn create_topic(&self, id: &Id, req: &CreateTopicReq) -> Result<TopicSummary> {
        let (client, _) = self.client_for(id).await?;
        client.create_topic(req).await?;
        Ok(TopicSummary {
            name: req.name.clone(),
            partitions: req.partitions.max(1) as usize,
            replication_factor: req.replication_factor.max(1) as usize,
            message_count: 0,
            cleanup_policy: None,
            internal: is_internal(&req.name),
        })
    }

    pub async fn delete_topic(&self, id: &Id, topic: &str) -> Result<()> {
        let (client, _) = self.client_for(id).await?;
        client.delete_topic(topic).await
    }

    pub async fn produce(&self, id: &Id, topic: &str, req: &ProduceReq) -> Result<ProduceResp> {
        let (client, _) = self.client_for(id).await?;
        client.produce(topic, req).await
    }

    pub async fn list_groups(&self, id: &Id) -> Result<Vec<GroupSummary>> {
        if self.group_denied.contains_key(id) {
            return Err(Error::Forbidden(crate::kafka::GROUP_ACL_DENIED.to_string()));
        }
        let (client, _) = self.client_for(id).await?;
        let lister = client.clone();
        let res = tokio::task::spawn_blocking(move || lister.list_groups())
            .await
            .map_err(join)?;
        let mut groups = self.note_group_result(id, res)?;
        self.group_lags.store_catalog(id, &groups);
        let (meta, commits, wms) = (client.clone(), client.clone(), client);
        self.group_lags
            .fill_batched(
                id,
                &mut groups,
                move || meta.lag_partitions(),
                move |g, parts| commits.group_committed_offsets(g, parts),
                move |targets| wms.batch_watermarks(targets),
                LAG_WAIT,
            )
            .await;
        Ok(groups)
    }

    /// Discover groups, store the catalog generation for delta polling, and
    /// return the initial catalog + lag sequence.
    pub async fn list_groups_catalog(&self, id: &Id) -> Result<GroupCatalogResp> {
        if self.group_denied.contains_key(id) {
            return Err(Error::Forbidden(crate::kafka::GROUP_ACL_DENIED.to_string()));
        }
        let (client, _) = self.client_for(id).await?;
        let lister = client.clone();
        let res = tokio::task::spawn_blocking(move || lister.list_groups())
            .await
            .map_err(join)?;
        let mut groups = self.note_group_result(id, res)?;
        let generation = self.group_lags.store_catalog(id, &groups);
        // Capture the cursor before projecting cached or in-flight results.
        // Any update published while this response builds remains pollable.
        let seq = self.group_lags.current_seq();
        let (meta, commits, wms) = (client.clone(), client.clone(), client);
        self.group_lags
            .fill_batched(
                id,
                &mut groups,
                move || meta.lag_partitions(),
                move |g, parts| commits.group_committed_offsets(g, parts),
                move |targets| wms.batch_watermarks(targets),
                LAG_WAIT,
            )
            .await;
        let lag_pending = groups.iter().any(|g| g.lag_pending);
        Ok(GroupCatalogResp {
            generation,
            seq,
            lag_pending,
            groups,
        })
    }

    /// Incremental lag updates landed since `since` for a previously discovered
    /// catalog generation, without re-running broker group discovery.
    pub fn list_groups_deltas(
        &self,
        id: &Id,
        expected_gen: Option<u64>,
        since: u64,
    ) -> Result<GroupLagDeltasResp> {
        if self.group_denied.contains_key(id) {
            return Err(Error::Forbidden(crate::kafka::GROUP_ACL_DENIED.to_string()));
        }
        Ok(self.group_lags.deltas_since(id, expected_gen, since))
    }

    pub async fn describe_group(&self, id: &Id, group: &str) -> Result<GroupDetail> {
        if self.group_denied.contains_key(id) {
            return Err(Error::Forbidden(crate::kafka::GROUP_ACL_DENIED.to_string()));
        }
        let (client, _) = self.client_for(id).await?;
        let g = group.to_string();
        let res = tokio::task::spawn_blocking(move || client.describe_group(&g))
            .await
            .map_err(join)?;
        self.note_group_result(id, res)
    }

    /// Reset consumer-group committed offsets. The group's current committed
    /// offsets are fetched first to discover which topic-partitions to reset,
    /// then each offset is resolved per the requested mode and written back via
    /// `commit_offsets`. Guarded (prod/read-only) clusters require `confirm=true`;
    /// the HTTP handler enforces that before calling here.
    ///
    /// Refused with 409 unless the group is `Empty` or `Dead`: Kafka rejects a
    /// member-less commit for an active or rebalancing group (integrations-4-04).
    /// Every attempted commit — success or failure — writes a
    /// `reset_group_offsets` audit entry with the outcome and per-partition
    /// errors, since a failed commit can still have applied other partitions.
    pub async fn reset_group_offsets(
        &self,
        id: &Id,
        group: &str,
        req: &crate::types::GroupResetReq,
        user_id: &Id,
    ) -> Result<GroupDetail> {
        if self.group_denied.contains_key(id) {
            return Err(Error::Forbidden(crate::kafka::GROUP_ACL_DENIED.to_string()));
        }
        req.validate()?;
        let (client, _) = self.client_for(id).await?;
        let g = group.to_string();
        let mode = req.mode.clone();
        let ts_ms = req.timestamp_ms;
        let topic_filter = req.topic.clone();

        // Fetch existing committed offsets to discover the set of partitions to reset.
        let detail = {
            let client = client.clone();
            let g2 = g.clone();
            tokio::task::spawn_blocking(move || client.describe_group(&g2))
                .await
                .map_err(join)??
        };
        if let Some(msg) = reset_blocked_reason(group, &detail.state) {
            return Err(Error::Conflict(msg));
        }

        // Build (topic, partition) → target offset map in ONE batched watermark
        // pass (+ one batched `offsets_for_times` RPC for Timestamp mode)
        // instead of N serial per-partition broker round-trips.
        let positions: std::collections::HashMap<(String, i32), i64> = {
            let client = client.clone();
            let offsets = detail.offsets.clone();
            let filter = topic_filter.clone();
            tokio::task::spawn_blocking(move || {
                let targets: Vec<(&str, i32)> = offsets
                    .iter()
                    .filter(|o| filter.as_deref().is_none_or(|f| o.topic == f))
                    .map(|o| (o.topic.as_str(), o.partition))
                    .collect();
                client.resolve_offsets_batch(&targets, &mode, ts_ms)
            })
            .await
            .map_err(join)??
        };

        // Write the offsets, then audit the attempt whatever its outcome.
        let partitions = positions.len();
        let outcome = {
            let client = client.clone();
            let g3 = g.clone();
            tokio::task::spawn_blocking(move || client.reset_offsets(&g3, positions))
                .await
                .map_err(join)?
        };
        let (status, error, partition_errors) = match &outcome {
            Ok(()) => ("ok", None, Vec::new()),
            Err(f) => (
                "failed",
                Some(f.error.to_string()),
                f.partition_errors.clone(),
            ),
        };
        self.audit_write(
            id,
            user_id,
            "reset_group_offsets",
            serde_json::json!({
                "group": group,
                "topic": req.topic,
                "partitions": partitions,
                "outcome": status,
                "error": error,
                "partition_errors": partition_errors,
            }),
        )
        .await;
        outcome.map_err(|f| f.into_error())?;

        // Return updated detail.
        let client2 = client.clone();
        let g4 = g.clone();
        tokio::task::spawn_blocking(move || client2.describe_group(&g4))
            .await
            .map_err(join)?
    }

    pub async fn schema_subjects(&self, id: &Id) -> Result<Vec<SchemaSubject>> {
        let (_lease, registry) = self.client_for(id).await?;
        match registry {
            Some(reg) => reg.subjects().await,
            None => Err(Error::Invalid(
                "no schema registry configured for this cluster".into(),
            )),
        }
    }

    pub async fn schema_subjects_page(
        &self,
        id: &Id,
        offset: usize,
        limit: usize,
        query: Option<&str>,
        summary_only: bool,
    ) -> Result<SchemaSubjectsPage> {
        let (_lease, registry) = self.client_for(id).await?;
        match registry {
            Some(reg) => reg.subjects_page(offset, limit, query, summary_only).await,
            None => Err(Error::Invalid(
                "no schema registry configured for this cluster".into(),
            )),
        }
    }

    /// Fetch all registered versions for a subject (version history).
    pub async fn schema_subject_versions(
        &self,
        id: &Id,
        subject: &str,
    ) -> Result<Vec<SchemaVersion>> {
        let (_lease, registry) = self.client_for(id).await?;
        match registry {
            Some(reg) => reg.subject_versions(subject).await,
            None => Err(Error::Invalid(
                "no schema registry configured for this cluster".into(),
            )),
        }
    }

    /// Fetch a specific version (or "latest") of a subject.
    pub async fn schema_subject_version_detail(
        &self,
        id: &Id,
        subject: &str,
        version: &str,
    ) -> Result<SchemaVersionDetail> {
        let (_lease, registry) = self.client_for(id).await?;
        match registry {
            Some(reg) => reg.subject_version_detail(subject, version).await,
            None => Err(Error::Invalid(
                "no schema registry configured for this cluster".into(),
            )),
        }
    }

    /// Check whether a candidate schema is compatible with the subject's latest version.
    pub async fn schema_check_compatibility(
        &self,
        id: &Id,
        subject: &str,
        req: &CompatCheckReq,
    ) -> Result<CompatCheckResp> {
        let (_lease, registry) = self.client_for(id).await?;
        match registry {
            Some(reg) => reg.check_compatibility(subject, req).await,
            None => Err(Error::Invalid(
                "no schema registry configured for this cluster".into(),
            )),
        }
    }

    // ---- dry-run offset reset -----------------------------------------------

    /// Compute what an offset reset would do without committing anything.
    /// Returns the per-partition target offsets + lag delta.
    pub async fn dry_run_reset(
        &self,
        id: &Id,
        group: &str,
        req: &GroupResetReq,
    ) -> Result<DryRunResp> {
        if self.group_denied.contains_key(id) {
            return Err(Error::Forbidden(crate::kafka::GROUP_ACL_DENIED.to_string()));
        }
        req.validate()?;
        let (client, _) = self.client_for(id).await?;
        let g = group.to_string();
        let mode = req.mode.clone();
        let ts_ms = req.timestamp_ms;
        let topic_filter = req.topic.clone();

        // Fetch current committed offsets (same path as the real reset).
        let detail = {
            let client = client.clone();
            let g2 = g.clone();
            tokio::task::spawn_blocking(move || client.describe_group(&g2))
                .await
                .map_err(join)??
        };

        // Resolve target offsets without writing them (batched across all partitions).
        let partitions: Vec<DryRunPartition> = {
            let client = client.clone();
            let offsets = detail.offsets.clone();
            let filter = topic_filter.clone();
            tokio::task::spawn_blocking(move || {
                let selected: Vec<&crate::types::GroupOffset> = offsets
                    .iter()
                    .filter(|o| filter.as_deref().is_none_or(|f| o.topic == f))
                    .collect();
                let targets: Vec<(&str, i32)> = selected
                    .iter()
                    .map(|o| (o.topic.as_str(), o.partition))
                    .collect();
                let resolved = client.resolve_offsets_batch(&targets, &mode, ts_ms)?;
                let mut out = Vec::with_capacity(selected.len());
                for o in selected {
                    let target = resolved
                        .get(&(o.topic.clone(), o.partition))
                        .copied()
                        .unwrap_or(o.current_offset);
                    // lag_delta: positive means lag decreases (reset forward),
                    // negative means lag increases (rewinding into already-committed range).
                    let old_lag = (o.high_watermark - o.current_offset).max(0);
                    let new_lag = (o.high_watermark - target).max(0);
                    out.push(DryRunPartition {
                        topic: o.topic.clone(),
                        partition: o.partition,
                        current_offset: o.current_offset,
                        target_offset: target,
                        lag_delta: old_lag - new_lag,
                    });
                }
                Ok::<_, Error>(out)
            })
            .await
            .map_err(join)??
        };

        // Derive totals from the lag_delta each partition computed above.
        // lag_delta = old_lag - new_lag, so:
        //   total_lag_before = sum(old_lag)  = sum(new_lag + lag_delta)
        //   total_lag_after  = total_lag_before - sum(lag_delta)
        let total_lag_before: i64 = detail
            .offsets
            .iter()
            .filter(|o| topic_filter.as_deref().is_none_or(|f| o.topic == f))
            .fold(0i64, |acc, o| acc.saturating_add(o.lag));
        let total_lag_delta: i64 = partitions
            .iter()
            .fold(0i64, |acc, p| acc.saturating_add(p.lag_delta));
        let total_lag_after: i64 = total_lag_before.saturating_sub(total_lag_delta).max(0);

        Ok(DryRunResp {
            warning: reset_blocked_reason(group, &detail.state),
            group: group.to_string(),
            partitions,
            total_lag_before,
            total_lag_after,
        })
    }

    // ---- DLQ / replay -------------------------------------------------------

    /// Read messages from `source_topic`, apply an optional transform, and produce
    /// each one to `target_topic`, recording an evidence row.
    ///
    /// `user_id` attributes the `replay.start` audit entry, written once the
    /// evidence row exists and before the first message is produced.
    pub async fn replay(
        &self,
        cluster_id: &Id,
        req: &ReplayReq,
        user_id: &Id,
    ) -> Result<ReplayResp> {
        // Reject unsupported selections before opening a broker connection.
        let consume_req = selector_to_consume_req(&req.selector)?;
        let (client, _registry) = self.client_for(cluster_id).await?;

        let raw = {
            let client = client.clone();
            let src = req.source_topic.clone();
            let cr = consume_req.clone();
            tokio::task::spawn_blocking(move || client.consume_raw(&src, &cr))
                .await
                .map_err(join)??
        };

        if raw.incomplete {
            return Err(Error::Invalid("Replay selection exceeded the 16 MiB read budget or could not be read completely before its deadline. Narrow the selection and retry; no messages were published.".into()));
        }
        let messages = replay_selection(&req.selector, raw.messages);
        let message_count = messages.len();
        Ok(crate::replay::publish(
            self.ops.as_ref(),
            cluster_id,
            req,
            messages,
            |replay_id| {
                let detail = serde_json::json!({
                    "replay_id": replay_id,
                    "source_topic": req.source_topic,
                    "target_topic": req.target_topic,
                    "messages": message_count,
                });
                async move {
                    self.audit_write(cluster_id, user_id, "replay.start", detail)
                        .await
                }
            },
            |m| {
                let client = client.clone();
                let topic = req.target_topic.clone();
                async move {
                    client
                        .produce_raw(
                            &topic,
                            None,
                            m.key.as_deref(),
                            m.value.as_deref(),
                            &m.headers,
                        )
                        .await
                }
            },
        )
        .await)
    }

    // ---- lag alerts ---------------------------------------------------------

    /// List all lag alerts for a cluster, enriched with the current breach lag
    /// where the alert is enabled and the sampler has a recent lag reading.
    pub async fn list_lag_alerts(
        &self,
        cluster_id: &Id,
        current_lags: &std::collections::HashMap<String, i64>,
    ) -> Result<Vec<LagAlert>> {
        let ops = self
            .ops
            .as_ref()
            .ok_or_else(|| Error::Internal("ops repo not initialised".into()))?;
        let rows = ops.list_alerts(cluster_id).await?;
        Ok(rows
            .into_iter()
            .map(|r| lag_alert_from_row(r, current_lags))
            .collect())
    }

    /// The alerts with their CURRENT lag, evaluated now using the
    /// all-committed-offsets fast path per enabled group and ONE shared
    /// `batch_watermarks` call across all alerted groups' committed partitions,
    /// capped at [`LAG_ALERT_MAX_GROUPS`] groups and [`LAG_ALERT_EVAL_TIMEOUT`].
    pub async fn evaluate_lag_alerts(&self, cluster_id: &Id) -> Result<Vec<LagAlert>> {
        let ops = self
            .ops
            .as_ref()
            .ok_or_else(|| Error::Internal("ops repo not initialised".into()))?;
        let rows = ops.list_alerts(cluster_id).await?;
        let groups: Vec<String> = rows
            .iter()
            .filter(|r| r.enabled)
            .map(|r| r.group_name.clone())
            .collect::<std::collections::BTreeSet<String>>()
            .into_iter()
            .take(LAG_ALERT_MAX_GROUPS)
            .collect();
        let mut lags = std::collections::HashMap::new();
        if !groups.is_empty() && !self.group_denied.contains_key(cluster_id) {
            if let Ok((client, _)) = self.client_for(cluster_id).await {
                let eval = tokio::task::spawn_blocking(move || {
                    let deadline = Instant::now() + LAG_ALERT_EVAL_TIMEOUT;
                    let mut parts_cache: Option<Vec<(String, i32)>> = None;
                    type GroupCommitEntry = (String, Vec<(String, i32, i64)>);
                    let mut group_commits: Vec<GroupCommitEntry> = Vec::with_capacity(groups.len());
                    for group in groups {
                        if Instant::now() >= deadline {
                            break;
                        }
                        match client.group_committed_offsets_lazy(&group, &mut parts_cache) {
                            Ok(commits) if !commits.is_empty() => {
                                group_commits.push((group, commits));
                            }
                            Ok(_) => {}
                            Err(Error::Forbidden(_)) => break,
                            Err(_) => {}
                        }
                    }
                    if group_commits.is_empty() || Instant::now() >= deadline {
                        return std::collections::HashMap::new();
                    }
                    let unique_parts: std::collections::BTreeSet<(String, i32)> = group_commits
                        .iter()
                        .flat_map(|(_, cs)| cs.iter().map(|(t, p, _)| (t.clone(), *p)))
                        .collect();
                    let targets: Vec<(&str, i32)> =
                        unique_parts.iter().map(|(t, p)| (t.as_str(), *p)).collect();
                    let wm = client.batch_watermarks(&targets);
                    let mut out = std::collections::HashMap::new();
                    for (group, commits) in group_commits {
                        for (topic, partition, current) in commits {
                            if let Some(&(_, high)) = wm.get(&(topic.clone(), partition)) {
                                *out.entry(format!("{group}:{topic}")).or_insert(0) +=
                                    (high - current).max(0);
                            }
                        }
                    }
                    out
                });
                if let Ok(Ok(computed)) = tokio::time::timeout(LAG_ALERT_EVAL_TIMEOUT, eval).await {
                    lags = computed;
                }
            }
        }
        Ok(rows
            .into_iter()
            .map(|r| lag_alert_from_row(r, &lags))
            .collect())
    }

    pub async fn create_lag_alert(
        &self,
        cluster_id: &Id,
        req: &NewLagAlertReq,
    ) -> Result<LagAlert> {
        if req.threshold <= 0 {
            return Err(Error::Invalid("threshold must be > 0".into()));
        }
        let ops = self
            .ops
            .as_ref()
            .ok_or_else(|| Error::Internal("ops repo not initialised".into()))?;
        let row = ops
            .create_alert(NewLagAlert {
                cluster_id: cluster_id.clone(),
                topic: req.topic.clone(),
                group_name: req.group_name.clone(),
                threshold: req.threshold,
            })
            .await?;
        Ok(lag_alert_from_row(row, &std::collections::HashMap::new()))
    }

    pub async fn delete_lag_alert(&self, alert_id: &Id) -> Result<()> {
        let ops = self
            .ops
            .as_ref()
            .ok_or_else(|| Error::Internal("ops repo not initialised".into()))?;
        ops.delete_alert(alert_id).await
    }

    pub async fn consume(&self, id: &Id, topic: &str, req: &ConsumeReq) -> Result<ConsumeResp> {
        self.consume_with(id, topic, req, &ConsumeOpts::default())
            .await
    }

    /// Peek + decode. The blocking librdkafka read and the CPU-heavy decode /
    /// filter / mask pass both run off the async runtime; registry schemas are
    /// resolved (async, parsed + cached per id) between the two. Viewer
    /// options: `preview` (2 KiB list previews) and `start_offsets` (the live
    /// tail's single multi-partition request). Every viewer peek carries the
    /// `MAX_CONSUME_BYTES` budget.
    pub async fn consume_with(
        &self,
        id: &Id,
        topic: &str,
        req: &ConsumeReq,
        opts: &ConsumeOpts,
    ) -> Result<ConsumeResp> {
        let (client, registry) = self.client_for(id).await?;
        let req2 = bounded_consume_req(req);
        let scan_deadline =
            Instant::now() + Duration::from_millis(req2.max_wait_ms.unwrap_or(5000));
        let exact_targets = opts.exact_offsets.clone();
        let raw = {
            let client = client.clone();
            let t = topic.to_string();
            let starts: Option<std::collections::HashMap<i32, i64>> = opts
                .start_offsets
                .as_ref()
                .map(|v| v.iter().map(|s| (s.partition, s.offset)).collect());
            // A value filter runs IN the scan (only matches count toward the
            // limit), decoding each value the way the response will, resolving
            // schema IDs in bounded batches before `scan_deadline` and reusing
            // decoded matches in `decode_batch`.
            let filter = req2
                .value_filter
                .as_deref()
                .filter(|f| !f.is_empty())
                .map(str::to_lowercase);
            let reg = registry.clone();
            let rt = tokio::runtime::Handle::current();
            tokio::task::spawn_blocking(move || {
                if let Some(targets) = exact_targets {
                    return client.consume_exact_offsets(&t, &targets, Some(MAX_CONSUME_BYTES));
                }
                let pred = filter.map(|f| value_filter_batch(f, req2.decode, reg, rt));
                client.consume_raw_with_filter_batch(
                    &t,
                    &req2,
                    starts.as_ref(),
                    Some(MAX_CONSUME_BYTES),
                    pred.as_ref()
                        .map(|p| p as crate::kafka::BatchValueFilter<'_>),
                )
            })
            .await
            .map_err(join)??
        };

        // Resolve any remaining registry schema ids this batch references (keys
        // always try Avro; values when Auto/Avro is requested and not already
        // decoded during the value-filter scan). Bounded by `scan_deadline` so
        // stalled registries never overrun the peek budget.
        let mut schemas = BatchSchemas::default();
        if let Some(reg) = &registry {
            let value_avro = matches!(req.decode, ValueFormat::Auto | ValueFormat::Avro);
            let mut ids = std::collections::BTreeSet::new();
            for m in &raw.messages {
                if let Some((sid, _)) = m.key.as_deref().and_then(confluent_frame) {
                    ids.insert(sid);
                }
                if value_avro && m.decoded_value.is_none() {
                    if let Some((sid, _)) = m.value.as_deref().and_then(confluent_frame) {
                        ids.insert(sid);
                    }
                }
            }
            if !ids.is_empty() {
                schemas.avro = reg
                    .parsed_schemas_by_ids_until(ids.iter().copied(), Some(scan_deadline))
                    .await;
                schemas.note_non_avro(reg, ids);
            }
        }

        let req = req.clone();
        let preview = opts.preview;
        tokio::task::spawn_blocking(move || decode_batch(raw, &req, &schemas, preview))
            .await
            .map_err(join)
    }

    pub async fn metrics(&self, id: &Id) -> Result<ClusterMetrics> {
        let (client, _) = self.client_for(id).await?;
        let state = self.sampler(id);
        let lease = client.clone();

        // Single-flight, adaptive-TTL watermark sweep (see `sweep_if_due`).
        sweep_if_due(open_lock(&self.sweep_locks, id), state.clone(), move || {
            client.total_messages()
        })
        .await?;

        // Share one timed Prometheus sample per cluster and parse on a blocking
        // worker outside `state`'s mutex.
        let socks = lease.tunnel.as_ref().map(|t| t.socks_url());
        if let Some((url, skip_verify)) = lease.metrics.clone().filter(|(u, _)| !u.is_empty()) {
            scrape_prom_if_due(
                open_lock(&self.prom_locks, id),
                state.clone(),
                url,
                skip_verify,
                socks,
            )
            .await;
        } else {
            let mut guard = state
                .lock()
                .map_err(|_| Error::Internal("metrics lock".into()))?;
            if guard.needs_prom_scrape() {
                guard.store_prom_sample(None);
            }
        }

        let mut guard = state
            .lock()
            .map_err(|_| Error::Internal("metrics lock".into()))?;
        Ok(guard.build_cached_shared())
    }
}

/// Share one timed Prometheus scrape per cluster and parse the exposition text
/// on a blocking worker outside `ClusterMetricState`'s mutex.
async fn scrape_prom_if_due(
    gate: Arc<tokio::sync::Mutex<()>>,
    state: Arc<Mutex<ClusterMetricState>>,
    url: String,
    skip_verify: bool,
    socks: Option<String>,
) {
    scrape_prom_with(gate, state, || async move {
        metrics::scrape(&url, skip_verify, socks.as_deref()).await
    })
    .await;
}

/// [`scrape_prom_if_due`] over an injectable fetch (the SSRF-guarded HTTP
/// scrape in production), so the single-flight behavior is testable without a
/// loopback endpoint the guard would refuse.
async fn scrape_prom_with<F, Fut>(
    gate: Arc<tokio::sync::Mutex<()>>,
    state: Arc<Mutex<ClusterMetricState>>,
    fetch: F,
) where
    F: FnOnce() -> Fut,
    Fut: std::future::Future<Output = Result<String>>,
{
    let due = |st: &Arc<Mutex<ClusterMetricState>>| {
        st.lock().map(|g| g.needs_prom_scrape()).unwrap_or(true)
    };
    if !due(&state) {
        return;
    }
    let _guard = match gate.clone().try_lock_owned() {
        Ok(g) => g,
        Err(_) => {
            let cold = state.lock().map(|g| !g.has_prom_sample()).unwrap_or(false);
            if cold {
                drop(gate.lock().await);
            }
            return;
        }
    };
    if !due(&state) {
        return;
    }
    let scraped = fetch().await.ok();
    let agg = match scraped {
        Some(text) => tokio::task::spawn_blocking(move || metrics::aggregate_prometheus(&text))
            .await
            .ok(),
        None => None,
    };
    state
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .store_prom_sample(agg);
}

/// Run the cluster-wide watermark `sweep` if the cached total is stale, at most
/// ONE at a time per cluster. The sweep (a blocking librdkafka pass that can't
/// be cancelled) owns the gate and stores its own result, so:
/// - a request arriving while a sweep runs returns at once (the caller serves
///   the cached total) instead of starting a second sweep;
/// - a sweep whose HTTP request was dropped still lands its total;
/// - the next sweep isn't due until `max(8 s, 3 × last sweep)` has passed.
///
/// The very first call (nothing cached yet) waits for the in-flight sweep so
/// the first response carries a real total.
async fn sweep_if_due<F>(
    gate: Arc<tokio::sync::Mutex<()>>,
    state: Arc<Mutex<ClusterMetricState>>,
    sweep: F,
) -> Result<()>
where
    F: FnOnce() -> Result<i64> + Send + 'static,
{
    let due =
        |st: &Arc<Mutex<ClusterMetricState>>| st.lock().map(|g| g.needs_sweep()).unwrap_or(true);
    if !due(&state) {
        return Ok(());
    }
    let guard = match gate.clone().try_lock_owned() {
        Ok(g) => g,
        Err(_) => {
            let cold = state
                .lock()
                .map(|g| g.cached_total().is_none())
                .unwrap_or(false);
            if cold {
                // First load: wait for the running sweep's result.
                drop(gate.lock().await);
            }
            return Ok(());
        }
    };
    // Re-check under the gate: a sweep may have finished between the check
    // and the lock.
    if !due(&state) {
        return Ok(());
    }
    let st = state.clone();
    tokio::task::spawn_blocking(move || {
        let _gate = guard;
        let started = Instant::now();
        let total = sweep()?;
        st.lock()
            .unwrap_or_else(|p| p.into_inner())
            .store_sweep(total, started.elapsed());
        Ok(())
    })
    .await
    .map_err(join)?
}

// ---- helpers --------------------------------------------------------------

/// Registry schemas resolved for one batch: parsed Avro, plus the ids whose
/// registry type is JSON Schema / Protobuf (shown raw with a notice).
#[derive(Default)]
struct BatchSchemas {
    avro: std::collections::HashMap<i32, Arc<apache_avro::Schema>>,
    non_avro: std::collections::HashMap<i32, String>,
}

impl BatchSchemas {
    /// Record the known non-Avro type of each id that did not resolve as Avro.
    fn note_non_avro(&mut self, reg: &SchemaRegistry, ids: impl IntoIterator<Item = i32>) {
        for id in ids {
            if !self.avro.contains_key(&id) {
                if let Some(t) = reg.non_avro_type(id) {
                    self.non_avro.insert(id, t);
                }
            }
        }
    }
}

/// Decode a key/value, using the pre-resolved registry schema for
/// Confluent-framed Avro when `Auto`/`Avro` is requested.
fn decode_kv(
    bytes: Option<&[u8]>,
    fmt: ValueFormat,
    schemas: &BatchSchemas,
) -> Option<DecodedPayload> {
    let bytes = bytes?;
    if matches!(fmt, ValueFormat::Auto | ValueFormat::Avro) {
        if let Some((schema_id, body)) = confluent_frame(bytes) {
            if let Some(schema) = schemas.avro.get(&schema_id) {
                if let Ok(v) = avro_to_json_with(schema, body) {
                    return Some(avro_payload(&v, schema_id, bytes));
                }
            }
            if let Some(kind) = schemas.non_avro.get(&schema_id) {
                return Some(undecoded_schema_payload(kind, schema_id, body, bytes));
            }
        }
    }
    Some(decode_payload(Some(bytes), fmt))
}

/// Zero-allocation case-insensitive substring check for ASCII needles,
/// falling back to Unicode lowercasing only for non-ASCII needles.
fn contains_ci(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if needle_lower.is_ascii() {
        let nb = needle_lower.as_bytes();
        let hb = haystack.as_bytes();
        if nb.len() > hb.len() {
            return false;
        }
        let first = nb[0];
        let first_is_alpha = first.is_ascii_lowercase();
        let tail = &nb[1..];
        for i in 0..=hb.len() - nb.len() {
            let b = hb[i];
            let hit = if first_is_alpha {
                (b | 0x20) == first
            } else {
                b == first
            };
            if hit && hb[i + 1..i + nb.len()].eq_ignore_ascii_case(tail) {
                return true;
            }
        }
        false
    } else {
        haystack.to_lowercase().contains(needle_lower)
    }
}

/// Preview-mode variant of [`decode_kv`]: skips full JSON pretty-printing and
/// base64 encoding for oversized payloads when the caller only wants a 2 KiB
/// list preview.
fn decode_kv_preview(
    bytes: Option<&[u8]>,
    fmt: ValueFormat,
    schemas: &BatchSchemas,
) -> Option<DecodedPayload> {
    let bytes = bytes?;
    if matches!(fmt, ValueFormat::Auto | ValueFormat::Avro) {
        if let Some((schema_id, body)) = confluent_frame(bytes) {
            if let Some(schema) = schemas.avro.get(&schema_id) {
                if let Ok(v) = avro_to_json_with(schema, body) {
                    let mut p = avro_payload(&v, schema_id, bytes);
                    to_preview(&mut p);
                    return Some(p);
                }
            }
            if let Some(kind) = schemas.non_avro.get(&schema_id) {
                let mut p = undecoded_schema_payload(kind, schema_id, body, bytes);
                to_preview(&mut p);
                return Some(p);
            }
        }
    }
    Some(crate::decode::decode_payload_preview(Some(bytes), fmt))
}

/// Batch scan-loop evaluator for a `value_filter` (already lowercased):
/// resolves unseen Confluent schema IDs in one bounded batch honoring `deadline`,
/// decodes each candidate value once, and returns `Some(decoded)` on a match so
/// `decode_batch` reuses it without decoding or searching a second time.
fn value_filter_batch(
    filter: String,
    decode: ValueFormat,
    registry: Option<Arc<SchemaRegistry>>,
    rt: tokio::runtime::Handle,
) -> impl Fn(&[Option<&[u8]>], Instant) -> Vec<Option<DecodedPayload>> {
    let schemas = std::cell::RefCell::new(BatchSchemas::default());
    let seen = std::cell::RefCell::new(std::collections::HashSet::new());
    move |payloads: &[Option<&[u8]>], deadline: Instant| {
        if let Some(reg) = registry.as_ref() {
            if matches!(decode, ValueFormat::Auto | ValueFormat::Avro) {
                let mut unseen = Vec::new();
                {
                    let mut seen_mut = seen.borrow_mut();
                    for bytes in payloads.iter().flatten() {
                        if let Some((sid, _)) = confluent_frame(bytes) {
                            if seen_mut.insert(sid) {
                                unseen.push(sid);
                            }
                        }
                    }
                }
                if !unseen.is_empty() && Instant::now() < deadline {
                    let got = rt.block_on(
                        reg.parsed_schemas_by_ids_until(unseen.iter().copied(), Some(deadline)),
                    );
                    let mut s = schemas.borrow_mut();
                    s.avro.extend(got);
                    s.note_non_avro(reg, unseen);
                }
            }
        }
        let s = schemas.borrow();
        payloads
            .iter()
            .map(|&bytes| {
                let bytes = bytes?;
                let decoded = decode_kv(Some(bytes), decode, &s)?;
                contains_ci(&decoded.text, filter.as_str()).then_some(decoded)
            })
            .collect()
    }
}

/// The synchronous decode → value-filter → mask → preview pass over a raw
/// peek (runs on a blocking thread: pretty-printing 50 × 1.6 MB JSON is
/// ~0.7 s of CPU).
fn decode_batch(
    raw: crate::kafka::RawConsume,
    req: &ConsumeReq,
    schemas: &BatchSchemas,
    preview: bool,
) -> ConsumeResp {
    // key_filter is applied server-side in consume_raw (raw bytes, pre-decode)
    // so we only post-filter on value here when `m.decoded_value` was not
    // already produced during the scan.
    let value_filter = req.value_filter.as_ref().map(|s| s.to_lowercase());
    // Server-side PII masking when the caller opts in: key text, value text and
    // header values run through `otto_core::redact::redact_text` before leaving
    // the server — raw payloads never reach the client when this flag is set.
    // Masking runs on the FULL text, before any preview cut.
    let masked = req.mask == Some(true);
    // A filtered peek reports how far it scanned, and whether the scan cap
    // (not the end of the range) stopped it.
    let filtered = req.key_filter.is_some() || value_filter.is_some();
    let scanned = filtered.then_some(raw.scanned);
    let scan_capped = filtered && raw.scan_capped;
    let fast_preview = preview && !masked && value_filter.is_none();

    let mut messages = Vec::with_capacity(raw.messages.len());
    for m in raw.messages {
        let key = decode_kv(m.key.as_deref(), ValueFormat::Auto, schemas);
        let value = if let Some(pre_decoded) = m.decoded_value {
            // Reused from the value-filter scan — already matched and decoded.
            Some(pre_decoded)
        } else {
            let decoded = if fast_preview {
                decode_kv_preview(m.value.as_deref(), req.decode, schemas)
            } else {
                decode_kv(m.value.as_deref(), req.decode, schemas)
            };
            if let Some(f) = &value_filter {
                if !decoded.as_ref().is_some_and(|v| contains_ci(&v.text, f)) {
                    continue;
                }
            }
            decoded
        };
        let mut msg = KafkaMessage {
            partition: m.partition,
            offset: m.offset,
            timestamp_ms: m.timestamp_ms,
            key,
            value,
            headers: m
                .headers
                .into_iter()
                .map(|(k, v)| MessageHeader {
                    key: k,
                    value: String::from_utf8_lossy(v.as_deref().unwrap_or_default()).into_owned(),
                })
                .collect(),
            size_bytes: m.size,
        };
        if masked {
            // `raw_base64` is the unmasked bytes — never ship it masked.
            if let Some(ref mut kp) = msg.key {
                kp.text = redact::redact_text(&kp.text).value;
                kp.raw_base64 = None;
            }
            if let Some(ref mut vp) = msg.value {
                vp.text = redact::redact_text(&vp.text).value;
                vp.raw_base64 = None;
            }
            for hdr in &mut msg.headers {
                hdr.value = redact::redact_text(&hdr.value).value;
            }
        }
        if preview {
            if let Some(ref mut vp) = msg.value {
                to_preview(vp);
            }
        }
        messages.push(msg);
    }
    ConsumeResp {
        messages,
        partitions: raw.partitions,
        truncated: raw.truncated,
        masked,
        scanned,
        scan_capped,
        next_offsets: raw.next_offsets,
    }
}

fn row_to_cluster(r: BrokerClusterRow) -> BrokerCluster {
    BrokerCluster {
        id: r.id,
        workspace_id: r.workspace_id,
        name: r.name,
        bootstrap_servers: r.bootstrap_servers,
        security_protocol: SecurityProtocol::parse(&r.security_protocol).unwrap_or_default(),
        sasl_mechanism: r.sasl_mechanism.as_deref().and_then(SaslMechanism::parse),
        sasl_username: r.sasl_username,
        has_sasl_password: r.secret_ref.is_some(),
        tls_skip_verify: r.tls_skip_verify,
        schema_registry_url: r.schema_registry_url,
        schema_registry_username: r.schema_registry_username,
        has_sr_password: r.sr_secret_ref.is_some(),
        metrics_url: r.metrics_url,
        color: r.color,
        ssh: r
            .ssh_config
            .as_deref()
            .and_then(|s| serde_json::from_str(s).ok()),
        section_id: r.section_id,
        environment: otto_core::domain::Environment::parse(&r.environment).unwrap_or_default(),
        read_only: r.read_only,
        created_by: r.created_by,
        created_at: r.created_at,
    }
}

/// Build a full update from an existing row, overriding only secrets/guards.
#[allow(clippy::too_many_arguments)]
fn full_update(
    row: &BrokerClusterRow,
    secret_ref: Option<Option<String>>,
    sr_secret_ref: Option<Option<String>>,
    ssh_config: Option<Option<String>>,
    environment: Option<String>,
    read_only: Option<bool>,
) -> UpdateBrokerCluster {
    UpdateBrokerCluster {
        name: row.name.clone(),
        bootstrap_servers: row.bootstrap_servers.clone(),
        security_protocol: row.security_protocol.clone(),
        sasl_mechanism: row.sasl_mechanism.clone(),
        sasl_username: row.sasl_username.clone(),
        tls_skip_verify: row.tls_skip_verify,
        schema_registry_url: row.schema_registry_url.clone(),
        schema_registry_username: row.schema_registry_username.clone(),
        metrics_url: row.metrics_url.clone(),
        color: row.color.clone(),
        ssh_config,
        section_id: None, // preserved (this path only stashes secrets)
        secret_ref,
        sr_secret_ref,
        environment,
        read_only,
    }
}

/// Serialize a tunnel config to the JSON we persist (None → no tunnel).
/// Whether an update moves where the stored SASL password (first) and the
/// Schema Registry password (second) would be sent (the registry is reached
/// directly, not through the tunnel, but shares the certificate setting). Fails closed: a stored
/// tunnel that no longer parses counts as moved when a tunnel is given, and
/// a registry URL that has no single origin counts as moved.
fn secret_moves(
    row: &otto_state::broker_clusters::BrokerClusterRow,
    req: &UpsertClusterReq,
) -> (bool, bool) {
    fn brokers(list: &str) -> Vec<String> {
        let mut v: Vec<String> = list
            .split(',')
            .map(|b| b.trim().to_ascii_lowercase())
            .filter(|b| !b.is_empty())
            .collect();
        v.sort();
        v.dedup();
        v
    }
    let skip_verify = req.tls_skip_verify.unwrap_or(row.tls_skip_verify) != row.tls_skip_verify;
    let tunnel = req.ssh.as_ref().is_some_and(|new| {
        let stored = row
            .ssh_config
            .as_deref()
            .map(serde_json::from_str::<SshTunnelConfig>);
        match stored {
            None => new.is_some(),
            Some(Ok(old)) => ssh_to_json(Some(&old)) != ssh_to_json(new.as_ref()),
            Some(Err(_)) => true,
        }
    });
    let sasl = brokers(&req.bootstrap_servers) != brokers(&row.bootstrap_servers)
        || !req
            .security_protocol
            .as_str()
            .eq_ignore_ascii_case(&row.security_protocol)
        || req.sasl_mechanism.map(|m| m.as_str().to_ascii_lowercase())
            != row.sasl_mechanism.as_deref().map(str::to_ascii_lowercase)
        || skip_verify
        || tunnel;
    let new_sr = norm(req.schema_registry_url.clone());
    let sr =
        !otto_core::secrets::same_url_origin(row.schema_registry_url.as_deref(), new_sr.as_deref())
            || skip_verify;
    (sasl, sr)
}

fn ssh_to_json(ssh: Option<&SshTunnelConfig>) -> Option<String> {
    ssh.and_then(|c| serde_json::to_string(c).ok())
}

/// The security protocol librdkafka uses on the local (loopback) hop to the
/// proxy: TLS is stripped because the proxy terminates it to the real broker,
/// but SASL is kept so the SASL/SCRAM handshake still runs end-to-end.
fn local_security(p: SecurityProtocol) -> SecurityProtocol {
    match p {
        SecurityProtocol::SaslSsl => SecurityProtocol::SaslPlaintext,
        SecurityProtocol::Ssl => SecurityProtocol::Plaintext,
        other => other,
    }
}

fn validate(req: &UpsertClusterReq) -> Result<()> {
    if req.name.trim().is_empty() {
        return Err(Error::Invalid("name is required".into()));
    }
    if req.bootstrap_servers.trim().is_empty() {
        return Err(Error::Invalid("bootstrap_servers is required".into()));
    }
    if req.security_protocol.uses_sasl() && norm(req.sasl_username.clone()).is_none() {
        return Err(Error::Invalid(
            "sasl_username is required for SASL security protocols".into(),
        ));
    }
    Ok(())
}

/// Trim to None when empty/blank.
fn norm(s: Option<String>) -> Option<String> {
    s.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

fn nonempty(s: Option<String>) -> Option<String> {
    s.filter(|v| !v.is_empty())
}

/// Offset distance is not a message count on compacted topics. The peek may
/// return later records to fill its quota; never publish outside the approved
/// inclusive range (also handles a start clamped to the retention watermark).
fn replay_selection(
    selector: &ReplaySelector,
    mut messages: Vec<crate::kafka::RawMessage>,
) -> Vec<crate::kafka::RawMessage> {
    if let ReplaySelector::OffsetRange {
        partition,
        from,
        to,
    } = selector
    {
        messages.retain(|m| m.partition == *partition && (*from..=*to).contains(&m.offset));
    }
    messages
}

/// Convert a `ReplaySelector` into a `ConsumeReq` for the kafka driver.
fn selector_to_consume_req(sel: &ReplaySelector) -> Result<ConsumeReq> {
    let valid = match sel {
        ReplaySelector::Latest { count } => (1..=MAX_CONSUME).contains(count),
        ReplaySelector::Timestamp { limit, .. } => (1..=MAX_CONSUME).contains(limit),
        ReplaySelector::OffsetRange {
            partition,
            from,
            to,
        } => {
            *partition >= 0
                && *from >= 0
                && *to >= *from
                && to.saturating_sub(*from) < MAX_CONSUME as i64
        }
    };
    if !valid {
        return Err(Error::Invalid("Replay requires 1–5000 messages or an inclusive range of at most 5000 non-negative offsets in a non-negative partition.".into()));
    }
    Ok(match sel {
        ReplaySelector::Latest { count } => ConsumeReq {
            partition: None,
            start: StartPosition::Latest,
            limit: *count,
            max_wait_ms: Some(10_000),
            key_filter: None,
            value_filter: None,
            find_from_beginning: false,
            decode: ValueFormat::Auto,
            mask: None,
        },
        ReplaySelector::OffsetRange {
            partition,
            from,
            to,
        } => ConsumeReq {
            partition: Some(*partition),
            start: StartPosition::Offset { offset: *from },
            limit: (to - from + 1) as usize,
            max_wait_ms: Some(30_000),
            key_filter: None,
            value_filter: None,
            find_from_beginning: false,
            decode: ValueFormat::Auto,
            mask: None,
        },
        ReplaySelector::Timestamp {
            timestamp_ms,
            limit,
        } => ConsumeReq {
            partition: None,
            start: StartPosition::Timestamp {
                timestamp_ms: *timestamp_ms,
            },
            limit: *limit,
            max_wait_ms: Some(15_000),
            key_filter: None,
            value_filter: None,
            find_from_beginning: false,
            decode: ValueFormat::Auto,
            mask: None,
        },
    })
}

/// Upper bound on the groups one alert evaluation describes, and on its time.
const LAG_ALERT_MAX_GROUPS: usize = 20;
/// The Keychain side of one cluster edit (see `update_cluster`).
#[derive(Default)]
struct SecretChanges {
    /// Fresh keys written for this edit — deleted if the update fails.
    written: Vec<String>,
    /// Keys the edit supersedes or clears — deleted once it succeeded.
    retire: Vec<String>,
}

impl SecretChanges {
    async fn rollback(
        self,
        secrets: &Arc<dyn otto_core::secrets::SecretStore>,
        e: otto_core::Error,
    ) -> otto_core::Error {
        for k in self.written {
            let _ = otto_core::secrets::delete_async(secrets, &k).await;
        }
        e
    }
}

const LAG_ALERT_EVAL_TIMEOUT: Duration = Duration::from_secs(15);

/// A described group's lag summed per topic, keyed `"{group}:{topic}"` (the
/// `lag_alert_from_row` convention). Only topics the group has committed on.
#[cfg(test)]
fn group_topic_lags(detail: &GroupDetail) -> std::collections::HashMap<String, i64> {
    let mut out = std::collections::HashMap::new();
    for o in &detail.offsets {
        *out.entry(format!("{}:{}", detail.group_id, o.topic))
            .or_insert(0) += o.lag.max(0);
    }
    out
}

/// Map a persisted `LagAlertRow` to the API type, enriching with the current
/// lag for that group+topic if available.
fn lag_alert_from_row(
    r: LagAlertRow,
    current_lags: &std::collections::HashMap<String, i64>,
) -> LagAlert {
    // Key convention: "{group_name}:{topic}" — matches what the metrics sweep writes.
    let key = format!("{}:{}", r.group_name, r.topic);
    let current_lag = current_lags.get(&key).copied();
    let breach_lag = current_lags.get(&key).and_then(|&lag| {
        if r.enabled && lag >= r.threshold {
            Some(lag)
        } else {
            None
        }
    });
    LagAlert {
        id: r.id,
        cluster_id: r.cluster_id,
        topic: r.topic,
        group_name: r.group_name,
        threshold: r.threshold,
        enabled: r.enabled,
        created_at: r.created_at,
        breach_lag,
        current_lag,
    }
}

/// PC-5 / integrations-4-04: Kafka accepts a member-less offset commit only
/// for a group with no live members. `Some(message)` when a reset of a group
/// in `state` would fail (or race its consumers).
pub(crate) fn reset_blocked_reason(group: &str, state: &str) -> Option<String> {
    let state = state.trim();
    if state.eq_ignore_ascii_case("empty") || state.eq_ignore_ascii_case("dead") {
        return None;
    }
    let state = if state.is_empty() {
        "in an unknown state"
    } else {
        state
    };
    Some(format!(
        "consumer group {group} is {state}; stop its consumers first"
    ))
}

#[cfg(test)]
mod consume_bounds_tests {
    use super::*;

    /// concurrency-async-3-05: a direct API caller cannot pin a blocking
    /// thread and a pooled consumer for longer than the cap.
    #[test]
    fn consume_wait_and_limit_are_clamped() {
        let req: ConsumeReq =
            serde_json::from_value(serde_json::json!({"limit": 0, "max_wait_ms": 86_400_000}))
                .unwrap();
        let b = bounded_consume_req(&req);
        assert_eq!(b.max_wait_ms, Some(MAX_CONSUME_WAIT_MS));
        assert_eq!(b.limit, 1);
        let req: ConsumeReq =
            serde_json::from_value(serde_json::json!({"limit": 99_999, "max_wait_ms": 1500}))
                .unwrap();
        let b = bounded_consume_req(&req);
        assert_eq!(b.max_wait_ms, Some(1500), "a short wait is kept");
        assert_eq!(b.limit, MAX_CONSUME);
        let req: ConsumeReq = serde_json::from_value(serde_json::json!({})).unwrap();
        assert_eq!(
            bounded_consume_req(&req).max_wait_ms,
            None,
            "unset stays the default"
        );
    }
}

#[cfg(test)]
mod single_flight_tests {
    use super::*;

    struct NoSecrets;
    impl SecretStore for NoSecrets {
        fn get(&self, _: &str) -> Result<Option<String>> {
            Ok(None)
        }
        fn put(&self, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
        fn delete(&self, _: &str) -> Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn profile_mutation_waits_for_open_and_invalidates_its_published_client() {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::open(&dir.path().join("brokers.db"))
            .await
            .unwrap();
        let user = otto_core::new_id();
        sqlx::query("INSERT INTO users(id,username,password_hash,display_name,is_root,disabled,created_at) VALUES(?,?, 'hash','Fixture',1,0,strftime('%Y-%m-%dT%H:%M:%fZ','now'))")
            .bind(&user).bind(&user).execute(&pool).await.unwrap();
        let svc = BrokersService::new(BrokerClustersRepo::new(pool), Arc::new(NoSecrets), None);
        let req: UpsertClusterReq = serde_json::from_value(serde_json::json!({
            "name":"old", "bootstrap_servers":"127.0.0.1:1", "security_protocol":"plaintext"
        }))
        .unwrap();
        let cluster = svc.create_cluster(None, user, req.clone()).await.unwrap();
        // Pause an opener at its publication gate. The actual mutation must
        // wait, then evict exactly what that opener publishes.
        let gate = open_lock(&svc.client_locks, &cluster.id);
        let opening = gate.lock().await;
        let mut changed = req;
        changed.bootstrap_servers = "127.0.0.1:2".into();
        let update = svc.update_cluster(&cluster.id, changed);
        tokio::pin!(update);
        assert!(
            tokio::time::timeout(Duration::from_millis(250), &mut update)
                .await
                .is_err(),
            "update must remain pending while an opener owns the gate"
        );
        assert_eq!(
            svc.repo.get(&cluster.id).await.unwrap().bootstrap_servers,
            "127.0.0.1:1"
        );
        let client = Arc::new(ConnectionLease {
            client: KafkaClient::connect(&KafkaConnSpec {
                bootstrap_servers: "127.0.0.1:1".into(),
                security_protocol: SecurityProtocol::Plaintext,
                sasl_mechanism: None,
                sasl_username: None,
                sasl_password: None,
                tls_skip_verify: false,
            })
            .unwrap(),
            registry: None,
            tunnel: None,
            metrics: None,
        });
        let weak = Arc::downgrade(&client);
        svc.pool.insert(
            cluster.id.clone(),
            Pooled {
                lease: client.clone(),
                created: Instant::now(),
                last_used: Instant::now(),
            },
        );
        drop(opening);
        update.await.unwrap();
        assert!(svc.pool.get(&cluster.id).is_none());
        assert_eq!(
            svc.repo.get(&cluster.id).await.unwrap().bootstrap_servers,
            "127.0.0.1:2"
        );
        assert!(
            weak.upgrade().is_some(),
            "active operation owns its entire transport bundle"
        );
        drop(client);
        // Eviction cleanup runs off-runtime; wait for it rather than assume an
        // executor scheduling order.
        tokio::time::timeout(Duration::from_secs(5), async {
            while weak.upgrade().is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let opening = gate.lock().await;
        let delete = svc.delete_cluster(&cluster.id);
        tokio::pin!(delete);
        assert!(
            tokio::time::timeout(Duration::from_millis(250), &mut delete)
                .await
                .is_err(),
            "delete must remain pending while an opener owns the gate"
        );
        assert!(svc.repo.get(&cluster.id).await.is_ok());
        drop(opening);
        delete.await.unwrap();
        assert!(svc.repo.get(&cluster.id).await.is_err());
    }

    /// Two polls racing a cold cache run exactly one sweep; a later poll
    /// inside the TTL runs none.
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn metrics_sweep_is_single_flight() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let gate = Arc::new(tokio::sync::Mutex::new(()));
        let state = Arc::new(Mutex::new(ClusterMetricState::default()));
        let runs = Arc::new(AtomicUsize::new(0));
        let mk = || {
            let runs = runs.clone();
            move || {
                runs.fetch_add(1, Ordering::SeqCst);
                std::thread::sleep(Duration::from_millis(200));
                Ok(42)
            }
        };
        // Two concurrent polls (plus a third right after) ⇒ ONE sweep.
        let (a, b) = tokio::join!(
            sweep_if_due(gate.clone(), state.clone(), mk()),
            sweep_if_due(gate.clone(), state.clone(), mk()),
        );
        a.unwrap();
        b.unwrap();
        sweep_if_due(gate.clone(), state.clone(), mk())
            .await
            .unwrap();
        assert_eq!(runs.load(Ordering::SeqCst), 1);
        assert_eq!(state.lock().unwrap().cached_total(), Some(42));
    }

    /// Concurrent first opens of ONE cluster serialize on one lock (so the
    /// later caller reuses the tunnel/client instead of replacing a live one);
    /// other clusters are never blocked by it.
    #[tokio::test]
    async fn open_lock_is_shared_per_cluster() {
        let locks: DashMap<Id, Arc<tokio::sync::Mutex<()>>> = DashMap::new();
        let a = open_lock(&locks, &"c1".to_string());
        let b = open_lock(&locks, &"c1".to_string());
        let other = open_lock(&locks, &"c2".to_string());
        assert!(Arc::ptr_eq(&a, &b));
        assert!(!Arc::ptr_eq(&a, &other));
        let _held = a.lock().await;
        assert!(b.try_lock().is_err(), "a second opener waits for the first");
        assert!(other.try_lock().is_ok(), "other clusters are not blocked");
    }
}

#[cfg(test)]
mod replay_integrity_tests {
    use super::*;
    use rdkafka::config::ClientConfig;
    use rdkafka::message::{Header, OwnedHeaders};
    use rdkafka::mocking::MockCluster;
    use rdkafka::producer::{FutureProducer, FutureRecord};

    #[test]
    fn replay_range_excludes_compacted_gaps_and_other_partitions() {
        let messages = [(0, 9), (0, 10), (0, 12), (0, 17), (1, 11)]
            .into_iter()
            .map(|(partition, offset)| crate::kafka::RawMessage {
                partition,
                offset,
                timestamp_ms: None,
                key: None,
                value: None,
                headers: vec![],
                size: 0,
                decoded_value: None,
            })
            .collect();
        let selected = replay_selection(
            &ReplaySelector::OffsetRange {
                partition: 0,
                from: 10,
                to: 12,
            },
            messages,
        );
        assert_eq!(
            selected
                .iter()
                .map(|m| (m.partition, m.offset))
                .collect::<Vec<_>>(),
            vec![(0, 10), (0, 12)]
        );
    }

    struct NoSecrets;
    impl SecretStore for NoSecrets {
        fn get(&self, _: &str) -> Result<Option<String>> {
            Ok(None)
        }
        fn put(&self, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
        fn delete(&self, _: &str) -> Result<()> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn invalid_replay_selectors_fail_before_looking_up_a_cluster() {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .connect_lazy("sqlite::memory:")
            .unwrap();
        let service = BrokersService::new(BrokerClustersRepo::new(pool), Arc::new(NoSecrets), None);
        for selector in [
            ReplaySelector::Latest { count: 0 },
            ReplaySelector::Latest { count: 5001 },
            ReplaySelector::Timestamp {
                timestamp_ms: 0,
                limit: 5001,
            },
            ReplaySelector::OffsetRange {
                partition: 0,
                from: 0,
                to: 5000,
            },
            ReplaySelector::OffsetRange {
                partition: 0,
                from: 9,
                to: 3,
            },
            ReplaySelector::OffsetRange {
                partition: -1,
                from: 0,
                to: 3,
            },
            ReplaySelector::OffsetRange {
                partition: 0,
                from: -1,
                to: 3,
            },
        ] {
            let result = service
                .replay(
                    &"missing-cluster".into(),
                    &ReplayReq {
                        source_topic: "source".into(),
                        target_topic: "target".into(),
                        selector,
                        transform: None,
                        confirm: true,
                    },
                    &"tester".into(),
                )
                .await;
            assert!(
                matches!(result, Err(Error::Invalid(_))),
                "invalid selection reached cluster lookup: {result:?}"
            );
        }
    }

    // An in-process Kafka protocol peer, not a real user broker. Populate the
    // source directly so the production public producer cannot corrupt the
    // fixture before replay is exercised. Read target bytes through consume_raw.
    async fn replay_one(
        key: Option<Vec<u8>>,
        value: Option<Vec<u8>>,
        headers: Vec<(String, Vec<u8>)>,
        transform: Option<ReplayTransform>,
    ) -> (crate::kafka::RawMessage, ReplayResp) {
        replay_one_with_nullable_header(key, value, headers, transform, false).await
    }

    async fn replay_one_with_nullable_header(
        key: Option<Vec<u8>>,
        value: Option<Vec<u8>>,
        headers: Vec<(String, Vec<u8>)>,
        transform: Option<ReplayTransform>,
        check_nullable: bool,
    ) -> (crate::kafka::RawMessage, ReplayResp) {
        let mock = MockCluster::new(1).unwrap();
        mock.create_topic("source", 1, 1).unwrap();
        mock.create_topic("target", 1, 1).unwrap();
        let bootstrap = mock.bootstrap_servers();
        let producer: FutureProducer = ClientConfig::new()
            .set("bootstrap.servers", &bootstrap)
            .create()
            .unwrap();
        let mut record: FutureRecord<'_, Vec<u8>, Vec<u8>> =
            FutureRecord::to("source").partition(0);
        if let Some(key) = &key {
            record = record.key(key);
        }
        if let Some(value) = &value {
            record = record.payload(value);
        }
        let mut owned = OwnedHeaders::new();
        for (name, bytes) in &headers {
            owned = owned.insert(Header {
                key: name,
                value: Some(bytes.as_slice()),
            });
        }
        if check_nullable {
            owned = owned.insert(Header::<&[u8]> {
                key: "x-null",
                value: None,
            });
            owned = owned.insert(Header {
                key: "x-empty",
                value: Some(b"".as_slice()),
            });
        }
        record = record.headers(owned);
        producer.send(record, Duration::from_secs(5)).await.unwrap();
        let client = Arc::new(
            KafkaClient::connect(&KafkaConnSpec {
                bootstrap_servers: bootstrap.clone(),
                security_protocol: SecurityProtocol::Plaintext,
                sasl_mechanism: None,
                sasl_username: None,
                sasl_password: None,
                tls_skip_verify: false,
            })
            .unwrap(),
        );
        // The service's warm client path needs no DB read; no schema, user state
        // or credential is touched. Keep the existing service/transform intact.
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .connect_lazy("sqlite::memory:")
            .unwrap();
        let service = BrokersService::new(BrokerClustersRepo::new(pool), Arc::new(NoSecrets), None);
        let id = "isolated-replay".to_string();
        service.pool.insert(
            id.clone(),
            Pooled {
                lease: Arc::new(ConnectionLease {
                    client: KafkaClient::connect(&KafkaConnSpec {
                        bootstrap_servers: bootstrap.clone(),
                        security_protocol: SecurityProtocol::Plaintext,
                        sasl_mechanism: None,
                        sasl_username: None,
                        sasl_password: None,
                        tls_skip_verify: false,
                    })
                    .unwrap(),
                    registry: None,
                    tunnel: None,
                    metrics: None,
                }),
                created: Instant::now(),
                last_used: Instant::now(),
            },
        );
        let response = service
            .replay(
                &id,
                &ReplayReq {
                    source_topic: "source".into(),
                    target_topic: "target".into(),
                    selector: ReplaySelector::OffsetRange {
                        partition: 0,
                        from: 0,
                        to: 0,
                    },
                    transform,
                    confirm: true,
                },
                &"tester".into(),
            )
            .await
            .unwrap();
        assert_eq!(response.count, 1);
        if check_nullable {
            // Inspect the target with librdkafka directly: consume_raw currently
            // flattens null headers, so using it as the oracle would hide loss.
            tokio::task::spawn_blocking(move || {
                use rdkafka::consumer::{BaseConsumer, Consumer};
                use rdkafka::message::{Headers, Message};
                let consumer: BaseConsumer = ClientConfig::new()
                    .set("bootstrap.servers", &bootstrap)
                    .set("group.id", "nullable-replay-oracle")
                    .set("enable.auto.commit", "false")
                    .create()
                    .unwrap();
                let mut assignment = rdkafka::TopicPartitionList::new();
                assignment
                    .add_partition_offset("target", 0, rdkafka::Offset::Beginning)
                    .unwrap();
                consumer.assign(&assignment).unwrap();
                let deadline = Instant::now() + Duration::from_secs(5);
                loop {
                    assert!(
                        Instant::now() < deadline,
                        "target replay arrives before timeout"
                    );
                    if let Some(Ok(message)) = consumer.poll(Duration::from_millis(100)) {
                        let headers = message.headers().expect("replayed headers");
                        let null = headers.iter().find(|h| h.key == "x-null").unwrap();
                        let empty = headers.iter().find(|h| h.key == "x-empty").unwrap();
                        assert_eq!(null.value, None, "null header must remain null");
                        assert_eq!(
                            empty.value,
                            Some(b"".as_slice()),
                            "present empty header must remain present"
                        );
                        break;
                    }
                }
            })
            .await
            .unwrap();
        }
        let raw = tokio::task::spawn_blocking(move || {
            client.consume_raw("target", &serde_json::from_value(serde_json::json!({
            "partition": 0, "start": { "type": "beginning" }, "limit": 1, "max_wait_ms": 3000
        })).unwrap())
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(raw.messages.len(), 1);
        (raw.messages.into_iter().next().unwrap(), response)
    }

    #[tokio::test]
    async fn replay_preserves_nullable_headers_without_changing_text_transform() {
        let (actual, _) = replay_one_with_nullable_header(
            Some(b"key".to_vec()),
            Some(b"value".to_vec()),
            vec![("replace".into(), vec![0xff])],
            Some(ReplayTransform {
                set_key: None,
                add_header: Some(("replace".into(), "updated".into())),
            }),
            true,
        )
        .await;
        assert_eq!(
            actual
                .headers
                .iter()
                .find(|(key, _)| key == "replace")
                .unwrap()
                .1
                .as_deref(),
            Some(b"updated".as_slice())
        );
    }

    #[tokio::test]
    async fn replay_preserves_binary_key_payload_and_header_bytes() {
        let key = Some(vec![0xff, 0, 0x80]);
        let value = Some(vec![0xff, 0, 0x81]);
        let headers = vec![("x-binary".into(), vec![0xff, 0, 0x82])];
        let (actual, _) = replay_one(key.clone(), value.clone(), headers.clone(), None).await;
        assert_eq!(actual.key, key);
        assert_eq!(actual.value, value);
        assert_eq!(
            actual.headers,
            headers
                .into_iter()
                .map(|(k, v)| (k, Some(v)))
                .collect::<Vec<_>>()
        );
    }

    #[tokio::test]
    async fn replay_preserves_tombstone_distinct_from_present_empty() {
        for value in [None, Some(Vec::new())] {
            let (actual, _) = replay_one(Some(b"key".to_vec()), value.clone(), vec![], None).await;
            assert_eq!(
                actual.value, value,
                "null deletion and zero-byte value have different compaction semantics"
            );
        }
    }

    #[tokio::test]
    async fn replay_text_transform_changes_only_selected_key_and_header() {
        let (actual, _) = replay_one(
            Some(vec![0xff]),
            Some(vec![0x80, 0]),
            vec![
                ("override".into(), vec![0xff]),
                ("preserve".into(), vec![0xfe, 0]),
            ],
            Some(ReplayTransform {
                set_key: Some("new-key".into()),
                add_header: Some(("override".into(), "new-value".into())),
            }),
        )
        .await;
        assert_eq!(actual.key.as_deref(), Some(b"new-key".as_slice()));
        assert_eq!(actual.value, Some(vec![0x80, 0]));
        assert_eq!(
            actual.headers,
            vec![
                ("override".into(), Some(b"new-value".to_vec())),
                ("preserve".into(), Some(vec![0xfe, 0]))
            ]
        );
    }

    #[tokio::test]
    async fn replay_unicode_preview_never_panics_at_a_multibyte_boundary() {
        for key in [
            format!("{}é", "a".repeat(63)),
            "é".repeat(40),
            "".into(),
            "a".repeat(64),
        ] {
            let (actual, response) = replay_one(
                Some(key.clone().into_bytes()),
                Some(b"value".to_vec()),
                vec![],
                None,
            )
            .await;
            assert_eq!(actual.key, Some(key.clone().into_bytes()));
            assert_eq!(response.count, 1);
            let preview = response.evidence[0].key_preview.as_ref().unwrap();
            assert!(preview.chars().count() <= 65);
            if key.len() <= 64 {
                assert_eq!(preview, &key);
            }
        }
    }

    #[tokio::test]
    async fn public_produce_empty_text_is_tombstone_but_empty_base64_is_present_empty() {
        let mock = MockCluster::new(1).unwrap();
        mock.create_topic("public-produce", 1, 1).unwrap();
        let client = Arc::new(
            KafkaClient::connect(&KafkaConnSpec {
                bootstrap_servers: mock.bootstrap_servers(),
                security_protocol: SecurityProtocol::Plaintext,
                sasl_mechanism: None,
                sasl_username: None,
                sasl_password: None,
                tls_skip_verify: false,
            })
            .unwrap(),
        );
        for value_base64 in [false, true] {
            client
                .produce(
                    "public-produce",
                    &ProduceReq {
                        partition: Some(0),
                        key: Some("key".into()),
                        value: String::new(),
                        headers: vec![],
                        key_base64: false,
                        value_base64,
                        confirm: true,
                        single_attempt: false,
                    },
                )
                .await
                .unwrap();
        }
        let raw = tokio::task::spawn_blocking(move || {
            client.consume_raw("public-produce", &serde_json::from_value(serde_json::json!({
            "partition": 0, "start": { "type": "beginning" }, "limit": 2, "max_wait_ms": 3000
        })).unwrap())
        })
        .await
        .unwrap()
        .unwrap();
        assert_eq!(raw.messages.len(), 2);
        assert_eq!(
            raw.messages[0].value, None,
            "documented empty non-base64 input produces a tombstone"
        );
        assert_eq!(
            raw.messages[1].value,
            Some(vec![]),
            "base64 can represent a present zero-byte payload"
        );
    }
}

#[cfg(test)]
mod reset_guard_tests {
    use super::*;

    /// integrations-4-04: only a member-less group can take a reset; the
    /// message names the group and its state (and is the dry-run warning).
    #[test]
    fn reset_is_refused_for_groups_with_live_members() {
        assert_eq!(reset_blocked_reason("g", "Empty"), None);
        assert_eq!(reset_blocked_reason("g", "dead"), None);
        assert_eq!(
            reset_blocked_reason("orders", "Stable").as_deref(),
            Some("consumer group orders is Stable; stop its consumers first")
        );
        assert!(reset_blocked_reason("g", "PreparingRebalance").is_some());
        assert_eq!(
            reset_blocked_reason("g", " ").as_deref(),
            Some("consumer group g is in an unknown state; stop its consumers first")
        );
    }

    #[test]
    fn reset_failure_names_the_partitions_it_did_not_apply() {
        let f = crate::kafka::ResetFailure {
            error: Error::Upstream("Broker: Topic authorization failed".into()),
            partition_errors: vec![crate::types::PartitionError {
                topic: "payments".into(),
                partition: 2,
                error: "Broker: Topic authorization failed".into(),
            }],
        };
        let msg = f.into_error().to_string();
        assert!(msg.contains("payments[2]"), "{msg}");
        assert!(msg.contains("the others were committed"), "{msg}");
    }
}

#[cfg(test)]
mod lag_alert_eval_tests {
    use super::*;

    fn offset(topic: &str, partition: i32, lag: i64) -> GroupOffset {
        GroupOffset {
            topic: topic.into(),
            partition,
            current_offset: 0,
            high_watermark: lag,
            lag,
        }
    }

    fn row(topic: &str, group: &str, threshold: i64, enabled: bool) -> LagAlertRow {
        LagAlertRow {
            id: "a1".into(),
            cluster_id: "c1".into(),
            topic: topic.into(),
            group_name: group.into(),
            threshold,
            enabled,
            created_at: chrono::Utc::now(),
        }
    }

    /// The alert list used to pass an EMPTY lag map, so `breach_lag` could
    /// never be set. A described group's per-topic lag now reaches the alert.
    #[test]
    fn described_group_lag_sets_current_and_breach_lag() {
        let detail = GroupDetail {
            group_id: "billing".into(),
            state: "Stable".into(),
            protocol_type: "consumer".into(),
            protocol: "range".into(),
            members: vec![],
            offsets: vec![
                offset("orders", 0, 700),
                offset("orders", 1, 400),
                offset("refunds", 0, 3),
            ],
            total_lag: 1103,
        };
        let lags = group_topic_lags(&detail);
        assert_eq!(lags.get("billing:orders"), Some(&1100));
        assert_eq!(lags.get("billing:refunds"), Some(&3));

        let hit = lag_alert_from_row(row("orders", "billing", 1000, true), &lags);
        assert_eq!((hit.current_lag, hit.breach_lag), (Some(1100), Some(1100)));
        let under = lag_alert_from_row(row("refunds", "billing", 10, true), &lags);
        assert_eq!((under.current_lag, under.breach_lag), (Some(3), None));
        let disabled = lag_alert_from_row(row("orders", "billing", 1000, false), &lags);
        assert_eq!(disabled.breach_lag, None);
        let unknown = lag_alert_from_row(row("orders", "other", 1, true), &lags);
        assert_eq!((unknown.current_lag, unknown.breach_lag), (None, None));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn prometheus_scrape_shares_one_timed_sample_across_concurrent_readers() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let hits = Arc::new(AtomicUsize::new(0));
        let gate = Arc::new(tokio::sync::Mutex::new(()));
        let state = Arc::new(Mutex::new(ClusterMetricState::default()));
        let fetch = |hits: Arc<AtomicUsize>| {
            move || async move {
                hits.fetch_add(1, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(80)).await;
                Ok("redpanda_memory_allocated_memory{shard=\"0\"} 2048\n".to_string())
            }
        };
        tokio::join!(
            scrape_prom_with(gate.clone(), state.clone(), fetch(hits.clone())),
            scrape_prom_with(gate.clone(), state.clone(), fetch(hits.clone())),
        );
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        let m = state.lock().unwrap().build_cached_shared();
        assert!(m.prometheus_available);
        assert_eq!(m.brokers.len(), 1);
        assert_eq!(m.brokers[0].memory_used_bytes, Some(2048.0));
    }
}

#[cfg(test)]
mod secret_swap_tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;

    #[derive(Default)]
    struct Mem(Mutex<HashMap<String, String>>);
    impl SecretStore for Mem {
        fn get(&self, k: &str) -> Result<Option<String>> {
            Ok(self.0.lock().unwrap().get(k).cloned())
        }
        fn put(&self, k: &str, v: &str) -> Result<()> {
            self.0.lock().unwrap().insert(k.into(), v.into());
            Ok(())
        }
        fn delete(&self, k: &str) -> Result<()> {
            self.0.lock().unwrap().remove(k);
            Ok(())
        }
    }

    /// R8: a failed row update after a new password leaves the old password
    /// paired with the old servers; a good one retires the superseded key.
    #[tokio::test]
    async fn a_failed_edit_keeps_the_old_password_with_the_old_servers() {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::open(&dir.path().join("brokers.db"))
            .await
            .unwrap();
        let user = otto_core::new_id();
        sqlx::query("INSERT INTO users(id,username,password_hash,display_name,is_root,disabled,created_at) VALUES(?,?, 'hash','Fixture',1,0,strftime('%Y-%m-%dT%H:%M:%fZ','now'))")
            .bind(&user).bind(&user).execute(&pool).await.unwrap();
        let mem = Arc::new(Mem::default());
        let svc = BrokersService::new(BrokerClustersRepo::new(pool.clone()), mem.clone(), None);
        let req = |servers: &str, pw: &str| -> UpsertClusterReq {
            serde_json::from_value(serde_json::json!({
                "name": "k", "bootstrap_servers": servers, "security_protocol": "sasl_plaintext",
                "sasl_mechanism": "scram_sha_256", "sasl_username": "u", "sasl_password": pw
            }))
            .unwrap()
        };
        let c = svc
            .create_cluster(None, user, req("a:9092", "old-pw"))
            .await
            .unwrap();
        let snapshot = mem.0.lock().unwrap().clone();
        sqlx::query("CREATE TRIGGER fail_upd BEFORE UPDATE ON broker_clusters BEGIN SELECT RAISE(ABORT, 'boom'); END")
            .execute(&pool).await.unwrap();
        svc.update_cluster(&c.id, req("b:9092", "new-pw"))
            .await
            .unwrap_err();
        assert_eq!(
            *mem.0.lock().unwrap(),
            snapshot,
            "a failed edit touched the Keychain"
        );
        let row = svc.repo.get(&c.id).await.unwrap();
        assert_eq!(row.bootstrap_servers, "a:9092");
        assert_eq!(
            mem.0
                .lock()
                .unwrap()
                .get(row.secret_ref.as_deref().unwrap())
                .map(String::as_str),
            Some("old-pw")
        );
        sqlx::query("DROP TRIGGER fail_upd")
            .execute(&pool)
            .await
            .unwrap();
        svc.update_cluster(&c.id, req("b:9092", "new-pw"))
            .await
            .unwrap();
        let row = svc.repo.get(&c.id).await.unwrap();
        let all = mem.0.lock().unwrap().clone();
        assert_eq!(all.len(), 1, "{all:?}");
        assert_eq!(
            all.get(row.secret_ref.as_deref().unwrap())
                .map(String::as_str),
            Some("new-pw")
        );
    }

    /// B-5: an edit that moves where a stored password goes — other brokers,
    /// TLS/SASL changed, certificate checks off, another registry — needs
    /// the password again; a rename or reordering the same brokers does not.
    #[tokio::test]
    async fn a_moved_cluster_needs_its_password_again() {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::open(&dir.path().join("brokers.db"))
            .await
            .unwrap();
        let user = otto_core::new_id();
        sqlx::query("INSERT INTO users(id,username,password_hash,display_name,is_root,disabled,created_at) VALUES(?,?, 'hash','Fixture',1,0,strftime('%Y-%m-%dT%H:%M:%fZ','now'))")
            .bind(&user).bind(&user).execute(&pool).await.unwrap();
        let mem = Arc::new(Mem::default());
        let svc = BrokersService::new(BrokerClustersRepo::new(pool.clone()), mem.clone(), None);
        let base = serde_json::json!({
            "name": "k", "bootstrap_servers": "a:9093,b:9093", "security_protocol": "sasl_ssl",
            "sasl_mechanism": "scram_sha_256", "sasl_username": "u",
            "schema_registry_url": "https://sr.internal", "schema_registry_username": "sr"
        });
        let with = |patch: serde_json::Value| -> UpsertClusterReq {
            let mut v = base.clone();
            for (k, x) in patch.as_object().unwrap() {
                v[k] = x.clone();
            }
            serde_json::from_value(v).unwrap()
        };
        let c = svc
            .create_cluster(
                None,
                user,
                with(
                    serde_json::json!({"sasl_password": "pw", "schema_registry_password": "srpw"}),
                ),
            )
            .await
            .unwrap();
        let moved = |e: Error| matches!(&e, Error::Invalid(m) if m.contains("The address changed"));
        for patch in [
            serde_json::json!({"bootstrap_servers": "evil:9093"}),
            serde_json::json!({"bootstrap_servers": "a:9093,b:9093,evil:9093"}),
            serde_json::json!({"security_protocol": "sasl_plaintext"}),
            serde_json::json!({"sasl_mechanism": "plain"}),
            serde_json::json!({"tls_skip_verify": true}),
            serde_json::json!({"schema_registry_url": "https://evil.example"}),
            serde_json::json!({"schema_registry_url": "https://evil.example\\@sr.internal"}),
        ] {
            let err = svc
                .update_cluster(&c.id, with(patch.clone()))
                .await
                .unwrap_err();
            assert!(moved(err), "{patch}");
        }
        let row = svc.repo.get(&c.id).await.unwrap();
        assert_eq!(row.bootstrap_servers, "a:9093,b:9093");
        assert_eq!(
            row.schema_registry_url.as_deref(),
            Some("https://sr.internal")
        );
        // Not a move: a rename, the same brokers reordered, another path on
        // the same registry origin.
        svc.update_cluster(
            &c.id,
            with(
                serde_json::json!({"name": "k2", "bootstrap_servers": "B:9093, a:9093",
                "schema_registry_url": "https://sr.internal/v2"}),
            ),
        )
        .await
        .unwrap();
        // With the password again, the move goes through.
        svc.update_cluster(
            &c.id,
            with(serde_json::json!({"bootstrap_servers": "c:9093", "sasl_password": "pw2"})),
        )
        .await
        .unwrap();
        svc.update_cluster(
            &c.id,
            with(serde_json::json!({"bootstrap_servers": "c:9093",
                "schema_registry_url": "https://sr2.internal", "schema_registry_password": "srpw2"})),
        )
        .await
        .unwrap();
    }
}
