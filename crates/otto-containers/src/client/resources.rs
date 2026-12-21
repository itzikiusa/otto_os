//! Docker images, volumes, networks, and system prune operations.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex as StdMutex};
use std::time::{Duration, Instant};

use hyper::Method;
use otto_core::{Error, Result};
use serde::Deserialize;
use serde_json::Value;
use tokio::sync::{mpsc, Mutex as TokioMutex};

use crate::types::{
    ContainerActionResp, ImageInspectResp, ImagesListResp, NetworkSummary, NetworksListResp,
    PrunePhaseError, PruneResp, PullImageReq, PullImageResp, PullProgressEvent, SystemPruneReq,
    SystemPruneResp, VolumesListResp,
};

use super::containers::{validate_id, validate_image_ref};
use super::parse::{
    parse_image_inspect, parse_image_summary, parse_network_summary, parse_volume_summary,
    string_array, u64_field, RawImageSummary, RawNetworkSummary, RawVolumeList,
};
use super::transport::{
    check_status, encode_query_component, DEFAULT_TIMEOUT, MAX_JSON_BODY, PULL_TIMEOUT,
};
use super::{invalidate_info_cache, DockerClient, API_PREFIX};

const USAGE_INDEX_TTL: Duration = Duration::from_secs(5);

#[derive(Clone)]
struct CachedUsageIndex {
    fetched_at: Instant,
    used_images: Arc<BTreeSet<String>>,
    volume_refs: Arc<HashMap<String, usize>>,
}

static USAGE_CACHE: LazyLock<StdMutex<HashMap<PathBuf, CachedUsageIndex>>> =
    LazyLock::new(|| StdMutex::new(HashMap::new()));

static USAGE_FLIGHT: LazyLock<StdMutex<HashMap<PathBuf, Arc<TokioMutex<()>>>>> =
    LazyLock::new(|| StdMutex::new(HashMap::new()));

/// Evict any cached container->image/volume usage index for `socket_path`.
pub(crate) fn invalidate_usage_cache(socket_path: &Path) {
    let mut map = USAGE_CACHE.lock().unwrap_or_else(|p| p.into_inner());
    map.remove(socket_path);
}

fn usage_flight_lock(socket_path: &Path) -> Arc<TokioMutex<()>> {
    let mut map = USAGE_FLIGHT.lock().unwrap_or_else(|p| p.into_inner());
    map.entry(socket_path.to_path_buf())
        .or_insert_with(|| Arc::new(TokioMutex::new(())))
        .clone()
}

fn null_vec_default<'de, D, T>(deserializer: D) -> std::result::Result<Vec<T>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Ok(Option::<Vec<T>>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Deserialize)]
struct UsageMountRow {
    #[serde(rename = "Type", default)]
    mount_type: Option<String>,
    #[serde(rename = "Name", default)]
    name: Option<String>,
}

#[derive(Deserialize)]
struct UsageContainerRow {
    #[serde(rename = "ImageID", default)]
    image_id: String,
    #[serde(rename = "Mounts", default, deserialize_with = "null_vec_default")]
    mounts: Vec<UsageMountRow>,
}

impl DockerClient {
    /// Resolve a coalesced, short-lived per-engine index of image and volume
    /// usage across all containers (`ImageID` + volume mounts only).
    async fn resolve_usage_index(&self) -> Result<CachedUsageIndex> {
        {
            let map = USAGE_CACHE.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(cached) = map.get(&self.socket_path) {
                if cached.fetched_at.elapsed() < USAGE_INDEX_TTL {
                    return Ok(cached.clone());
                }
            }
        }
        let flight = usage_flight_lock(&self.socket_path);
        let _guard = flight.lock().await;
        {
            let map = USAGE_CACHE.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(cached) = map.get(&self.socket_path) {
                if cached.fetched_at.elapsed() < USAGE_INDEX_TTL {
                    return Ok(cached.clone());
                }
            }
        }
        let containers_path = format!("{API_PREFIX}/containers/json?all=true");
        let list: Vec<UsageContainerRow> = self
            .get_json(&containers_path, true, DEFAULT_TIMEOUT)
            .await?;
        let mut used_images = BTreeSet::new();
        let mut volume_refs: HashMap<String, usize> = HashMap::new();
        for c in list {
            if !c.image_id.is_empty() {
                used_images.insert(c.image_id);
            }
            let mut seen_vols: BTreeSet<String> = BTreeSet::new();
            for m in c.mounts {
                if m.mount_type
                    .as_deref()
                    .is_some_and(|t| t.eq_ignore_ascii_case("volume"))
                {
                    if let Some(name) = m.name.filter(|s| !s.is_empty()) {
                        if seen_vols.insert(name.clone()) {
                            *volume_refs.entry(name).or_insert(0) += 1;
                        }
                    }
                }
            }
        }
        let entry = CachedUsageIndex {
            fetched_at: Instant::now(),
            used_images: Arc::new(used_images),
            volume_refs: Arc::new(volume_refs),
        };
        {
            let mut map = USAGE_CACHE.lock().unwrap_or_else(|p| p.into_inner());
            map.retain(|_, v| v.fetched_at.elapsed() < USAGE_INDEX_TTL * 4);
            map.insert(self.socket_path.clone(), entry.clone());
        }
        Ok(entry)
    }

    /// List local images (`GET /containers/images`).
    pub async fn list_images(&self) -> Result<ImagesListResp> {
        let images_path = format!("{API_PREFIX}/images/json");
        let (raw_res, usage_res) = tokio::join!(
            self.get_json::<Vec<RawImageSummary>>(&images_path, true, DEFAULT_TIMEOUT),
            self.resolve_usage_index(),
        );
        let raw = raw_res?;
        let (used_images, usage_unknown) = match usage_res {
            Ok(idx) => (Some(idx.used_images), false),
            Err(err) => {
                tracing::warn!(
                    socket = %self.socket_path.display(),
                    error = %err,
                    "failed to resolve container image usage; reporting usage_unknown"
                );
                (None, true)
            }
        };

        let mut images = Vec::with_capacity(raw.len());
        for item in raw {
            images.push(parse_image_summary(item, used_images.as_deref()));
        }
        images.sort_by_key(|a| std::cmp::Reverse(a.created));
        Ok(ImagesListResp {
            images,
            usage_unknown,
        })
    }

    /// Inspect one local image (`GET /containers/images/{id}`): only the ports it
    /// declares. `/`, `:` and `@` stay literal, as the docker CLI sends them.
    pub async fn inspect_image(&self, reference: &str) -> Result<ImageInspectResp> {
        let reference = reference.trim();
        validate_image_ref(reference)?;
        let name = encode_query_component(reference)
            .replace("%2F", "/")
            .replace("%3A", ":")
            .replace("%40", "@");
        let v: Value = self
            .get_json(
                &format!("{API_PREFIX}/images/{name}/json"),
                true,
                DEFAULT_TIMEOUT,
            )
            .await?;
        Ok(parse_image_inspect(&v))
    }

    /// Pull an image from a registry (`POST /containers/images/pull`), streaming
    /// NDJSON progress frames incrementally so large pulls never falsely succeed
    /// on body truncation.
    pub async fn pull_image(&self, req: &PullImageReq) -> Result<PullImageResp> {
        let reference = req.reference.trim();
        validate_image_ref(reference)?;
        let (from_image, tag) = split_image_ref(reference);
        let mut path = format!(
            "{API_PREFIX}/images/create?fromImage={}",
            encode_query_component(from_image)
        );
        if let Some(t) = tag {
            path.push_str("&tag=");
            path.push_str(&encode_query_component(t));
        }
        if let Some(p) = req
            .platform
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            path.push_str("&platform=");
            path.push_str(&encode_query_component(p));
        }

        let mut events = Vec::new();
        let mut digest = None;
        let mut last_status = "Pulled".to_string();

        self.stream_ndjson(Method::POST, &path, false, PULL_TIMEOUT, |line| {
            if let Ok(val) = serde_json::from_str::<Value>(line) {
                if let Some(err) = val.get("error").and_then(|e| e.as_str()) {
                    return Err(Error::Upstream(format!("image pull failed: {err}")));
                }
                if let Some(status) = val.get("status").and_then(|s| s.as_str()) {
                    last_status = status.to_string();
                    if let Some(d) = status.strip_prefix("Digest: ") {
                        digest = Some(d.trim().to_string());
                    }
                    if events.len() < 50 {
                        events.push(status.to_string());
                    }
                }
            }
            Ok(())
        })
        .await?;

        invalidate_info_cache(&self.socket_path);
        Ok(PullImageResp {
            reference: reference.to_string(),
            status: last_status,
            digest,
            events,
        })
    }

    /// Stream live layer progress events for `POST /containers/images/pull/stream`.
    /// Dropping `tx`'s receiver immediately cancels the underlying Docker pull.
    pub async fn pull_image_stream(&self, req: &PullImageReq, tx: mpsc::Sender<PullProgressEvent>) {
        let reference = req.reference.trim().to_string();
        if let Err(err) = validate_image_ref(&reference) {
            let _ = tx
                .send(PullProgressEvent {
                    phase: "error".into(),
                    reference,
                    id: None,
                    status: "Invalid image reference".into(),
                    progress: None,
                    current: None,
                    total: None,
                    digest: None,
                    error: Some(err.public_message()),
                })
                .await;
            return;
        }
        let (from_image, tag) = split_image_ref(&reference);
        let mut path = format!(
            "{API_PREFIX}/images/create?fromImage={}",
            encode_query_component(from_image)
        );
        if let Some(t) = tag {
            path.push_str("&tag=");
            path.push_str(&encode_query_component(t));
        }
        if let Some(p) = req
            .platform
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            path.push_str("&platform=");
            path.push_str(&encode_query_component(p));
        }

        let mut digest: Option<String> = None;
        let mut last_status = "Pulled".to_string();
        let mut cancelled = false;

        // Race the WHOLE upstream request (admission wait + connect + body read)
        // against the receiver going away: a cancelled pull must release the
        // admission permit and the Docker connection immediately, not at the
        // next progress line (a stalled registry can sit silent for minutes).
        let pull = self.stream_ndjson(Method::POST, &path, false, PULL_TIMEOUT, |line| {
            if tx.is_closed() {
                cancelled = true;
                return Err(Error::Upstream("image pull cancelled".into()));
            }
            if let Ok(val) = serde_json::from_str::<Value>(line) {
                if let Some(err) = val.get("error").and_then(|e| e.as_str()) {
                    return Err(Error::Upstream(format!("image pull failed: {err}")));
                }
                if let Some(status) = val.get("status").and_then(|s| s.as_str()) {
                    last_status = status.to_string();
                    if let Some(d) = status.strip_prefix("Digest: ") {
                        digest = Some(d.trim().to_string());
                    }
                    let id = val.get("id").and_then(|s| s.as_str()).map(str::to_string);
                    let progress = val
                        .get("progress")
                        .and_then(|s| s.as_str())
                        .map(str::to_string);
                    let current = val
                        .pointer("/progressDetail/current")
                        .and_then(|n| n.as_u64());
                    let total = val
                        .pointer("/progressDetail/total")
                        .and_then(|n| n.as_u64());
                    let ev = PullProgressEvent {
                        phase: "progress".into(),
                        reference: reference.clone(),
                        id,
                        status: status.to_string(),
                        progress,
                        current,
                        total,
                        digest: digest.clone(),
                        error: None,
                    };
                    match tx.try_send(ev) {
                        Ok(()) | Err(mpsc::error::TrySendError::Full(_)) => {}
                        Err(mpsc::error::TrySendError::Closed(_)) => {
                            cancelled = true;
                            return Err(Error::Upstream("image pull cancelled".into()));
                        }
                    }
                }
            }
            Ok(())
        });
        let res = tokio::select! {
            r = pull => Some(r),
            () = tx.closed() => None,
        };
        invalidate_info_cache(&self.socket_path);
        let Some(res) = res else {
            return;
        };
        if cancelled {
            return;
        }
        match res {
            Ok(()) => {
                let _ = tx
                    .send(PullProgressEvent {
                        phase: "done".into(),
                        reference,
                        id: None,
                        status: last_status,
                        progress: None,
                        current: None,
                        total: None,
                        digest,
                        error: None,
                    })
                    .await;
            }
            Err(err) => {
                let _ = tx
                    .send(PullProgressEvent {
                        phase: "error".into(),
                        reference,
                        id: None,
                        status: "Pull failed".into(),
                        progress: None,
                        current: None,
                        total: None,
                        digest,
                        error: Some(err.public_message()),
                    })
                    .await;
            }
        }
    }

    /// Delete an image by ID (`DELETE /containers/images/{id}`).
    pub async fn remove_image(&self, id: &str, force: bool) -> Result<ContainerActionResp> {
        validate_id("image id", id)?;
        // An untagged parent may be outside the user's reviewed selection.
        let path = format!(
            "{API_PREFIX}/images/{}?force={force}&noprune=true",
            encode_query_component(id)
        );
        let resp = self
            .request(
                Method::DELETE,
                &path,
                None,
                false,
                DEFAULT_TIMEOUT,
                MAX_JSON_BODY,
            )
            .await?;
        check_status(&resp)?;
        invalidate_info_cache(&self.socket_path);
        Ok(ContainerActionResp {
            ok: true,
            id: id.to_string(),
            action: "remove_image".into(),
            message: None,
        })
    }

    /// Prune unused or dangling images (`POST /containers/images/prune`).
    pub async fn prune_images(&self, dangling_only: bool) -> Result<PruneResp> {
        let filters = if dangling_only {
            r#"{"dangling":["true"]}"#
        } else {
            r#"{"dangling":["false"]}"#
        };
        let path = format!(
            "{API_PREFIX}/images/prune?filters={}",
            encode_query_component(filters)
        );
        let resp = self
            .request(
                Method::POST,
                &path,
                None,
                false,
                DEFAULT_TIMEOUT,
                MAX_JSON_BODY,
            )
            .await?;
        check_status(&resp)?;
        invalidate_info_cache(&self.socket_path);
        let v: Value = serde_json::from_slice(&resp.body).unwrap_or(Value::Null);
        let deleted = v
            .get("ImagesDeleted")
            .and_then(|a| a.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        item.get("Deleted")
                            .or_else(|| item.get("Untagged"))
                            .and_then(|s| s.as_str())
                            .map(str::to_string)
                    })
                    .collect()
            })
            .unwrap_or_default();
        Ok(PruneResp {
            kind: "images".into(),
            deleted,
            space_reclaimed_bytes: u64_field(&v, "SpaceReclaimed"),
        })
    }

    /// List volumes (`GET /containers/volumes`).
    pub async fn list_volumes(&self) -> Result<VolumesListResp> {
        let raw: RawVolumeList = self
            .get_json(&format!("{API_PREFIX}/volumes"), true, DEFAULT_TIMEOUT)
            .await?;
        let raw_volumes = raw.volumes;

        let needs_ref_resolution = raw_volumes.iter().any(|item| {
            !item
                .usage_data
                .as_ref()
                .and_then(|u| u.ref_count)
                .is_some_and(|n| n >= 0)
        });
        let mounted_counts = if needs_ref_resolution {
            match self.resolve_usage_index().await {
                Ok(idx) => Some(idx.volume_refs),
                Err(err) => {
                    tracing::warn!(
                        socket = %self.socket_path.display(),
                        error = %err,
                        "failed to resolve container volume references; marking unreported volumes as usage_unknown"
                    );
                    None
                }
            }
        } else {
            None
        };

        let mut volumes = Vec::with_capacity(raw_volumes.len());
        for item in raw_volumes {
            volumes.push(parse_volume_summary(item, mounted_counts.as_deref()));
        }
        volumes.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(VolumesListResp { volumes })
    }

    /// Delete one volume (`DELETE /containers/volumes/{name}`).
    pub async fn remove_volume(&self, name: &str, force: bool) -> Result<ContainerActionResp> {
        validate_id("volume name", name)?;
        let path = format!(
            "{API_PREFIX}/volumes/{}?force={force}",
            encode_query_component(name)
        );
        let resp = self
            .request(
                Method::DELETE,
                &path,
                None,
                false,
                DEFAULT_TIMEOUT,
                MAX_JSON_BODY,
            )
            .await?;
        check_status(&resp)?;
        invalidate_info_cache(&self.socket_path);
        Ok(ContainerActionResp {
            ok: true,
            id: name.to_string(),
            action: "remove_volume".into(),
            message: None,
        })
    }

    /// Prune unused volumes (`POST /containers/volumes/prune`).
    pub async fn prune_volumes(&self) -> Result<PruneResp> {
        let resp = self
            .request(
                Method::POST,
                &format!("{API_PREFIX}/volumes/prune"),
                None,
                false,
                DEFAULT_TIMEOUT,
                MAX_JSON_BODY,
            )
            .await?;
        check_status(&resp)?;
        let v: Value = serde_json::from_slice(&resp.body).unwrap_or(Value::Null);
        let deleted = string_array(&v, "VolumesDeleted");
        Ok(PruneResp {
            kind: "volumes".into(),
            deleted,
            space_reclaimed_bytes: u64_field(&v, "SpaceReclaimed"),
        })
    }

    /// List networks (`GET /containers/networks`).
    pub async fn list_networks(&self) -> Result<NetworksListResp> {
        let raw: Vec<RawNetworkSummary> = self
            .get_json(&format!("{API_PREFIX}/networks"), true, DEFAULT_TIMEOUT)
            .await?;
        let mut networks: Vec<NetworkSummary> =
            raw.into_iter().map(parse_network_summary).collect();
        networks.sort_by(|a, b| {
            a.built_in
                .cmp(&b.built_in)
                .then_with(|| a.name.cmp(&b.name))
        });
        Ok(NetworksListResp { networks })
    }

    /// Delete one network (`DELETE /containers/networks/{id}`).
    pub async fn remove_network(&self, id: &str) -> Result<ContainerActionResp> {
        validate_id("network id", id)?;
        let path = format!("{API_PREFIX}/networks/{}", encode_query_component(id));
        let resp = self
            .request(
                Method::DELETE,
                &path,
                None,
                false,
                DEFAULT_TIMEOUT,
                MAX_JSON_BODY,
            )
            .await?;
        check_status(&resp)?;
        invalidate_info_cache(&self.socket_path);
        Ok(ContainerActionResp {
            ok: true,
            id: id.to_string(),
            action: "remove_network".into(),
            message: None,
        })
    }

    /// Prune unused networks (`POST /containers/networks/prune`).
    pub async fn prune_networks(&self) -> Result<PruneResp> {
        let resp = self
            .request(
                Method::POST,
                &format!("{API_PREFIX}/networks/prune"),
                None,
                false,
                DEFAULT_TIMEOUT,
                MAX_JSON_BODY,
            )
            .await?;
        check_status(&resp)?;
        let v: Value = serde_json::from_slice(&resp.body).unwrap_or(Value::Null);
        Ok(PruneResp {
            kind: "networks".into(),
            deleted: string_array(&v, "NetworksDeleted"),
            space_reclaimed_bytes: 0,
        })
    }

    /// Prune stopped containers, unused networks, unused images, and optionally volumes.
    /// Reports per-phase outcomes so partial deletions are never hidden behind a
    /// generic failure when a later phase errors.
    pub async fn system_prune(&self, req: &SystemPruneReq) -> Result<SystemPruneResp> {
        let mut errors: Vec<PrunePhaseError> = Vec::new();
        let mut succeeded_phases = 0usize;

        let (containers_deleted, mut space_reclaimed) = match self
            .request(
                Method::POST,
                &format!("{API_PREFIX}/containers/prune"),
                None,
                false,
                DEFAULT_TIMEOUT,
                MAX_JSON_BODY,
            )
            .await
            .and_then(|resp| {
                check_status(&resp)?;
                Ok(resp)
            }) {
            Ok(c_resp) => {
                succeeded_phases += 1;
                let c_val: Value = serde_json::from_slice(&c_resp.body).unwrap_or(Value::Null);
                (
                    string_array(&c_val, "ContainersDeleted"),
                    u64_field(&c_val, "SpaceReclaimed"),
                )
            }
            Err(err) => {
                errors.push(PrunePhaseError {
                    phase: "containers".into(),
                    error: err.public_message(),
                });
                (Vec::new(), 0)
            }
        };

        let (images_res, networks_res, volumes_res) = tokio::join!(
            self.prune_images(!req.all_unused_images),
            self.prune_networks(),
            async {
                if req.include_volumes {
                    Some(self.prune_volumes().await)
                } else {
                    None
                }
            }
        );

        let images_deleted = match images_res {
            Ok(images) => {
                succeeded_phases += 1;
                space_reclaimed = space_reclaimed.saturating_add(images.space_reclaimed_bytes);
                images.deleted
            }
            Err(err) => {
                errors.push(PrunePhaseError {
                    phase: "images".into(),
                    error: err.public_message(),
                });
                Vec::new()
            }
        };

        let networks_deleted = match networks_res {
            Ok(networks) => {
                succeeded_phases += 1;
                networks.deleted
            }
            Err(err) => {
                errors.push(PrunePhaseError {
                    phase: "networks".into(),
                    error: err.public_message(),
                });
                Vec::new()
            }
        };

        let volumes_deleted = match volumes_res {
            Some(Ok(vols)) => {
                succeeded_phases += 1;
                space_reclaimed = space_reclaimed.saturating_add(vols.space_reclaimed_bytes);
                vols.deleted
            }
            Some(Err(err)) => {
                errors.push(PrunePhaseError {
                    phase: "volumes".into(),
                    error: err.public_message(),
                });
                Vec::new()
            }
            None => Vec::new(),
        };

        invalidate_usage_cache(&self.socket_path);
        invalidate_info_cache(&self.socket_path);

        if succeeded_phases == 0 && !errors.is_empty() {
            let summary = errors
                .iter()
                .map(|e| format!("{}: {}", e.phase, e.error))
                .collect::<Vec<_>>()
                .join("; ");
            return Err(Error::Upstream(format!("system prune failed: {summary}")));
        }

        Ok(SystemPruneResp {
            containers_deleted,
            images_deleted,
            networks_deleted,
            volumes_deleted,
            space_reclaimed_bytes: space_reclaimed,
            errors,
        })
    }
}

fn split_image_ref(reference: &str) -> (&str, Option<&str>) {
    if reference.contains('@') {
        return (reference, None);
    }
    let last_slash = reference.rfind('/');
    if let Some(colon) = reference.rfind(':') {
        if last_slash.map(|sl| colon > sl).unwrap_or(true) {
            return (&reference[..colon], Some(&reference[colon + 1..]));
        }
    }
    (reference, None)
}
