//! A route into a Kubernetes cluster by port-forward: what a saved API request,
//! an API environment or a message connection stores (`k8s_route`), what
//! opening it hands back ([`OpenRoute`]), and the pure rules both sides share.
//!
//! The forward itself (kubectl, access checks, audit) lives in
//! `otto_k8s::forward`; the crates that only store or use a route need nothing
//! from there but these types.

use std::any::Any;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::{Error, Id, Result};

/// What a forward ends at. kubectl picks a ready pod behind anything that is
/// not a pod itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ForwardKind {
    Service,
    Pod,
    Deployment,
    StatefulSet,
}

impl ForwardKind {
    /// The kubectl resource name, also the stored spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            ForwardKind::Service => "service",
            ForwardKind::Pod => "pod",
            ForwardKind::Deployment => "deployment",
            ForwardKind::StatefulSet => "statefulset",
        }
    }
}

/// One port of one object of one registered cluster.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ForwardTarget {
    /// Registered cluster id (`/k8s/clusters`).
    pub cluster_id: Id,
    pub namespace: String,
    pub kind: ForwardKind,
    pub name: String,
    /// The port of the object: a service's own port, a pod's container port.
    pub port: u16,
}

impl ForwardTarget {
    /// `service/orders:8080 in shop`, for messages, traces and history.
    pub fn label(&self) -> String {
        format!(
            "{}/{}:{} in {}",
            self.kind.as_str(),
            self.name,
            self.port,
            self.namespace
        )
    }

    /// The same target with its namespace and name trimmed, or why it cannot be
    /// one. Both end up in a kubectl argument, so only DNS names pass.
    pub fn validated(&self) -> Result<Self> {
        let namespace = self.namespace.trim();
        let name = self.name.trim();
        if self.cluster_id.trim().is_empty() {
            return Err(Error::Invalid("pick a Kubernetes cluster".into()));
        }
        if !dns_name(namespace, 63, false) {
            return Err(Error::Invalid("invalid Kubernetes namespace".into()));
        }
        if !dns_name(name, 253, true) {
            return Err(Error::Invalid(format!(
                "invalid {} name",
                self.kind.as_str()
            )));
        }
        if self.port == 0 {
            return Err(Error::Invalid("port must be 1-65535".into()));
        }
        Ok(Self {
            cluster_id: self.cluster_id.trim().to_string(),
            namespace: namespace.to_string(),
            kind: self.kind,
            name: name.to_string(),
            port: self.port,
        })
    }
}

fn dns_name(s: &str, max: usize, dots: bool) -> bool {
    !s.is_empty()
        && s.len() <= max
        && s.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || (dots && b == b'.')
        })
        && !s.starts_with(['-', '.'])
        && !s.ends_with(['-', '.'])
}

/// What the caller is about to do through the route. It decides the cluster
/// permission: a read needs `workloads_view` in the namespace, anything else
/// the same `exec` as running a command in the pod.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RouteUse {
    Read,
    Change,
}

impl RouteUse {
    /// An HTTP request: reads are GET, HEAD and OPTIONS of a path that does not
    /// hand out secrets ([`is_sensitive_path`]).
    pub fn of_http(method: &str, path: &str) -> Self {
        let read = ["GET", "HEAD", "OPTIONS"]
            .iter()
            .any(|m| method.trim().eq_ignore_ascii_case(m));
        if read && !is_sensitive_path(path) {
            RouteUse::Read
        } else {
            RouteUse::Change
        }
    }

    /// The cluster permission this use needs.
    pub fn operation(self) -> &'static str {
        match self {
            RouteUse::Read => "workloads_view",
            RouteUse::Change => "exec",
        }
    }
}

/// What a caller asks of a cluster before it connects.
#[derive(Debug, Clone, Copy)]
pub struct RouteAsk<'a> {
    pub target: &'a ForwardTarget,
    pub allowed: RouteUse,
    /// One line for the audit log and the confirmation: `POST /orders`,
    /// `WebSocket /feed`. Never a query string, a header or a body.
    pub what: &'a str,
    /// A person's own credential is behind the call. Only then does `confirm`
    /// count.
    pub person: bool,
    /// The target's name, typed to confirm a change on a production cluster.
    pub confirm: Option<&'a str>,
}

/// Start of the refusal a production cluster answers an unconfirmed change
/// with (`409`); the rest names the target to type.
pub const NEEDS_CONFIRM: &str = "needs_confirm=k8s_prod";

/// Actuator-style endpoints whose GET returns secrets: resolved properties
/// (`env`, `configprops`), a heap dump holding every in-memory credential, and
/// Jolokia (JMX reads/writes). Matched as a path segment so a custom
/// management base path (`/manage/env`, `/management/heapdump`, Boot 1's
/// root `/env`) is covered too.
const SENSITIVE_SEGMENTS: &[&str] = &["env", "heapdump", "configprops", "jolokia"];

/// Whether a path reads a secret-bearing endpoint (case-insensitive,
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

/// Where the forward's own process notes why connections through it fail
/// ("no ready pod", "nothing listens on port 81", …). Shared with the reader of
/// its error output.
#[derive(Debug, Clone, Default)]
pub struct RouteFailure(Arc<Mutex<Option<String>>>);

impl RouteFailure {
    /// Keep the first cause; what follows it is usually its echo.
    pub fn set(&self, cause: impl Into<String>) {
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        slot.get_or_insert_with(|| cause.into());
    }

    pub fn get(&self) -> Option<String> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
}

/// An open, authorized route. The forward stays up while this value (or a
/// clone of its `Arc`) lives.
pub struct OpenRoute {
    /// The forwarded port on this Mac. The only loopback address the holder may
    /// connect to on the strength of the route.
    pub addr: SocketAddr,
    /// The cluster's name, for history and messages.
    pub cluster: String,
    pub target: ForwardTarget,
    /// What it was authorized for.
    pub allowed: RouteUse,
    failure: RouteFailure,
    _hold: Box<dyn Any + Send + Sync>,
}

impl OpenRoute {
    pub fn new(
        addr: SocketAddr,
        cluster: String,
        target: ForwardTarget,
        allowed: RouteUse,
        failure: RouteFailure,
        hold: Box<dyn Any + Send + Sync>,
    ) -> Self {
        Self {
            addr,
            cluster,
            target,
            allowed,
            failure,
            _hold: hold,
        }
    }

    /// `staging · service/orders:8080 in shop`.
    pub fn label(&self) -> String {
        format!("{} · {}", self.cluster, self.target.label())
    }

    /// Why the forward broke, if it did. A failed connection and kubectl's line
    /// about it arrive together, so this waits briefly for the line.
    pub async fn failure(&self) -> Option<String> {
        for _ in 0..6 {
            if let Some(cause) = self.failure.get() {
                return Some(cause);
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        self.failure.get()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> ForwardTarget {
        ForwardTarget {
            cluster_id: "c1".into(),
            namespace: "shop".into(),
            kind: ForwardKind::Service,
            name: "orders".into(),
            port: 8080,
        }
    }

    #[test]
    fn the_stored_form_is_plain_json() {
        let v = serde_json::to_value(target()).unwrap();
        assert_eq!(
            v,
            serde_json::json!({
                "cluster_id": "c1", "namespace": "shop", "kind": "service",
                "name": "orders", "port": 8080
            })
        );
        let sts: ForwardTarget = serde_json::from_value(serde_json::json!({
            "cluster_id": "c1", "namespace": "shop", "kind": "statefulset",
            "name": "db", "port": 5432
        }))
        .unwrap();
        assert_eq!(sts.kind, ForwardKind::StatefulSet);
        assert_eq!(target().label(), "service/orders:8080 in shop");
    }

    #[test]
    fn a_target_that_is_not_a_name_never_reaches_kubectl() {
        assert!(target().validated().is_ok());
        for (ns, name) in [
            ("shop", "--all"),
            ("shop", "a/b"),
            ("shop", ""),
            ("-n", "orders"),
            ("Shop", "orders"),
            ("a.b", "orders"),
        ] {
            let t = ForwardTarget {
                namespace: ns.into(),
                name: name.into(),
                ..target()
            };
            assert!(t.validated().is_err(), "{ns}/{name}");
        }
        let t = ForwardTarget {
            port: 0,
            ..target()
        };
        assert!(t.validated().is_err());
    }

    #[test]
    fn a_read_is_a_safe_method_on_a_harmless_path() {
        assert_eq!(RouteUse::of_http("get", "/orders?x=1"), RouteUse::Read);
        assert_eq!(RouteUse::of_http("HEAD", "/"), RouteUse::Read);
        assert_eq!(RouteUse::of_http("POST", "/orders"), RouteUse::Change);
        assert_eq!(RouteUse::of_http("GET", "/actuator/env"), RouteUse::Change);
        assert_eq!(
            RouteUse::of_http("GET", "/actuator/%65nv.json"),
            RouteUse::Change
        );
    }

    #[tokio::test]
    async fn the_first_cause_of_a_broken_route_is_kept() {
        let failure = RouteFailure::default();
        let route = OpenRoute::new(
            ([127, 0, 0, 1], 1).into(),
            "staging".into(),
            target(),
            RouteUse::Read,
            failure.clone(),
            Box::new(()),
        );
        assert_eq!(route.label(), "staging · service/orders:8080 in shop");
        failure.set("the pod went away");
        failure.set("lost connection");
        assert_eq!(route.failure().await.as_deref(), Some("the pod went away"));
    }
}
