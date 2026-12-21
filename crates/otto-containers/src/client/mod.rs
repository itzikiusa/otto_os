//! Async Docker Engine API v1.47 client over Unix domain sockets.
//!
//! Uses `hyper` 1.x + `tokio::net::UnixStream` (mirroring `otto-k8s`'s proxy
//! gateway), enforces strict timeouts and bounded body caps, and attaches
//! `X-Otto-Background: 1` on background/read requests so idle-sleeping engines
//! are never kept awake by UI polling.

mod containers;
mod diagnostics;
mod logs;
mod parse;
mod preview;
mod resources;
mod secrets;
mod transport;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex as StdMutex};
use std::time::{Duration, Instant};

use hyper::Method;
use otto_core::{Error, Result};
use serde_json::Value;
use tokio::sync::Mutex as TokioMutex;

use crate::contexts::classify_engine;
use crate::types::{ContainersStatusResp, EngineKind};

pub use containers::{validate_container_name, validate_id, validate_image_ref};
pub use logs::decode_docker_log_stream;
pub(crate) use parse::classify_kiri_vm_state;
pub use parse::parse_container_stats;
pub use secrets::{is_secret_env, parse_env_entries};
pub use transport::encode_query_component;

/// Evict pooled sockets AND short-TTL `/info` + container usage caches for `socket_path`.
pub(crate) fn evict_socket_pool(socket_path: &Path) {
    transport::evict_socket_pool(socket_path);
    invalidate_info_cache(socket_path);
    resources::invalidate_usage_cache(socket_path);
}

const INFO_CACHE_TTL: Duration = Duration::from_secs(2);

#[derive(Clone)]
struct CachedInfoProbe {
    fetched_at: Instant,
    info: Option<Arc<Value>>,
    reachable: bool,
    error: Option<String>,
}

static INFO_CACHE: LazyLock<StdMutex<HashMap<PathBuf, CachedInfoProbe>>> =
    LazyLock::new(|| StdMutex::new(HashMap::new()));

static INFO_FLIGHT: LazyLock<StdMutex<HashMap<PathBuf, Arc<TokioMutex<()>>>>> =
    LazyLock::new(|| StdMutex::new(HashMap::new()));

pub(crate) fn invalidate_info_cache(socket_path: &Path) {
    let mut map = INFO_CACHE.lock().unwrap_or_else(|p| p.into_inner());
    map.remove(socket_path);
}

fn info_flight_lock(socket_path: &Path) -> Arc<TokioMutex<()>> {
    let mut map = INFO_FLIGHT.lock().unwrap_or_else(|p| p.into_inner());
    map.entry(socket_path.to_path_buf())
        .or_insert_with(|| Arc::new(TokioMutex::new(())))
        .clone()
}

/// Single-request probe result for `GET /v1.47/info` (replaces `/_ping` + `/info`).
pub(crate) enum InfoProbe {
    Unreachable,
    Reachable(Option<Value>),
}

/// Docker Engine API version prefix used for every request.
pub const API_PREFIX: &str = "/v1.47";

/// Header attached to background/poll read requests so idle-sleeping engines
/// do not reset their idle timer.
pub const BACKGROUND_HEADER: &str = "x-otto-background";

/// Upstream Kiri background header (prevents UI polls from keeping Kiri's VM awake).
pub const KIRI_BACKGROUND_HEADER: &str = "x-kiri-background";

/// Async client bound to one Docker Unix socket.
#[derive(Debug, Clone)]
pub struct DockerClient {
    socket_path: PathBuf,
}

impl DockerClient {
    pub fn new(socket_path: PathBuf) -> Self {
        Self { socket_path }
    }

    pub fn socket_path(&self) -> &Path {
        &self.socket_path
    }

    /// Fast background `/_ping` probe (`true` when the Unix socket answers HTTP 2xx).
    pub async fn ping_ok(&self) -> bool {
        matches!(
            self.request(
                Method::GET,
                &format!("{API_PREFIX}/_ping"),
                None,
                true,
                transport::PROBE_TIMEOUT,
                4096,
            )
            .await,
            Ok(resp) if (200..300).contains(&resp.status)
        )
    }

    /// Background `GET /info` JSON snapshot for embedded runtime probing.
    pub async fn raw_info(&self) -> Option<Value> {
        self.get_json(
            &format!("{API_PREFIX}/info"),
            true,
            transport::PROBE_TIMEOUT,
        )
        .await
        .ok()
    }

    /// Single-RTT probe combining reachability and `GET /info` JSON parsing,
    /// coalesced and cached for 2 s per socket path so concurrent `/status` and
    /// `/runtime` checks on Kiri share one upstream `/info` call.
    async fn fetch_info_cached(&self) -> CachedInfoProbe {
        {
            let map = INFO_CACHE.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(cached) = map.get(&self.socket_path) {
                if cached.fetched_at.elapsed() < INFO_CACHE_TTL {
                    return cached.clone();
                }
            }
        }
        let flight = info_flight_lock(&self.socket_path);
        let _guard = flight.lock().await;
        {
            let map = INFO_CACHE.lock().unwrap_or_else(|p| p.into_inner());
            if let Some(cached) = map.get(&self.socket_path) {
                if cached.fetched_at.elapsed() < INFO_CACHE_TTL {
                    return cached.clone();
                }
            }
        }
        let entry = match self
            .request(
                Method::GET,
                &format!("{API_PREFIX}/info"),
                None,
                true,
                transport::PROBE_TIMEOUT,
                transport::MAX_JSON_BODY,
            )
            .await
        {
            Err(err) => {
                if matches!(err, Error::Internal(_)) {
                    tracing::error!(error = %err, "docker /info probe internal error");
                }
                CachedInfoProbe {
                    fetched_at: Instant::now(),
                    info: None,
                    reachable: false,
                    error: Some(err.public_message()),
                }
            }
            Ok(resp) if (200..300).contains(&resp.status) => {
                match serde_json::from_slice::<Value>(&resp.body) {
                    Ok(v) => CachedInfoProbe {
                        fetched_at: Instant::now(),
                        info: Some(Arc::new(v)),
                        reachable: true,
                        error: None,
                    },
                    Err(e) => CachedInfoProbe {
                        fetched_at: Instant::now(),
                        info: None,
                        reachable: true,
                        error: Some(format!("parse Docker /info JSON: {e}")),
                    },
                }
            }
            Ok(resp) => CachedInfoProbe {
                fetched_at: Instant::now(),
                info: None,
                reachable: true,
                error: Some(
                    transport::check_status(&resp)
                        .err()
                        .map(|e| e.to_string())
                        .unwrap_or_else(|| format!("Docker daemon returned HTTP {}", resp.status)),
                ),
            },
        };
        if entry.reachable {
            let mut map = INFO_CACHE.lock().unwrap_or_else(|p| p.into_inner());
            map.retain(|_, v| v.fetched_at.elapsed() < INFO_CACHE_TTL * 4);
            map.insert(self.socket_path.clone(), entry.clone());
        }
        entry
    }

    /// Single-RTT probe combining reachability and `GET /info` JSON parsing.
    pub(crate) async fn probe_info(&self) -> InfoProbe {
        let cached = self.fetch_info_cached().await;
        if !cached.reachable {
            InfoProbe::Unreachable
        } else {
            InfoProbe::Reachable(cached.info.map(|v| (*v).clone()))
        }
    }

    /// Empty POST to a daemon control endpoint (e.g. `/kiri/wake`, `/kiri/stop`).
    pub async fn post_control(&self, path: &str) -> Result<u16> {
        let resp = self
            .request(
                Method::POST,
                path,
                None,
                false,
                transport::DEFAULT_TIMEOUT,
                4096,
            )
            .await?;
        transport::check_status(&resp)?;
        invalidate_info_cache(&self.socket_path);
        Ok(resp.status)
    }

    /// Probe daemon health + metadata (`GET /containers/status`).
    pub async fn status(
        &self,
        context_name: &str,
        fallback_engine: EngineKind,
        cli_path: Option<PathBuf>,
    ) -> ContainersStatusResp {
        let socket_str = self.socket_path.to_string_lossy().into_owned();
        let cli_available = cli_path.is_some();
        let cli_path_str = cli_path.map(|p| p.to_string_lossy().into_owned());

        let ver_path = format!("{API_PREFIX}/version");
        let (info_probe, ver_res): (CachedInfoProbe, Result<Value>) = tokio::join!(
            self.fetch_info_cached(),
            self.get_json(&ver_path, true, transport::PROBE_TIMEOUT),
        );

        let info = match info_probe.info {
            Some(v) => v,
            None => {
                let err_msg = info_probe.error.unwrap_or_else(|| {
                    Error::Upstream(format!("Docker daemon unreachable at {socket_str}"))
                        .to_string()
                });
                return parse::offline_status(
                    context_name,
                    socket_str,
                    fallback_engine,
                    cli_available,
                    cli_path_str,
                    err_msg,
                );
            }
        };
        let ver = ver_res.unwrap_or(Value::Null);

        let os = parse::str_field(&info, "OperatingSystem");
        let engine_kind = {
            let detected = classify_engine(context_name, &self.socket_path, os.as_deref());
            if detected == EngineKind::Unknown {
                fallback_engine
            } else {
                detected
            }
        };

        let vm = parse::extract_vm_resources(&info);

        ContainersStatusResp {
            available: true,
            target: self.engine_target(context_name, &info),
            host_cpus: std::thread::available_parallelism().ok().map(usize::from),
            host_memory_bytes: diagnostics::host_memory().await,
            error: None,
            active_context: context_name.to_string(),
            socket_path: socket_str,
            engine_kind,
            engine_version: parse::str_field(&ver, "Version")
                .or_else(|| parse::str_field(&info, "ServerVersion")),
            api_version: parse::str_field(&ver, "ApiVersion"),
            os,
            arch: parse::str_field(&info, "Architecture")
                .or_else(|| parse::str_field(&ver, "Arch")),
            containers_running: parse::u64_field(&info, "ContainersRunning"),
            containers_paused: parse::u64_field(&info, "ContainersPaused"),
            containers_stopped: parse::u64_field(&info, "ContainersStopped"),
            images_count: parse::u64_field(&info, "Images"),
            mem_total_bytes: info.get("MemTotal").and_then(|v| v.as_u64()),
            ncpu: info
                .get("NCPU")
                .and_then(|v| v.as_u64())
                .and_then(|n| u32::try_from(n).ok()),
            docker_cli_available: cli_available,
            docker_cli_path: cli_path_str,
            vm,
        }
    }
}
