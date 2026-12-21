//! Explicit diagnostics only. Never forward a pod manifest, analysis query or
//! arbitrary measurement value. Keep the ordinary tree poll inexpensive.
use crate::{apps::Node, ArgoClient};
use futures_util::future::join_all;
use serde::Serialize;
use serde_json::Value;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Observation {
    uid: String,
    available: bool,
    containers: Vec<Container>,
    metrics: Vec<Metric>,
}
#[derive(Debug, Clone, PartialEq, Serialize)]
struct Container {
    name: String,
    image: String,
    digest: Option<String>,
    ready: bool,
}
#[derive(Debug, Clone, PartialEq, Serialize)]
struct Metric {
    name: String,
    phase: String,
    value: Option<f64>,
    measured_at: Option<String>,
}
fn text(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .chars()
        .take(512)
        .collect()
}

fn observe(n: &Node, obj: Option<Value>) -> Observation {
    let mut out = Observation {
        uid: n.uid.clone(),
        available: false,
        containers: vec![],
        metrics: vec![],
    };
    let Some(v) = obj.filter(|v| {
        !n.uid.is_empty()
            && v.pointer("/metadata/uid").and_then(Value::as_str) == Some(n.uid.as_str())
    }) else {
        return out;
    };
    out.available = true;
    if n.kind == "Pod" {
        for c in v
            .pointer("/status/containerStatuses")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(64)
        {
            // A bare runtime id can identify an image config rather than a
            // registry manifest. Only join on a repository-qualified digest.
            let id = text(c, "imageID");
            let digest = id
                .rsplit_once("@sha256:")
                .filter(|(repo, hash)| {
                    !repo.is_empty()
                        && hash.len() == 64
                        && hash.bytes().all(|b| b.is_ascii_hexdigit())
                })
                .map(|(_, hash)| format!("sha256:{}", hash.to_ascii_lowercase()));
            out.containers.push(Container {
                name: text(c, "name"),
                image: text(c, "image"),
                digest,
                ready: c["ready"].as_bool() == Some(true),
            });
        }
    } else {
        for m in v
            .pointer("/status/metricResults")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .take(64)
        {
            let sample = m["measurements"].as_array().and_then(|xs| xs.last());
            let phase = sample
                .map(|x| text(x, "phase"))
                .unwrap_or_else(|| "Missing".into());
            let value = sample
                .and_then(|x| {
                    x["value"]
                        .as_f64()
                        .or_else(|| x["value"].as_str()?.parse().ok())
                })
                .filter(|v| v.is_finite());
            let measured_at = sample
                .and_then(|x| x["finishedAt"].as_str())
                .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                .map(|d| d.to_rfc3339());
            out.metrics.push(Metric {
                name: text(m, "name"),
                phase,
                value,
                measured_at,
            });
        }
    }
    out
}

pub async fn inspect(
    c: &ArgoClient,
    app: &str,
    ns: &[(&str, String)],
    nodes: &[Node],
) -> Vec<Observation> {
    let relevant = nodes.iter().filter(|n| match n.kind.as_str() {
        "Pod" => n.group.as_deref().unwrap_or_default().is_empty(),
        "AnalysisRun" => n.group.as_deref() == Some("argoproj.io"),
        _ => false,
    });
    let relevant: Vec<_> = relevant.take(40).collect();
    let mut output = Vec::with_capacity(relevant.len());
    for batch in relevant.chunks(4) {
        output.extend(
            join_all(batch.iter().copied().map(|n| async move {
                let mut q = ns.to_vec();
                q.extend([
                    ("namespace", n.namespace.clone().unwrap_or_default()),
                    ("resourceName", n.name.clone()),
                    ("group", n.group.clone().unwrap_or_default()),
                    ("kind", n.kind.clone()),
                    ("version", n.version.clone()),
                ]);
                let obj = c
                    .get(&["api", "v1", "applications", app, "resource"], &q)
                    .await
                    .ok()
                    .and_then(|r| serde_json::from_str(r["manifest"].as_str()?).ok());
                observe(n, obj)
            }))
            .await,
        );
    }
    output
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn observations_are_uid_scoped_and_strip_measurement_payloads() {
        let n = crate::apps::tree(&json!({"nodes":[{"uid":"a","kind":"AnalysisRun"}]}))
            .nodes
            .remove(0);
        let v = json!({"metadata":{"uid":"a"},"status":{"metricResults":[{"name":"lag","measurements":[{"phase":"Failed","value":"private"}]}, {"name":"errors"}]}});
        assert!(!observe(&n, None).available);
        assert!(!observe(&n, Some(json!({"metadata":{"uid":"b"}}))).available);
        let o = observe(&n, Some(v));
        assert_eq!(o.metrics[0].phase, "Failed");
        assert_eq!(o.metrics[0].value, None);
        assert_eq!(o.metrics[1].phase, "Missing");
    }
}
