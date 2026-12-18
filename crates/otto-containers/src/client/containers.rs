//! Container lifecycle, Compose stack actions, logs, stats, and create validation.

use std::net::IpAddr;
use std::str::FromStr;
use std::time::Duration;

use futures_util::stream::{self, StreamExt};
use hyper::Method;
use otto_core::{Error, Result};
use serde_json::{json, Value};

use crate::types::{
    ContainerActionResp, ContainerDetail, ContainerLogsResp, ContainerStatsResp,
    ContainersListResp, PullImageReq, RunContainerReq, RunContainerResp, StackActionFailure,
    StackActionResp,
};

use super::logs::TailLogCollector;
use super::parse::{
    build_compose_stacks, decode_containers_array, parse_container_detail, parse_container_stats,
    short_id, str_field,
};
use super::resources::invalidate_usage_cache;
use super::transport::{
    check_status, encode_query_component, DEFAULT_TIMEOUT, MAX_JSON_BODY, MAX_LOGS_BODY,
    MAX_LOGS_SCAN_BYTES,
};
use super::{invalidate_info_cache, DockerClient, API_PREFIX};

const MAX_PORTS: usize = 64;
const MAX_VOLUMES: usize = 64;
const MAX_VOLUME_LEN: usize = 4096;
const MAX_ENV: usize = 256;
const MAX_ENV_LEN: usize = 8192;
const MAX_CMD_ARGS: usize = 128;
const MAX_CMD_ARG_LEN: usize = 8192;
const MAX_WORKDIR_LEN: usize = 4096;
const STACK_ACTION_CONCURRENCY: usize = 8;

impl DockerClient {
    /// List containers + compose project summaries (`GET /containers`).
    pub async fn list_containers(&self, all: bool) -> Result<ContainersListResp> {
        let path = format!(
            "{API_PREFIX}/containers/json?all={}",
            if all { "true" } else { "false" }
        );
        let resp = self
            .request(
                Method::GET,
                &path,
                None,
                true,
                DEFAULT_TIMEOUT,
                MAX_JSON_BODY,
            )
            .await?;
        check_status(&resp)?;
        let (mut containers, truncated) = decode_containers_array(&resp.body, resp.truncated)?;
        // Running first, then newest created first.
        containers.sort_by(|a, b| {
            let a_run = a.state == "running";
            let b_run = b.state == "running";
            b_run
                .cmp(&a_run)
                .then_with(|| b.created.cmp(&a.created))
                .then_with(|| a.name.cmp(&b.name))
        });

        let stacks = build_compose_stacks(&containers);
        Ok(ContainersListResp {
            containers,
            stacks,
            truncated,
        })
    }

    /// Inspect one container (`GET /containers/{id}`).
    pub async fn inspect_container(
        &self,
        id: &str,
        reveal_secrets: bool,
    ) -> Result<ContainerDetail> {
        self.inspect_container_with_secret_key(id, reveal_secrets, None)
            .await
    }

    /// Inspect one container, revealing either all secret env values (`reveal_all`)
    /// or only a single requested secret key (`reveal_key`).
    pub async fn inspect_container_with_secret_key(
        &self,
        id: &str,
        reveal_all: bool,
        reveal_key: Option<&str>,
    ) -> Result<ContainerDetail> {
        validate_id("container id", id)?;
        let path = format!(
            "{API_PREFIX}/containers/{}/json",
            encode_query_component(id)
        );
        let v: Value = self.get_json(&path, true, DEFAULT_TIMEOUT).await?;
        Ok(parse_container_detail(&v, reveal_all, reveal_key))
    }

    /// Create and start a container (`POST /containers/run`).
    pub async fn run_container(&self, req: &RunContainerReq) -> Result<RunContainerResp> {
        let image = req.image.trim();
        validate_image_ref(image)?;
        if let Some(name) = req.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            validate_container_name(name)?;
        }

        let payload = build_create_payload(req)?;
        let create_path = match req.name.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(name) => format!(
                "{API_PREFIX}/containers/create?name={}",
                encode_query_component(name)
            ),
            None => format!("{API_PREFIX}/containers/create"),
        };

        let body_bytes = serde_json::to_vec(&payload)?;
        let mut resp = self
            .request(
                Method::POST,
                &create_path,
                Some(body_bytes.clone()),
                false,
                DEFAULT_TIMEOUT,
                MAX_JSON_BODY,
            )
            .await?;

        if resp.status == 404 && req.pull_if_missing {
            let _ = self
                .pull_image(&PullImageReq {
                    reference: image.to_string(),
                    platform: None,
                })
                .await?;
            resp = self
                .request(
                    Method::POST,
                    &create_path,
                    Some(body_bytes),
                    false,
                    DEFAULT_TIMEOUT,
                    MAX_JSON_BODY,
                )
                .await?;
        }
        check_status(&resp)?;

        let created: Value = serde_json::from_slice(&resp.body)
            .map_err(|e| Error::Upstream(format!("parse create response: {e}")))?;
        let id = str_field(&created, "Id")
            .ok_or_else(|| Error::Upstream("Docker create response missing Id".into()))?;
        let warnings = created
            .get("Warnings")
            .and_then(|w| w.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|v| v.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();

        let start_path = format!(
            "{API_PREFIX}/containers/{}/start",
            encode_query_component(&id)
        );
        let start_result = async {
            let start_resp = self
                .request(
                    Method::POST,
                    &start_path,
                    None,
                    false,
                    DEFAULT_TIMEOUT,
                    MAX_JSON_BODY,
                )
                .await?;
            check_status(&start_resp)
        }
        .await;
        if let Err(start_err) = start_result {
            // Roll back the newly created, unstarted container so retrying with
            // fixed settings (e.g. a different host port) doesn't hit a name
            // conflict (UX #85). Keep volumes (`v=false`).
            if let Err(rm_err) = self.remove_container(&id, true, false).await {
                tracing::warn!(
                    container_id = %id,
                    error = %rm_err,
                    "failed to clean up unstarted container after start failure"
                );
            }
            return Err(start_err);
        }

        invalidate_usage_cache(&self.socket_path);
        invalidate_info_cache(&self.socket_path);
        Ok(RunContainerResp {
            short_id: short_id(&id),
            id,
            warnings,
        })
    }

    /// Execute a lifecycle POST action (`start`, `stop`, `restart`, `pause`, `unpause`, `kill`).
    pub async fn container_action(
        &self,
        id: &str,
        action: &str,
        query: Option<&str>,
    ) -> Result<ContainerActionResp> {
        validate_id("container id", id)?;
        let mut path = format!(
            "{API_PREFIX}/containers/{}/{action}",
            encode_query_component(id)
        );
        if let Some(q) = query.filter(|q| !q.is_empty()) {
            path.push('?');
            path.push_str(q);
        }
        let req_timeout = action_request_timeout(action, query);
        let resp = match self
            .request(Method::POST, &path, None, false, req_timeout, MAX_JSON_BODY)
            .await
        {
            Ok(resp) => resp,
            Err(err)
                if is_timeout_error(&err) && matches!(action, "stop" | "start" | "restart") =>
            {
                invalidate_info_cache(&self.socket_path);
                if let Ok(detail) = self.inspect_container(id, false).await {
                    if action == "stop" && !detail.running {
                        return Ok(ContainerActionResp {
                            ok: true,
                            id: id.to_string(),
                            action: action.to_string(),
                            message: Some(
                                "container stopped (confirmed after request timeout)".into(),
                            ),
                        });
                    }
                    if action == "start" && detail.running {
                        return Ok(ContainerActionResp {
                            ok: true,
                            id: id.to_string(),
                            action: action.to_string(),
                            message: Some(
                                "container running (confirmed after request timeout)".into(),
                            ),
                        });
                    }
                    return Err(Error::Upstream(format!(
                        "Docker `{action}` timed out after {}s; container is currently {}",
                        req_timeout.as_secs(),
                        detail.state
                    )));
                }
                return Err(err);
            }
            Err(err) => return Err(err),
        };
        // Docker returns 304 Not Modified when starting an already-running or
        // stopping an already-stopped container; treat that as idempotent OK.
        if resp.status == 304 {
            invalidate_info_cache(&self.socket_path);
            return Ok(ContainerActionResp {
                ok: true,
                id: id.to_string(),
                action: action.to_string(),
                message: Some("no state change needed".into()),
            });
        }
        check_status(&resp)?;
        invalidate_info_cache(&self.socket_path);
        Ok(ContainerActionResp {
            ok: true,
            id: id.to_string(),
            action: action.to_string(),
            message: None,
        })
    }

    /// Remove a container (`DELETE /containers/{id}`).
    pub async fn remove_container(
        &self,
        id: &str,
        force: bool,
        remove_volumes: bool,
    ) -> Result<ContainerActionResp> {
        validate_id("container id", id)?;
        let path = format!(
            "{API_PREFIX}/containers/{}?force={}&v={}",
            encode_query_component(id),
            force,
            remove_volumes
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
        invalidate_usage_cache(&self.socket_path);
        invalidate_info_cache(&self.socket_path);
        Ok(ContainerActionResp {
            ok: true,
            id: id.to_string(),
            action: "remove".into(),
            message: None,
        })
    }

    /// Batch start/stop/restart all containers belonging to a Compose project
    /// concurrently with bounded parallelism.
    pub async fn stack_action(&self, project: &str, action: &str) -> Result<StackActionResp> {
        #[derive(serde::Deserialize)]
        struct StackContainerRow {
            #[serde(rename = "Id", default)]
            id: String,
            #[serde(rename = "Names", default)]
            names: Vec<String>,
            #[serde(rename = "Labels", default)]
            labels: std::collections::HashMap<String, String>,
        }

        let project_trimmed = project.trim();
        if project_trimmed.is_empty() {
            return Err(Error::Invalid("project name cannot be empty".into()));
        }
        #[derive(serde::Serialize)]
        struct LabelFilter {
            label: [String; 1],
        }
        let filter_json = serde_json::to_string(&LabelFilter {
            label: [format!("com.docker.compose.project={project_trimmed}")],
        })?;
        let path = format!(
            "{API_PREFIX}/containers/json?all=true&filters={}",
            encode_query_component(&filter_json)
        );
        let raw: Vec<StackContainerRow> = self.get_json(&path, false, DEFAULT_TIMEOUT).await?;
        let targets: Vec<(String, String)> = raw
            .into_iter()
            .filter(|c| {
                c.labels
                    .get("com.docker.compose.project")
                    .map(String::as_str)
                    == Some(project_trimmed)
            })
            .map(|c| {
                let name = c
                    .names
                    .first()
                    .map(|s| s.trim_start_matches('/').to_string())
                    .filter(|s| !s.is_empty())
                    .unwrap_or_else(|| short_id(&c.id));
                (c.id, name)
            })
            .collect();
        if targets.is_empty() {
            return Err(Error::NotFound(format!(
                "no containers found for compose stack `{project_trimmed}`"
            )));
        }
        let query = if action == "stop" || action == "restart" {
            Some("t=10")
        } else {
            None
        };
        let outcomes: Vec<(String, String, Result<ContainerActionResp>)> = stream::iter(targets)
            .map(|(id, name)| async move {
                let res = self.container_action(&id, action, query).await;
                (id, name, res)
            })
            .buffer_unordered(STACK_ACTION_CONCURRENCY)
            .collect()
            .await;

        let mut succeeded = Vec::with_capacity(outcomes.len());
        let mut failed = Vec::new();
        for (id, name, res) in outcomes {
            match res {
                Ok(_) => succeeded.push(id),
                Err(err) => {
                    if matches!(err, Error::Internal(_)) {
                        tracing::error!(container_id = %id, action = %action, error = %err, "stack action internal error");
                    }
                    failed.push(StackActionFailure {
                        id,
                        name,
                        error: err.public_message(),
                    });
                }
            }
        }
        Ok(StackActionResp {
            project: project_trimmed.to_string(),
            action: action.to_string(),
            succeeded,
            failed,
        })
    }

    /// Fetch bounded container logs (`GET /containers/{id}/logs`).
    pub async fn container_logs(
        &self,
        id: &str,
        tail: u32,
        since: Option<i64>,
        timestamps: bool,
    ) -> Result<ContainerLogsResp> {
        validate_id("container id", id)?;
        let capped_tail = tail.clamp(1, 5000);
        // When polling incrementally with `since`, ask Docker for one extra line
        // so we can reliably detect whether a burst exceeded `capped_tail` (M07 / UX #87).
        let request_tail = if since.is_some() {
            capped_tail.saturating_add(1)
        } else {
            capped_tail
        };
        let mut path = format!(
            "{API_PREFIX}/containers/{}/logs?stdout=true&stderr=true&tail={request_tail}&timestamps={timestamps}",
            encode_query_component(id)
        );
        if let Some(ts) = since {
            if ts < 0 {
                return Err(Error::Invalid(format!(
                    "since timestamp must be non-negative, got {ts}"
                )));
            }
            use std::fmt::Write as _;
            let _ = write!(path, "&since={ts}");
        }
        let mut collector = TailLogCollector::new(timestamps, capped_tail as usize, MAX_LOGS_BODY);
        let eof_reached = self
            .stream_bytes(
                Method::GET,
                &path,
                true,
                DEFAULT_TIMEOUT,
                MAX_LOGS_SCAN_BYTES,
                |chunk| {
                    collector.push_chunk(chunk);
                    Ok(())
                },
            )
            .await?;
        let collected = collector.finish(eof_reached);
        Ok(ContainerLogsResp {
            container_id: id.to_string(),
            lines: collected.lines,
            truncated: collected.truncated,
            next_since: collected.next_since,
            boundary_unknown: collected.boundary_unknown,
        })
    }

    /// Fetch one-shot container CPU/mem/network/block I/O stats.
    pub async fn container_stats(&self, id: &str) -> Result<ContainerStatsResp> {
        validate_id("container id", id)?;
        let path = format!(
            "{API_PREFIX}/containers/{}/stats?stream=false",
            encode_query_component(id)
        );
        let v: Value = self.get_json(&path, true, DEFAULT_TIMEOUT).await?;
        Ok(parse_container_stats(id, &v))
    }
}

/// Derive a safe request deadline from the accepted Docker stop/restart grace period (`t=...`).
pub(super) fn action_request_timeout(action: &str, query: Option<&str>) -> Duration {
    let grace_secs = query
        .and_then(|q| {
            q.split('&')
                .find_map(|pair| pair.strip_prefix("t=").and_then(|v| v.parse::<u64>().ok()))
        })
        .map(|s| s.min(300));
    match (action, grace_secs) {
        ("stop", Some(g)) => Duration::from_secs(g.saturating_add(15)).max(DEFAULT_TIMEOUT),
        ("restart", Some(g)) => Duration::from_secs(g.saturating_add(30)).max(DEFAULT_TIMEOUT),
        ("stop", None) => Duration::from_secs(25),
        ("restart", None) => Duration::from_secs(40),
        _ => DEFAULT_TIMEOUT,
    }
}

fn is_timeout_error(err: &Error) -> bool {
    matches!(err, Error::Upstream(msg) if msg.contains("timed out"))
}

fn build_create_payload(req: &RunContainerReq) -> Result<Value> {
    if req.ports.len() > MAX_PORTS {
        return Err(Error::Invalid(format!(
            "too many port mappings (max {MAX_PORTS})"
        )));
    }
    if req.volumes.len() > MAX_VOLUMES {
        return Err(Error::Invalid(format!(
            "too many volume bindings (max {MAX_VOLUMES})"
        )));
    }
    if req.env.len() > MAX_ENV {
        return Err(Error::Invalid(format!(
            "too many environment variables (max {MAX_ENV})"
        )));
    }
    if req.cmd.len() > MAX_CMD_ARGS {
        return Err(Error::Invalid(format!(
            "too many command arguments (max {MAX_CMD_ARGS})"
        )));
    }

    let mut exposed_ports = serde_json::Map::new();
    let mut port_bindings = serde_json::Map::new();

    for p in &req.ports {
        if p.container_port == 0 {
            return Err(Error::Invalid("container_port must be >= 1".into()));
        }
        if p.host_port == Some(0) {
            return Err(Error::Invalid("host_port must be >= 1".into()));
        }
        let proto = p
            .protocol
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("tcp");
        if !matches!(proto, "tcp" | "udp" | "sctp") {
            return Err(Error::Invalid(format!("invalid port protocol: {proto}")));
        }
        let host_ip = match p
            .host_ip
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(raw_ip) => {
                IpAddr::from_str(raw_ip)
                    .map_err(|_| Error::Invalid(format!("invalid host_ip `{raw_ip}`")))?;
                raw_ip.to_string()
            }
            None => String::new(),
        };
        let key = format!("{}/{proto}", p.container_port);
        exposed_ports.insert(key.clone(), json!({}));
        let host_port = p.host_port.map(|n| n.to_string()).unwrap_or_default();
        port_bindings.insert(key, json!([{ "HostIp": host_ip, "HostPort": host_port }]));
    }

    for vol in &req.volumes {
        if vol.trim().is_empty()
            || vol.len() > MAX_VOLUME_LEN
            || vol.chars().any(|c| c.is_control())
        {
            return Err(Error::Invalid(
                "invalid volume binding (empty, too long, or contains control characters)".into(),
            ));
        }
    }
    for entry in &req.env {
        if entry.len() > MAX_ENV_LEN || entry.contains('\0') {
            return Err(Error::Invalid(
                "invalid env entry (too long or contains NUL byte)".into(),
            ));
        }
    }
    for arg in &req.cmd {
        if arg.len() > MAX_CMD_ARG_LEN || arg.contains('\0') {
            return Err(Error::Invalid(
                "invalid cmd argument (too long or contains NUL byte)".into(),
            ));
        }
    }

    let mut host_config = serde_json::Map::new();
    if !port_bindings.is_empty() {
        host_config.insert("PortBindings".into(), Value::Object(port_bindings));
    }
    if !req.volumes.is_empty() {
        host_config.insert("Binds".into(), json!(req.volumes));
    }
    if req.auto_remove {
        host_config.insert("AutoRemove".into(), json!(true));
    }
    if let Some(policy) = req
        .restart_policy
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != "no")
    {
        if !matches!(policy, "always" | "unless-stopped" | "on-failure") {
            return Err(Error::Invalid(format!("invalid restart_policy `{policy}`")));
        }
        host_config.insert("RestartPolicy".into(), json!({ "Name": policy }));
    }

    let mut body = serde_json::Map::new();
    body.insert("Image".into(), json!(req.image.trim()));
    if !req.cmd.is_empty() {
        body.insert("Cmd".into(), json!(req.cmd));
    }
    if !req.env.is_empty() {
        body.insert("Env".into(), json!(req.env));
    }
    if let Some(wd) = req
        .working_dir
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if !wd.starts_with('/') || wd.len() > MAX_WORKDIR_LEN || wd.chars().any(|c| c.is_control())
        {
            return Err(Error::Invalid(format!(
                "working_dir must be a control-character-free absolute path: `{wd}`"
            )));
        }
        body.insert("WorkingDir".into(), json!(wd));
    }
    if !exposed_ports.is_empty() {
        body.insert("ExposedPorts".into(), Value::Object(exposed_ports));
    }
    body.insert("HostConfig".into(), Value::Object(host_config));
    Ok(Value::Object(body))
}

/// Validate a container/image/network/volume identifier before embedding it in a
/// Docker API path or CLI argv.
pub fn validate_id(label: &str, value: &str) -> Result<()> {
    let s = value.trim();
    if s.is_empty() || s.len() > 256 {
        return Err(Error::Invalid(format!("{label} is empty or too long")));
    }
    if s.starts_with('-') || s.contains('/') || s.contains('\\') || s.contains("..") {
        return Err(Error::Invalid(format!("invalid {label}: `{s}`")));
    }
    if !s
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':'))
    {
        return Err(Error::Invalid(format!(
            "{label} contains disallowed characters"
        )));
    }
    Ok(())
}

/// Validate a container name (`[a-zA-Z0-9][a-zA-Z0-9_.-]*`).
pub fn validate_container_name(name: &str) -> Result<()> {
    if name.is_empty() || name.len() > 128 {
        return Err(Error::Invalid("container name is empty or too long".into()));
    }
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return Err(Error::Invalid("container name is empty or too long".into()));
    };
    if !first.is_ascii_alphanumeric() {
        return Err(Error::Invalid(
            "container name must start with an alphanumeric character".into(),
        ));
    }
    if !chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-')) {
        return Err(Error::Invalid(
            "container name may only contain letters, digits, `_`, `.`, or `-`".into(),
        ));
    }
    Ok(())
}

/// Validate an image reference (`registry/repo:tag` or `@sha256:...`).
pub fn validate_image_ref(reference: &str) -> Result<()> {
    let s = reference.trim();
    if s.is_empty() || s.len() > 512 {
        return Err(Error::Invalid(
            "image reference is empty or too long".into(),
        ));
    }
    if s.starts_with('-')
        || s.starts_with('/')
        || s.ends_with('/')
        || s.contains("..")
        || s.contains('\\')
        || s.contains('?')
        || s.contains('#')
        || s.chars().any(|c| c.is_whitespace() || c.is_control())
        || s.split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(Error::Invalid(format!("invalid image reference: `{s}`")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::UnixListener;

    use super::*;

    async fn spawn_mock_docker<F>(
        handler: F,
    ) -> (tempfile::TempDir, DockerClient, tokio::task::JoinHandle<()>)
    where
        F: Fn(&str, &str) -> (u16, Vec<u8>) + Send + Sync + 'static,
    {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("docker.sock");
        let listener = UnixListener::bind(&sock).unwrap();
        let handler = Arc::new(handler);
        let task = tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let h = handler.clone();
                tokio::spawn(async move {
                    let mut buf = [0u8; 8192];
                    let n = stream.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let mut parts = req.lines().next().unwrap_or("").split_whitespace();
                    let method = parts.next().unwrap_or("");
                    let path = parts.next().unwrap_or("");
                    let (status, body) = h(method, path);
                    let reason = match status {
                        200 => "OK",
                        201 => "Created",
                        204 => "No Content",
                        500 => "Internal Server Error",
                        _ => "Error",
                    };
                    let head = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body.len()
                    );
                    let _ = stream.write_all(head.as_bytes()).await;
                    let _ = stream.write_all(&body).await;
                });
            }
        });
        (dir, DockerClient::new(sock), task)
    }

    #[tokio::test]
    async fn run_container_cleans_up_unstarted_container_when_start_fails() {
        let seen = Arc::new(Mutex::new(Vec::<String>::new()));
        let seen_srv = seen.clone();
        let (_dir, client, task) = spawn_mock_docker(move |method, path| {
            seen_srv.lock().unwrap().push(format!("{method} {path}"));
            if method == "POST" && path.contains("/containers/create") {
                (
                    201,
                    br#"{"Id":"deadbeef1234567890","Warnings":[]}"#.to_vec(),
                )
            } else if method == "POST" && path.contains("/containers/deadbeef1234567890/start") {
                (
                    500,
                    br#"{"message":"Bind for 0.0.0.0:8080 failed: port is already allocated"}"#
                        .to_vec(),
                )
            } else if method == "DELETE" && path.contains("/containers/deadbeef1234567890") {
                (204, Vec::new())
            } else {
                (404, Vec::new())
            }
        })
        .await;

        let req = RunContainerReq {
            image: "nginx:alpine".into(),
            name: Some("web".into()),
            cmd: Vec::new(),
            env: Vec::new(),
            ports: Vec::new(),
            volumes: Vec::new(),
            working_dir: None,
            restart_policy: None,
            auto_remove: false,
            pull_if_missing: false,
        };
        let err = client.run_container(&req).await.unwrap_err();
        assert!(
            err.to_string().contains("port is already allocated"),
            "{err}"
        );

        let calls = seen.lock().unwrap().clone();
        assert!(
            calls
                .iter()
                .any(|c| c == "DELETE /v1.47/containers/deadbeef1234567890?force=true&v=false"),
            "expected cleanup DELETE after failed start, got: {calls:?}"
        );
        task.abort();
    }

    #[tokio::test]
    async fn container_logs_with_since_detects_burst_truncation() {
        let seen_path = Arc::new(Mutex::new(String::new()));
        let seen_srv = seen_path.clone();
        let (_dir, client, task) = spawn_mock_docker(move |_, path| {
            *seen_srv.lock().unwrap() = path.to_string();
            // Return 3 lines when tail=2 (+1 probe) was requested.
            let body = concat!(
                "2026-01-01T00:00:01.000000000Z line-1\n",
                "2026-01-01T00:00:02.000000000Z line-2\n",
                "2026-01-01T00:00:03.000000000Z line-3\n"
            );
            (200, body.as_bytes().to_vec())
        })
        .await;

        let resp = client
            .container_logs("c123", 2, Some(1_767_225_600), true)
            .await
            .unwrap();
        assert!(seen_path.lock().unwrap().contains("tail=3"));
        assert!(seen_path.lock().unwrap().contains("since=1767225600"));
        assert!(resp.truncated, "burst > tail must flag truncated");
        assert_eq!(resp.lines.len(), 2);
        assert_eq!(resp.lines[0].text, "line-2");
        assert_eq!(resp.lines[1].text, "line-3");
        task.abort();
    }

    #[test]
    fn validate_image_ref_rejects_path_traversal_and_query_delimiters() {
        for bad in [
            "a/../../containers/abc",
            "../info",
            "nginx?force=1",
            "nginx#frag",
            "a\\b",
            "/nginx",
            "nginx/",
            "a//b",
            "a/./b",
        ] {
            assert!(
                matches!(validate_image_ref(bad), Err(Error::Invalid(_))),
                "{bad:?} must be rejected"
            );
        }
        assert!(validate_image_ref("ghcr.io/org/app:1.2@sha256:deadbeef").is_ok());
        assert!(validate_image_ref("nginx:alpine").is_ok());
    }
}
