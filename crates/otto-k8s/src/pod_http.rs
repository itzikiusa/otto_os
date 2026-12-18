//! Pod HTTP actions (K-3) — `POST /k8s/clusters/{id}/pod-http`: send one HTTP
//! request to a pod's container port (e.g. Spring Boot actuator
//! `POST /actuator/loggers/<logger>`), or fan it out to every pod of a
//! workload with one result per pod.
//!
//! Transport, cheapest first:
//! * **proxy** — the API server's `pods/{pod}:{port}/proxy{path}` through a
//!   pooled long-lived `kubectl proxy` per cluster (the monitor's gateway,
//!   started here with `allow_mutating` so POST/PUT/PATCH/DELETE pass; still
//!   pod-proxy paths only, still a private Unix socket). Needs `pods/proxy`.
//! * **port_forward** — when the proxy cannot start, fails at transport level
//!   or the API server refuses `pods/proxy` (RBAC): `kubectl port-forward
//!   pod/<pod> 0:<port>` + a plain loopback request. Needs `pods/portforward`.
//!
//! Guard rails: the path must be a plain absolute path (no `..`, no scheme, no
//! whitespace, no unfilled `{{template}}`), at most [`MAX_PODS`] pods, bodies
//! capped at [`MAX_BODY`], credentials headers redacted in what we return, and
//! a mutating method on a prod cluster needs `confirm_name == target name`
//! (checked by the route, see [`needs_confirm`]).

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use axum::body::Bytes;
use base64::engine::general_purpose::STANDARD as B64;
use base64::Engine as _;
use futures_util::StreamExt;
use otto_core::domain::Environment;
use otto_core::keyed_lock::KeyedLocks;
use otto_core::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::cli::Kubectl;
use crate::monitor::gateway::KubeProxy;
use crate::monitor::scrape::{spawn_forward, ScrapeTarget};
use crate::resources::Kind;

/// Response body cap per pod (the rest is cut, `truncated: true`).
pub const MAX_BODY: usize = 256 * 1024;
/// Request body cap.
pub const MAX_REQUEST_BODY: usize = 1024 * 1024;
/// Pods one workload run may fan out to.
pub const MAX_PODS: usize = 50;
pub const DEFAULT_TIMEOUT_MS: u64 = 10_000;
pub const MAX_TIMEOUT_MS: u64 = 30_000;
pub const DEFAULT_CONCURRENCY: usize = 4;
pub const MAX_CONCURRENCY: usize = 8;
const MAX_HEADERS: usize = 32;
/// A pooled mutating proxy idle this long is stopped on the next run.
const GATEWAY_IDLE: Duration = Duration::from_secs(600);

/// `POST …/pod-http` body.
#[derive(Debug, Clone, Deserialize)]
pub struct PodHttpReq {
    pub namespace: String,
    #[serde(default)]
    pub pod: Option<String>,
    #[serde(default)]
    pub workload: Option<WorkloadRef>,
    pub port: u32,
    pub method: String,
    pub path: String,
    #[serde(default)]
    pub headers: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub timeout_ms: Option<u64>,
    #[serde(default)]
    pub max_concurrency: Option<usize>,
    #[serde(default)]
    pub confirm_name: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize, PartialEq, Eq)]
pub struct WorkloadRef {
    pub kind: String,
    pub name: String,
}

/// One pod's outcome.
#[derive(Debug, Clone, Serialize)]
pub struct PodHttpResult {
    pub pod: String,
    pub status: Option<u16>,
    pub duration_ms: u64,
    pub headers: BTreeMap<String, String>,
    pub body: String,
    pub body_base64: bool,
    pub truncated: bool,
    pub error: Option<String>,
    pub via: &'static str,
}

#[derive(Debug, Clone, Serialize)]
pub struct PodHttpResp {
    pub results: Vec<PodHttpResult>,
    pub target_name: String,
    pub mutating: bool,
}

/// What a validated request targets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Pod(String),
    Workload(Kind, String),
}

/// A request that passed [`validate`].
#[derive(Debug, Clone)]
pub struct Validated {
    pub namespace: String,
    pub target: Target,
    pub port: u16,
    pub method: hyper::Method,
    pub path: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Bytes>,
    pub timeout: Duration,
    pub concurrency: usize,
}

impl Validated {
    pub fn mutating(&self) -> bool {
        self.method != hyper::Method::GET
    }

    /// Pod name, or workload name — what `confirm_name` must equal.
    pub fn target_name(&self) -> &str {
        match &self.target {
            Target::Pod(n) | Target::Workload(_, n) => n,
        }
    }
}

/// `GET|POST|PUT|PATCH|DELETE` (case-insensitive) → method.
pub fn parse_method(m: &str) -> Result<hyper::Method> {
    let trimmed = m.trim();
    if trimmed.eq_ignore_ascii_case("GET") {
        Ok(hyper::Method::GET)
    } else if trimmed.eq_ignore_ascii_case("POST") {
        Ok(hyper::Method::POST)
    } else if trimmed.eq_ignore_ascii_case("PUT") {
        Ok(hyper::Method::PUT)
    } else if trimmed.eq_ignore_ascii_case("PATCH") {
        Ok(hyper::Method::PATCH)
    } else if trimmed.eq_ignore_ascii_case("DELETE") {
        Ok(hyper::Method::DELETE)
    } else {
        Err(Error::Invalid(
            "method must be GET, POST, PUT, PATCH or DELETE".into(),
        ))
    }
}

/// A plain absolute request path (+ optional query): starts with `/`, no
/// `..` segment, no scheme, no whitespace/control chars, no `#`, no unfilled
/// `{{template}}` variable.
pub fn validate_path(p: &str) -> Result<()> {
    let bad = |why: &str| Err(Error::Invalid(format!("invalid path: {why}")));
    if !p.starts_with('/') {
        return bad("must start with /");
    }
    if p.len() > 2048 {
        return bad("too long");
    }
    if p.contains("://") || p.starts_with("//") {
        return bad("must not carry a scheme or host");
    }
    if p.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return bad("must not contain whitespace or control characters");
    }
    if p.contains('#') {
        return bad("must not contain a fragment");
    }
    if p.contains("{{") || p.contains("}}") {
        return bad("fill in the template variables first");
    }
    let path_only = p.split('?').next().unwrap_or(p);
    let path_lower = path_only.to_ascii_lowercase();
    if path_only.split('/').any(|seg| seg == "..")
        || path_only.contains('\\')
        || path_lower.contains("%2e")
        || path_lower.contains("%2f")
        || path_lower.contains("%5c")
        || path_lower.contains("%25")
    {
        return bad("must not contain .., backslashes, or encoded path separators/dots");
    }
    Ok(())
}

/// RFC 7230 token header name, sane value, and no hop-by-hop / host headers.
pub fn validate_headers(h: &BTreeMap<String, String>) -> Result<Vec<(String, String)>> {
    if h.len() > MAX_HEADERS {
        return Err(Error::Invalid(format!("at most {MAX_HEADERS} headers")));
    }
    let mut out = Vec::new();
    for (k, v) in h {
        let k = k.trim();
        let token = !k.is_empty()
            && k.len() <= 128
            && k.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b));
        if !token {
            return Err(Error::Invalid(format!("invalid header name '{k}'")));
        }
        if k.eq_ignore_ascii_case("host")
            || k.eq_ignore_ascii_case("content-length")
            || k.eq_ignore_ascii_case("transfer-encoding")
            || k.eq_ignore_ascii_case("connection")
            || k.eq_ignore_ascii_case("upgrade")
            || k.eq_ignore_ascii_case("te")
        {
            return Err(Error::Invalid(format!("header '{k}' cannot be set")));
        }
        if v.len() > 8192 || v.chars().any(|c| c == '\r' || c == '\n' || c == '\0') {
            return Err(Error::Invalid(format!("invalid value for header '{k}'")));
        }
        out.push((k.to_string(), v.clone()));
    }
    Ok(out)
}

/// DNS-1123 subdomain (pod / workload names).
fn valid_object_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 253
        && n.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.')
        && !n.starts_with(['-', '.'])
        && !n.ends_with(['-', '.'])
}

/// Workload kinds a run (or a saved action) can target.
pub fn workload_kind(kind: &str) -> Result<Kind> {
    match Kind::parse(kind) {
        Some(
            k @ (Kind::Deployments
            | Kind::Statefulsets
            | Kind::Daemonsets
            | Kind::Replicasets
            | Kind::Jobs
            | Kind::Rollouts),
        ) => Ok(k),
        _ => Err(Error::Invalid(
            "workload kind must be deployment, rollout, statefulset, daemonset, replicaset or job"
                .into(),
        )),
    }
}

/// Validate and normalise a request (pure).
pub fn validate(req: &PodHttpReq) -> Result<Validated> {
    let namespace = req.namespace.trim().to_string();
    if crate::access::namespace(Some(namespace.as_str()))?.is_none() {
        return Err(Error::Invalid("namespace is required".into()));
    }
    let target = match (&req.pod, &req.workload) {
        (Some(p), None) => {
            let p = p.trim();
            if !valid_object_name(p) {
                return Err(Error::Invalid("invalid pod name".into()));
            }
            Target::Pod(p.to_string())
        }
        (None, Some(w)) => {
            let kind = workload_kind(&w.kind)?;
            let n = w.name.trim();
            if !valid_object_name(n) {
                return Err(Error::Invalid("invalid workload name".into()));
            }
            Target::Workload(kind, n.to_string())
        }
        _ => return Err(Error::Invalid("set exactly one of pod or workload".into())),
    };
    let port = u16::try_from(req.port)
        .ok()
        .filter(|p| *p > 0)
        .ok_or_else(|| Error::Invalid("port must be 1-65535".into()))?;
    let method = parse_method(&req.method)?;
    let path = req.path.trim().to_string();
    validate_path(&path)?;
    let headers = validate_headers(&req.headers.clone().unwrap_or_default())?;
    let body = match &req.body {
        Some(b) if b.len() > MAX_REQUEST_BODY => {
            return Err(Error::PayloadTooLarge("request body over 1 MiB".into()))
        }
        Some(b) if method == hyper::Method::GET && !b.is_empty() => {
            return Err(Error::Invalid("a GET request has no body".into()))
        }
        Some(b) if !b.is_empty() => Some(Bytes::copy_from_slice(b.as_bytes())),
        _ => None,
    };
    Ok(Validated {
        namespace,
        target,
        port,
        method,
        path,
        headers,
        body,
        timeout: Duration::from_millis(
            req.timeout_ms
                .unwrap_or(DEFAULT_TIMEOUT_MS)
                .clamp(500, MAX_TIMEOUT_MS),
        ),
        concurrency: req
            .max_concurrency
            .unwrap_or(DEFAULT_CONCURRENCY)
            .clamp(1, MAX_CONCURRENCY),
    })
}

/// Prod guard: a mutating call on a prod cluster needs the typed target name.
pub fn needs_confirm(
    env: Environment,
    mutating: bool,
    confirm_name: Option<&str>,
    target_name: &str,
) -> bool {
    env == Environment::Prod && mutating && confirm_name.map(str::trim) != Some(target_name)
}

/// The refusal for a pod-HTTP / action confirm an agent credential asserted.
pub const AGENT_CONFIRM_REFUSED: &str =
    "an agent session's credential cannot confirm a change to a cluster — a person signed in \
     to Otto must run it, or approve the agent's tool call";

/// `confirm_name` is a body field the client asserts: an agent session's own
/// credential cannot give a person's confirmation (S6-304, the rule Athena's
/// prod DDL guard applies). A person's request — or a governed tool call a
/// person approved, which replays as that person — may carry one.
pub fn refuse_agent_confirm(confirm_name: Option<&str>) -> Result<()> {
    if confirm_name.is_some_and(|c| !c.trim().is_empty()) && otto_core::auth::request_is_agent() {
        return Err(Error::Forbidden(AGENT_CONFIRM_REFUSED.into()));
    }
    Ok(())
}

/// Actuator-style endpoints whose GET returns secrets: resolved properties
/// (`env`, `configprops`), a heap dump holding every in-memory credential, and
/// Jolokia (JMX reads/writes). Matched as a path segment so a custom
/// management base path (`/manage/env`, `/management/heapdump`, Boot 1's
/// root `/env`) is covered too.
const SENSITIVE_SEGMENTS: &[&str] = &["env", "heapdump", "configprops", "jolokia"];

/// Whether a pod-HTTP path reads a secret-bearing endpoint (case-insensitive,
/// `%xx`-decoded, `;matrix` params and a `.json` suffix ignored). Such a GET
/// needs the same `exec` grant as a mutating call, not `workloads_view`.
pub fn is_sensitive_path(path: &str) -> bool {
    let path_only = path.split('?').next().unwrap_or(path);
    let decoded = percent_decode_lossy(path_only).to_ascii_lowercase();
    decoded.split('/').any(|seg| {
        let seg = seg.split(';').next().unwrap_or(seg);
        let stem = seg.split('.').next().unwrap_or(seg);
        SENSITIVE_SEGMENTS.contains(&stem)
    })
}

/// `%xx` → byte (invalid escapes kept verbatim), for the classifier only.
fn percent_decode_lossy(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = std::str::from_utf8(&b[i + 1..i + 3]).ok();
            if let Some(v) = hex.and_then(|h| u8::from_str_radix(h, 16).ok()) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Headers whose values never leave the daemon (responses + audit).
pub fn is_secret_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("authorization")
        || name.eq_ignore_ascii_case("proxy-authorization")
        || name.eq_ignore_ascii_case("cookie")
        || name.eq_ignore_ascii_case("set-cookie")
        || name.eq_ignore_ascii_case("x-api-key")
}

/// Copy of `h` with credential headers replaced by `[redacted]`.
pub fn redact_headers<'a>(
    h: impl IntoIterator<Item = (&'a String, &'a String)>,
) -> BTreeMap<String, String> {
    h.into_iter()
        .map(|(k, v)| {
            let v = if is_secret_header(k) {
                "[redacted]".to_string()
            } else {
                v.clone()
            };
            (k.clone(), v)
        })
        .collect()
}

/// Body bytes → `(text, is_base64, truncated)`, capped at [`MAX_BODY`].
pub fn encode_body(mut bytes: Vec<u8>, already_truncated: bool) -> (String, bool, bool) {
    let mut truncated = already_truncated;
    if bytes.len() > MAX_BODY {
        bytes.truncate(MAX_BODY);
        truncated = true;
    }
    match String::from_utf8(bytes) {
        Ok(s) => (s, false, truncated),
        Err(e) => {
            let bytes = e.into_bytes();
            // A cut in the middle of a UTF-8 scalar is still text.
            if truncated {
                if let Err(err) = std::str::from_utf8(&bytes) {
                    if err.error_len().is_none() {
                        let ok = err.valid_up_to();
                        return (
                            String::from_utf8_lossy(&bytes[..ok]).into_owned(),
                            false,
                            true,
                        );
                    }
                }
            }
            (B64.encode(&bytes), true, truncated)
        }
    }
}

/// Hex sha256 of the request body (audited instead of the body).
pub fn body_sha256(body: Option<&[u8]>) -> Option<String> {
    body.map(|b| hex::encode(Sha256::digest(b)))
}

/// The pods behind a target: the named pod, or the workload's running pods
/// (label selector from `spec.selector` or Rollout `status.selector`), verified
/// against controller UID ownership (`Pod → ReplicaSet → Deployment/Rollout`)
/// when targeting a Deployment or Argo Rollout so co-existing migration
/// workloads with identical labels never cross-target, and blue/green Rollout
/// preview pods are included. Other workload kinds must be the pod controller.
pub async fn resolve_pods(k: &Kubectl, ns: &str, target: &Target) -> Result<Vec<String>> {
    let (kind, name) = match target {
        Target::Pod(p) => return Ok(vec![p.clone()]),
        Target::Workload(kind, name) => (*kind, name),
    };
    let object = format!("{}/{}", kind.kubectl_resource(), name);
    let item = k
        .json(["get", object.as_str(), "-n", ns, "-o", "json"])
        .await?;
    let selector = crate::resources::WorkloadSelector::from_workload(&item, kind == Kind::Rollouts)
        .ok_or_else(|| Error::Invalid(format!("{} {name} has no label selector", kind.as_str())))?;
    // The fallback selector may omit the active hash. Exact ownership
    // below still restricts the results to this workload.
    let uses_rs_ownership = matches!(kind, Kind::Deployments | Kind::Rollouts);
    let sel = selector.to_selector_string();
    let pods = if sel.is_empty() {
        k.json(["get", "pods", "-n", ns, "-o", "json"]).await?
    } else {
        k.json(["get", "pods", "-n", ns, "-l", sel.as_str(), "-o", "json"])
            .await?
    };
    let owned_rs = if uses_rs_ownership {
        let workload_uid = item.pointer("/metadata/uid").and_then(Value::as_str);
        let rs_list = if sel.is_empty() {
            k.json(["get", "replicasets", "-n", ns, "-o", "json"])
                .await?
        } else {
            k.json([
                "get",
                "replicasets",
                "-n",
                ns,
                "-l",
                sel.as_str(),
                "-o",
                "json",
            ])
            .await?
        };
        Some(owned_replicaset_uids(&rs_list, kind, name, workload_uid))
    } else {
        None
    };
    let selector = (!sel.is_empty()).then_some(&selector);
    let mut names = if let Some(allowed) = &owned_rs {
        running_pod_names_owned(&pods, selector, Some(allowed))
    } else {
        // StatefulSets, DaemonSets, ReplicaSets and Jobs own their pods
        // directly. A label match alone can include another controller.
        let uid = item
            .pointer("/metadata/uid")
            .and_then(Value::as_str)
            .filter(|uid| !uid.is_empty())
            .ok_or_else(|| Error::Invalid(format!("{} {name} has no UID", kind.as_str())))?;
        running_pod_names_direct(&pods, selector, uid)
    };
    names.sort();
    if names.is_empty() {
        return Err(Error::NotFound(format!(
            "no running pods for {} {name}",
            kind.as_str()
        )));
    }
    if names.len() > MAX_PODS {
        return Err(Error::Invalid(format!(
            "{} {name} has {} running pods; at most {MAX_PODS} per run",
            kind.as_str(),
            names.len()
        )));
    }
    Ok(names)
}

/// Collect ReplicaSet UIDs (and names as fallback when UIDs are absent) whose
/// `controller: true` ownerReference points to the given Deployment or Rollout.
pub fn owned_replicaset_uids(
    rs_list: &Value,
    kind: Kind,
    workload_name: &str,
    workload_uid: Option<&str>,
) -> std::collections::HashSet<String> {
    let expected_kind = match kind {
        Kind::Deployments => "Deployment",
        Kind::Rollouts => "Rollout",
        _ => return std::collections::HashSet::new(),
    };
    let mut out = std::collections::HashSet::new();
    for rs in rs_list
        .get("items")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let owned = rs
            .pointer("/metadata/ownerReferences")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .any(|oref| {
                let is_controller = oref.get("controller").and_then(Value::as_bool) == Some(true);
                if !is_controller {
                    return false;
                }
                if let Some(uid) = workload_uid {
                    oref.get("uid").and_then(Value::as_str) == Some(uid)
                } else {
                    oref.get("kind").and_then(Value::as_str) == Some(expected_kind)
                        && oref.get("name").and_then(Value::as_str) == Some(workload_name)
                }
            });
        if owned {
            if let Some(uid) = rs.pointer("/metadata/uid").and_then(Value::as_str) {
                out.insert(uid.to_string());
            } else if let Some(name) = rs.pointer("/metadata/name").and_then(Value::as_str) {
                // Only fall back to name matching when the ReplicaSet object
                // carries no UID (e.g. synthetic fixtures).
                out.insert(format!("name:{name}"));
            }
        }
    }
    out
}

/// Names of `Running`, not-terminating pods in a `get pods -o json` list.
pub fn running_pod_names(list: &Value) -> Vec<String> {
    running_pod_names_owned(list, None, None)
}

/// Names of `Running`, not-terminating pods in a `get pods -o json` list,
/// optionally verified against `selector` (`matchLabels` + `matchExpressions`).
pub fn running_pod_names_matching(
    list: &Value,
    selector: Option<&crate::resources::WorkloadSelector>,
) -> Vec<String> {
    running_pod_names_owned(list, selector, None)
}

/// Names of `Running`, not-terminating pods verified against optional label
/// `selector` AND optional controller-owned ReplicaSet UIDs (`owned_rs`).
pub fn running_pod_names_owned(
    list: &Value,
    selector: Option<&crate::resources::WorkloadSelector>,
    owned_rs: Option<&std::collections::HashSet<String>>,
) -> Vec<String> {
    running_pod_names_filtered(list, selector, |controller| {
        let Some(allowed) = owned_rs else { return true };
        let Some(owner) = controller else {
            return false;
        };
        if owner.get("kind").and_then(Value::as_str) != Some("ReplicaSet") {
            return false;
        }
        // A same-named ReplicaSet with a different UID must not match.
        if let Some(uid) = owner.get("uid").and_then(Value::as_str) {
            allowed.contains(uid)
        } else {
            owner
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|n| allowed.contains(&format!("name:{n}")))
        }
    })
}

fn running_pod_names_direct(
    list: &Value,
    selector: Option<&crate::resources::WorkloadSelector>,
    uid: &str,
) -> Vec<String> {
    running_pod_names_filtered(list, selector, |controller| {
        controller
            .and_then(|owner| owner.get("uid"))
            .and_then(Value::as_str)
            == Some(uid)
    })
}

fn running_pod_names_filtered(
    list: &Value,
    selector: Option<&crate::resources::WorkloadSelector>,
    matches_owner: impl Fn(Option<&Value>) -> bool,
) -> Vec<String> {
    crate::resources::arr(list, "/items")
        .iter()
        .filter(|p| p.pointer("/status/phase").and_then(Value::as_str) == Some("Running"))
        .filter(|p| !crate::resources::is_terminating(p))
        .filter(|p| selector.is_none_or(|sel| sel.matches_pod(p)))
        .filter(|p| {
            let controller = crate::resources::arr(p, "/metadata/ownerReferences")
                .iter()
                .find(|owner| owner.get("controller").and_then(Value::as_bool) == Some(true));
            matches_owner(controller)
        })
        .filter_map(|p| p.pointer("/metadata/name").and_then(Value::as_str))
        .map(str::to_string)
        .collect()
}

type Pool = tokio::sync::Mutex<HashMap<String, (Arc<KubeProxy>, Instant)>>;
static GATEWAYS: LazyLock<Pool> = LazyLock::new(Default::default);
/// Per-cluster single-flight for starting a pooled mutating `kubectl proxy`.
static GATEWAY_START: KeyedLocks<String> = KeyedLocks::new();

/// The cluster's pooled mutating-capable `kubectl proxy` (started on demand,
/// restarted when the credentials changed). `None` ⇒ use port-forward.
///
/// The pool lock is NOT held while a proxy starts (up to 10 s), and
/// `GATEWAY_START` serialises concurrent first calls for the SAME cluster so
/// only one `kubectl proxy` is spawned per cluster while other clusters run
/// concurrently.
async fn gateway(cluster_id: &str, k: &Kubectl) -> Option<Arc<KubeProxy>> {
    ensure_reaper();
    {
        let mut pool = GATEWAYS.lock().await;
        pool.retain(|_, (_, used)| used.elapsed() < GATEWAY_IDLE);
        if let Some((gw, used)) = pool.get_mut(cluster_id) {
            if gw.usable_for(k) {
                *used = Instant::now();
                return Some(gw.clone());
            }
        }
    }
    let _flight = GATEWAY_START.lock(cluster_id).await;
    {
        let mut pool = GATEWAYS.lock().await;
        if let Some((gw, used)) = pool.get_mut(cluster_id) {
            if gw.usable_for(k) {
                *used = Instant::now();
                return Some(gw.clone());
            }
        }
        pool.remove(cluster_id);
    }
    match KubeProxy::start_with(k, true).await {
        Ok(gw) => {
            let gw = Arc::new(gw);
            let mut pool = GATEWAYS.lock().await;
            pool.insert(cluster_id.to_string(), (gw.clone(), Instant::now()));
            Some(gw)
        }
        Err(e) => {
            tracing::debug!("k8s pod-http: kubectl proxy unavailable ({e}); port-forward");
            None
        }
    }
}

/// Reap idle gateways in the background: a mutating-capable proxy (with the
/// cluster's credentials loaded) must not outlive [`GATEWAY_IDLE`] just
/// because no further pod-HTTP call came along to run the inline sweep.
fn ensure_reaper() {
    static STARTED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    STARTED.get_or_init(|| {
        tokio::spawn(async {
            loop {
                tokio::time::sleep(GATEWAY_IDLE / 4).await;
                GATEWAYS
                    .lock()
                    .await
                    .retain(|_, (_, used)| used.elapsed() < GATEWAY_IDLE);
            }
        });
    });
}

/// Drop the pooled gateway of a cluster (it misbehaved).
async fn drop_gateway(cluster_id: &str) {
    GATEWAYS.lock().await.remove(cluster_id);
}

/// Forget a cluster's pooled gateway — called when the cluster is deleted so
/// its mutating `kubectl proxy` stops at once instead of idling on with the
/// deleted cluster's credentials.
pub async fn forget(cluster_id: &str) {
    drop_gateway(cluster_id).await;
}

/// Did the API server refuse the pod proxy itself (RBAC / not proxyable),
/// rather than the app answering? Then port-forward may still work.
pub fn proxy_refused(status: u16, body: &[u8]) -> bool {
    if !matches!(status, 403 | 405) {
        return false;
    }
    let s = String::from_utf8_lossy(&body[..body.len().min(4096)]);
    s.contains("\"kind\":\"Status\"") && (s.contains("pods/proxy") || s.contains("proxy"))
}

/// Run a validated request against its pods (already authorised + confirmed).
pub async fn run(k: &Kubectl, cluster_id: &str, v: &Validated) -> Result<PodHttpResp> {
    let pods = resolve_pods(k, &v.namespace, &v.target).await?;
    let gw = gateway(cluster_id, k).await;
    let mut indexed: Vec<(usize, PodHttpResult)> =
        futures_util::stream::iter(pods.into_iter().enumerate())
            .map(|(idx, pod)| {
                let gw = gw.clone();
                async move { (idx, one_pod(k, gw.as_deref(), v, pod).await) }
            })
            .buffer_unordered(v.concurrency)
            .collect()
            .await;
    indexed.sort_by_key(|(idx, _)| *idx);
    let results: Vec<PodHttpResult> = indexed.into_iter().map(|(_, r)| r).collect();
    if gw.is_some()
        && results
            .iter()
            .all(|r| r.via == "port_forward" && r.error.is_none())
    {
        // Every pod needed the fallback: the proxy is no use for this cluster.
        drop_gateway(cluster_id).await;
    }
    Ok(PodHttpResp {
        results,
        target_name: v.target_name().to_string(),
        mutating: v.mutating(),
    })
}

async fn one_pod(k: &Kubectl, gw: Option<&KubeProxy>, v: &Validated, pod: String) -> PodHttpResult {
    let started = Instant::now();
    if let Some(gw) = gw {
        let path = format!(
            "/api/v1/namespaces/{}/pods/{}:{}/proxy{}",
            v.namespace, pod, v.port, v.path
        );
        match gw
            .request(
                v.method.clone(),
                &path,
                &v.headers,
                v.body.clone(),
                v.timeout,
                MAX_BODY,
            )
            .await
        {
            Ok(r) if !proxy_refused(r.status, &r.body) => {
                let headers: BTreeMap<String, String> = r.headers.into_iter().collect();
                let (body, body_base64, truncated) = encode_body(r.body, r.truncated);
                return PodHttpResult {
                    pod,
                    status: Some(r.status),
                    duration_ms: started.elapsed().as_millis() as u64,
                    headers: redact_headers(&headers),
                    body,
                    body_base64,
                    truncated,
                    error: None,
                    via: "proxy",
                };
            }
            Ok(_) => tracing::debug!("k8s pod-http: pod proxy refused; port-forward"),
            // A timeout is the app being slow, not the transport: retrying via
            // port-forward would double a (possibly mutating) call.
            Err(e) if e.to_string().contains("timeout") => {
                if matches!(e, Error::Internal(_)) {
                    tracing::error!(pod = %pod, error = %e, "k8s pod-http proxy internal error");
                }
                return failed(pod, started, "proxy", e.public_message());
            }
            // Only a failure that provably happened BEFORE the request left
            // (socket / handshake / request build) — or an idempotent read —
            // may be resent via port-forward. A POST/DELETE that failed after
            // delivery ("connection closed before message completed", a body
            // cut mid-stream) would run the mutation twice (S6-07).
            Err(e) if v.mutating() && !proxy_failed_before_send(&e.to_string()) => {
                if matches!(e, Error::Internal(_)) {
                    tracing::error!(pod = %pod, error = %e, "k8s pod-http proxy internal error");
                }
                return failed(pod, started, "proxy", e.public_message());
            }
            Err(e) => tracing::debug!("k8s pod-http: proxy transport failed ({e}); port-forward"),
        }
    }
    match forward_request(k, v, &pod).await {
        Ok((status, headers, bytes, cut)) => {
            let (body, body_base64, truncated) = encode_body(bytes, cut);
            PodHttpResult {
                pod,
                status: Some(status),
                duration_ms: started.elapsed().as_millis() as u64,
                headers: redact_headers(&headers),
                body,
                body_base64,
                truncated,
                error: None,
                via: "port_forward",
            }
        }
        Err(e) => {
            if matches!(e, Error::Internal(_)) {
                tracing::error!(pod = %pod, error = %e, "k8s pod-http port_forward internal error");
            }
            failed(pod, started, "port_forward", e.public_message())
        }
    }
}

/// True when a `KubeProxy::request` error happened before any byte of the
/// request reached the proxy: connecting to its socket, the HTTP handshake,
/// or building the request. Everything else (send / read failures) may have
/// been delivered.
fn proxy_failed_before_send(error: &str) -> bool {
    [
        "kubectl proxy socket:",
        "kubectl proxy handshake:",
        "proxy request:",
    ]
    .iter()
    .any(|marker| error.contains(marker))
}

fn failed(pod: String, started: Instant, via: &'static str, error: String) -> PodHttpResult {
    PodHttpResult {
        pod,
        status: None,
        duration_ms: started.elapsed().as_millis() as u64,
        headers: BTreeMap::new(),
        body: String::new(),
        body_base64: false,
        truncated: false,
        error: Some(crate::cli::redact(&error)),
        via,
    }
}

type ForwardResp = (u16, BTreeMap<String, String>, Vec<u8>, bool);

fn forward_http_client() -> Result<&'static reqwest::Client> {
    static CLIENT: std::sync::OnceLock<std::result::Result<reqwest::Client, String>> =
        std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .pool_idle_timeout(std::time::Duration::from_secs(60))
                .build()
                .map_err(|e| format!("k8s pod_http HTTP client: {e}"))
        })
        .as_ref()
        .map_err(|e| Error::Internal(e.clone()))
}

async fn forward_request(k: &Kubectl, v: &Validated, pod: &str) -> Result<ForwardResp> {
    let target = ScrapeTarget {
        namespace: v.namespace.clone(),
        pod: pod.to_string(),
        port: v.port,
    };
    let (mut child, local) = spawn_forward(k, &target).await?;
    let res = async {
        let client = forward_http_client()?;
        let method = reqwest::Method::from_bytes(v.method.as_str().as_bytes())
            .map_err(|e| Error::Invalid(format!("method: {e}")))?;
        let mut rb = client
            .request(method, format!("http://127.0.0.1:{local}{}", v.path))
            .timeout(v.timeout);
        for (name, val) in &v.headers {
            rb = rb.header(name.as_str(), val.as_str());
        }
        if let Some(b) = &v.body {
            rb = rb.body(b.clone());
        }
        let mut resp = rb.send().await.map_err(|e| {
            Error::Upstream(if e.is_timeout() {
                "timeout".into()
            } else {
                format!("request: {e}")
            })
        })?;
        let status = resp.status().as_u16();
        let headers: BTreeMap<String, String> = resp
            .headers()
            .iter()
            .map(|(a, b)| {
                (
                    a.as_str().to_string(),
                    String::from_utf8_lossy(b.as_bytes()).into_owned(),
                )
            })
            .collect();
        let mut buf = Vec::new();
        let mut cut = false;
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|e| Error::Upstream(format!("read body: {e}")))?
        {
            let room = MAX_BODY.saturating_sub(buf.len());
            if chunk.len() > room {
                buf.extend_from_slice(&chunk[..room]);
                cut = true;
                break;
            }
            buf.extend_from_slice(&chunk);
        }
        Ok((status, headers, buf, cut))
    }
    .await;
    let _ = child.kill().await;
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn req(v: Value) -> PodHttpReq {
        serde_json::from_value(v).unwrap()
    }

    /// S6-07: only failures that provably happened before the request left
    /// may be resent via port-forward; a send/read failure may have been
    /// delivered already.
    #[test]
    fn only_pre_send_proxy_failures_fall_back() {
        for pre in [
            "upstream: kubectl proxy socket: No such file or directory",
            "kubectl proxy handshake: connection reset",
            "invalid: proxy request: invalid header",
        ] {
            assert!(proxy_failed_before_send(pre), "{pre}");
        }
        for post in [
            "upstream: kubectl proxy: connection closed before message completed",
            "upstream: read body: unexpected EOF",
            "upstream: timeout",
        ] {
            assert!(!proxy_failed_before_send(post), "{post}");
        }
    }

    /// S6-15: deleting a cluster drops its pooled gateway.
    #[tokio::test]
    async fn forget_is_a_no_op_for_an_unknown_cluster() {
        forget("no-such-cluster").await;
        assert!(!GATEWAYS.lock().await.contains_key("no-such-cluster"));
    }

    #[test]
    fn paths_are_plain_absolute_paths() {
        for ok in [
            "/actuator/loggers",
            "/actuator/loggers/com.acme.Foo",
            "/q?x=1&y=a%20b",
        ] {
            assert!(validate_path(ok).is_ok(), "{ok}");
        }
        for bad in [
            "actuator",
            "/a/../b",
            "/..",
            "http://evil/x",
            "//evil/x",
            "/a b",
            "/a\r\nX: y",
            "/a#frag",
            "/actuator/loggers/{{logger}}",
            "/a/%2e%2e/b",
            "/a/.%2e/b",
            "/a/%2e./b",
            "/a/%2E./b",
            "/a/%252e%252e/b",
            "/a%2Fb",
            "/a%5Cb",
            "/a\\..\\b",
        ] {
            assert!(validate_path(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn validate_requires_exactly_one_target_and_sane_fields() {
        let base = json!({"namespace":"shop","port":8081,"method":"get","path":"/actuator/health"});
        let mut r = base.clone();
        r["pod"] = json!("api-1");
        let v = validate(&req(r)).unwrap();
        assert_eq!(v.target, Target::Pod("api-1".into()));
        assert!(!v.mutating());
        assert_eq!(v.timeout, Duration::from_millis(DEFAULT_TIMEOUT_MS));
        assert_eq!(v.concurrency, DEFAULT_CONCURRENCY);

        assert!(validate(&req(base.clone())).is_err(), "no target");
        let mut both = base.clone();
        both["pod"] = json!("a");
        both["workload"] = json!({"kind":"deployment","name":"api"});
        assert!(validate(&req(both)).is_err(), "both targets");

        let mut w = base.clone();
        w["workload"] = json!({"kind":"deploy","name":"api"});
        w["method"] = json!("POST");
        w["body"] = json!("{\"configuredLevel\":\"DEBUG\"}");
        w["timeout_ms"] = json!(999_999);
        w["max_concurrency"] = json!(99);
        let v = validate(&req(w)).unwrap();
        assert_eq!(v.target, Target::Workload(Kind::Deployments, "api".into()));
        assert!(v.mutating());
        assert_eq!(v.target_name(), "api");
        assert_eq!(v.timeout, Duration::from_millis(MAX_TIMEOUT_MS));
        assert_eq!(v.concurrency, MAX_CONCURRENCY);

        let mut cj = base.clone();
        cj["workload"] = json!({"kind":"cronjob","name":"x"});
        assert!(
            validate(&req(cj)).is_err(),
            "cronjob is not a pod owner here"
        );
        let mut port = base.clone();
        port["pod"] = json!("a");
        port["port"] = json!(70000);
        assert!(validate(&req(port)).is_err());
        let mut m = base.clone();
        m["pod"] = json!("a");
        m["method"] = json!("TRACE");
        assert!(validate(&req(m)).is_err());
        let mut gb = base.clone();
        gb["pod"] = json!("a");
        gb["body"] = json!("x");
        assert!(validate(&req(gb)).is_err(), "GET with a body");
        let mut ns = base;
        ns["pod"] = json!("a");
        ns["namespace"] = json!("Bad NS");
        assert!(validate(&req(ns)).is_err());
    }

    #[test]
    fn headers_are_validated() {
        let ok = BTreeMap::from([
            ("Accept".to_string(), "text/plain".to_string()),
            ("X-Trace".to_string(), "1".to_string()),
        ]);
        assert_eq!(validate_headers(&ok).unwrap().len(), 2);
        for (k, v) in [
            ("Bad Name", "x"),
            ("Host", "evil"),
            ("Content-Length", "1"),
            ("X-Ok", "a\r\nInjected: 1"),
        ] {
            let h = BTreeMap::from([(k.to_string(), v.to_string())]);
            assert!(validate_headers(&h).is_err(), "{k}");
        }
    }

    #[test]
    fn credential_headers_are_redacted() {
        let h = BTreeMap::from([
            ("Authorization".to_string(), "Bearer abc".to_string()),
            ("set-cookie".to_string(), "s=1".to_string()),
            ("Cookie".to_string(), "s=1".to_string()),
            ("content-type".to_string(), "application/json".to_string()),
        ]);
        let r = redact_headers(&h);
        assert_eq!(r["Authorization"], "[redacted]");
        assert_eq!(r["set-cookie"], "[redacted]");
        assert_eq!(r["Cookie"], "[redacted]");
        assert_eq!(r["content-type"], "application/json");
    }

    #[test]
    fn bodies_are_capped_and_binary_is_base64() {
        let (s, b64, cut) = encode_body(b"{\"ok\":true}".to_vec(), false);
        assert_eq!((s.as_str(), b64, cut), ("{\"ok\":true}", false, false));

        let (s, b64, cut) = encode_body(vec![b'a'; MAX_BODY + 10], false);
        assert_eq!((s.len(), b64, cut), (MAX_BODY, false, true));

        let (s, b64, cut) = encode_body(vec![0xff, 0xfe, 0x00], false);
        assert!(b64 && !cut);
        assert_eq!(B64.decode(s).unwrap(), vec![0xff, 0xfe, 0x00]);

        // Cut inside a multi-byte scalar: still text, minus the partial char.
        let mut v = vec![b'a'; MAX_BODY - 1];
        v.extend("é".as_bytes());
        let (s, b64, cut) = encode_body(v, false);
        assert!(!b64 && cut);
        assert_eq!(s.len(), MAX_BODY - 1);
    }

    #[test]
    fn prod_mutations_need_the_typed_name() {
        use Environment::*;
        assert!(needs_confirm(Prod, true, None, "api"));
        assert!(needs_confirm(Prod, true, Some("apx"), "api"));
        assert!(!needs_confirm(Prod, true, Some(" api "), "api"));
        assert!(
            !needs_confirm(Prod, false, None, "api"),
            "GET is never gated"
        );
        assert!(!needs_confirm(Staging, true, None, "api"));
        assert!(!needs_confirm(Dev, true, None, "api"));
    }

    #[test]
    fn running_pods_and_proxy_refusal() {
        let list = json!({"items":[
            {"metadata":{"name":"b"},"status":{"phase":"Running"}},
            {"metadata":{"name":"a"},"status":{"phase":"Pending"}},
            {"metadata":{"name":"c","deletionTimestamp":"x"},"status":{"phase":"Running"}},
            {"metadata":{"name":"d"},"status":{"phase":"Running"}}
        ]});
        assert_eq!(running_pod_names(&list), vec!["b", "d"]);
        let refused = br#"{"kind":"Status","apiVersion":"v1","status":"Failure","message":"pods \"x\" is forbidden: User \"u\" cannot create resource \"pods/proxy\""}"#;
        assert!(proxy_refused(403, refused));
        assert!(!proxy_refused(403, b"app says no"));
        assert!(!proxy_refused(200, refused));
        assert_eq!(
            body_sha256(Some(b"abc")).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(body_sha256(None).is_none());
    }

    /// A view-only user must not GET secret-bearing actuator endpoints,
    /// under any management base path or spelling.
    #[test]
    fn sensitive_actuator_paths_are_classified() {
        for p in [
            "/actuator/env",
            "/actuator/env/spring.datasource.password",
            "/ACTUATOR/Env",
            "/actuator/heapdump",
            "/actuator/configprops?prefix=spring",
            "/manage/env",
            "/management/heapdump",
            "/env",
            "/env.json",
            "/actuator/%65nv",
            "/actuator/env;jsessionid=1",
            "/actuator/jolokia/read/java.lang:type=Memory",
        ] {
            assert!(is_sensitive_path(p), "{p}");
        }
        for p in [
            "/actuator/health",
            "/actuator/loggers/com.acme",
            "/actuator/info",
            "/api/environment",
            "/envoy/stats",
            "/orders?env=prod",
            "/%",
        ] {
            assert!(!is_sensitive_path(p), "{p}");
        }
    }

    /// S6-304: an agent credential's confirm never counts; a person's does.
    #[tokio::test]
    async fn an_agent_credential_cannot_confirm_a_pod_http_call() {
        use otto_core::auth::{with_request_credential, RequestCredential};
        let agent = RequestCredential {
            agent: true,
            root_withheld: false,
        };
        let refused =
            with_request_credential(agent, async { refuse_agent_confirm(Some("api")) }).await;
        assert!(matches!(refused, Err(Error::Forbidden(_))), "{refused:?}");
        // No confirm: nothing to refuse (the prod guard decides separately).
        assert!(
            with_request_credential(agent, async { refuse_agent_confirm(None) })
                .await
                .is_ok()
        );
        let person = RequestCredential::default();
        assert!(
            with_request_credential(person, async { refuse_agent_confirm(Some("api")) })
                .await
                .is_ok()
        );
    }

    #[test]
    fn running_pod_names_matching_enforces_match_expressions() {
        let workload = serde_json::json!({
            "spec": {
                "selector": {
                    "matchLabels": {"app": "billing"},
                    "matchExpressions": [
                        {"key": "track", "operator": "In", "values": ["stable"]},
                        {"key": "quarantined", "operator": "DoesNotExist"}
                    ]
                }
            }
        });
        let selector = crate::resources::WorkloadSelector::from_item(&workload).unwrap();
        let pods = serde_json::json!({
            "items": [
                {
                    "metadata": {"name": "billing-ok", "labels": {"app": "billing", "track": "stable"}},
                    "status": {"phase": "Running"}
                },
                {
                    "metadata": {"name": "billing-canary", "labels": {"app": "billing", "track": "canary"}},
                    "status": {"phase": "Running"}
                },
                {
                    "metadata": {"name": "billing-quarantined", "labels": {"app": "billing", "track": "stable", "quarantined": "yes"}},
                    "status": {"phase": "Running"}
                },
                {
                    "metadata": {"name": "billing-pending", "labels": {"app": "billing", "track": "stable"}},
                    "status": {"phase": "Pending"}
                }
            ]
        });
        assert_eq!(
            running_pod_names_matching(&pods, Some(&selector)),
            vec!["billing-ok".to_string()]
        );
    }

    #[test]
    fn workload_kind_accepts_rollout() {
        assert_eq!(workload_kind("rollout").unwrap(), Kind::Rollouts);
        assert_eq!(workload_kind("rollouts").unwrap(), Kind::Rollouts);
        assert_eq!(workload_kind("ro").unwrap(), Kind::Rollouts);
    }

    #[test]
    fn null_deletion_time_keeps_running_pod_in_http_targets() {
        let pods = json!({"items":[{"metadata":{"name":"api","deletionTimestamp":null},"status":{"phase":"Running"}}]});
        assert_eq!(running_pod_names(&pods), vec!["api"]);
    }

    #[test]
    fn direct_workload_http_excludes_other_controllers_with_the_same_labels() {
        let pod = |name: &str, uid: &str, controller: bool| {
            json!({
            "metadata":{"name":name,"labels":{"app":"api"},
                "ownerReferences":[{"kind":"StatefulSet","uid":uid,"controller":controller}]},
            "status":{"phase":"Running"}})
        };
        let pods = json!({"items":[pod("api-0","wanted",true),pod("other-0","other",true),pod("orphan","wanted",false)]});
        let selector =
            crate::resources::WorkloadSelector::parse_selector_string("app=api").unwrap();
        assert_eq!(
            running_pod_names_direct(&pods, Some(&selector), "wanted"),
            vec!["api-0"]
        );
    }

    #[test]
    fn rollout_and_deployment_ownership_isolates_migration_pods_and_includes_bluegreen_preview() {
        let rs_list = serde_json::json!({
            "items": [
                {
                    "metadata": {
                        "name": "alea-deploy-rs",
                        "uid": "rs-deploy-1",
                        "ownerReferences": [
                            {"kind": "Deployment", "name": "alea", "uid": "uid-deploy", "controller": true}
                        ]
                    }
                },
                {
                    "metadata": {
                        "name": "alea-ro-active",
                        "uid": "rs-ro-active",
                        "ownerReferences": [
                            {"kind": "Rollout", "name": "alea", "uid": "uid-rollout", "controller": true}
                        ]
                    }
                },
                {
                    "metadata": {
                        "name": "alea-ro-preview",
                        "uid": "rs-ro-preview",
                        "ownerReferences": [
                            {"kind": "Rollout", "name": "alea", "uid": "uid-rollout", "controller": true}
                        ]
                    }
                }
            ]
        });
        let pods = serde_json::json!({
            "items": [
                {
                    "metadata": {
                        "name": "alea-deploy-pod",
                        "labels": {"app": "alea"},
                        "ownerReferences": [{"kind": "ReplicaSet", "name": "alea-deploy-rs", "uid": "rs-deploy-1", "controller": true}]
                    },
                    "status": {"phase": "Running"}
                },
                {
                    "metadata": {
                        "name": "alea-ro-active-pod",
                        "labels": {"app": "alea", "rollouts-pod-template-hash": "aaa111"},
                        "ownerReferences": [{"kind": "ReplicaSet", "name": "alea-ro-active", "uid": "rs-ro-active", "controller": true}]
                    },
                    "status": {"phase": "Running"}
                },
                {
                    "metadata": {
                        "name": "alea-ro-preview-pod",
                        "labels": {"app": "alea", "rollouts-pod-template-hash": "bbb222"},
                        "ownerReferences": [{"kind": "ReplicaSet", "name": "alea-ro-preview", "uid": "rs-ro-preview", "controller": true}]
                    },
                    "status": {"phase": "Running"}
                }
            ]
        });

        let ro_owned = owned_replicaset_uids(&rs_list, Kind::Rollouts, "alea", Some("uid-rollout"));
        let mut ro_pods = running_pod_names_owned(&pods, None, Some(&ro_owned));
        ro_pods.sort();
        assert_eq!(
            ro_pods,
            vec!["alea-ro-active-pod".to_string(), "alea-ro-preview-pod".to_string()],
            "Rollout HTTP must include active + preview pods and exclude co-existing Deployment pods"
        );

        let dep_owned =
            owned_replicaset_uids(&rs_list, Kind::Deployments, "alea", Some("uid-deploy"));
        let dep_pods = running_pod_names_owned(&pods, None, Some(&dep_owned));
        assert_eq!(
            dep_pods,
            vec!["alea-deploy-pod".to_string()],
            "Deployment HTTP must exclude co-existing Rollout pods"
        );

        // Same ReplicaSet name with a DIFFERENT UID must be rejected.
        let stale_uid_pods = serde_json::json!({
            "items": [
                {
                    "metadata": {
                        "name": "stale-recreated-pod",
                        "labels": {"app": "alea"},
                        "ownerReferences": [{"kind": "ReplicaSet", "name": "alea-ro-active", "uid": "rs-old-uid-999", "controller": true}]
                    },
                    "status": {"phase": "Running"}
                }
            ]
        });
        assert!(
            running_pod_names_owned(&stale_uid_pods, None, Some(&ro_owned)).is_empty(),
            "same ReplicaSet name with mismatched UID must never match"
        );
    }
}
