//! Short personal maintenance windows. They expire on daemon restart, never
//! change collection and never enter the shared dashboard or digest cache.
use super::classify::Snapshot;
use otto_core::{Error, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Mutex;

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct Target {
    pub namespace: String,
    pub workload: String,
    pub kind: String,
}

impl Target {
    /// Monitoring history is keyed by namespace/name. Never suppress events
    /// if today's pod owners disagree about which kind that pair denotes.
    pub fn verified(&self, snap: &Snapshot) -> bool {
        let mut seen = false;
        for p in snap
            .values()
            .filter(|p| self.matches(&p.namespace, &p.workload))
        {
            if p.workload_kind != self.kind {
                return false;
            }
            seen = true;
        }
        seen
    }

    pub fn matches(&self, ns: &str, workload: &str) -> bool {
        self.namespace == ns && self.workload == workload
    }
}

#[derive(Clone, Serialize)]
pub(super) struct Window {
    #[serde(flatten)]
    pub target: Target,
    pub until: i64,
}

struct Personal {
    user: String,
    cluster: String,
    window: Window,
}

static ACTIVE: Mutex<Vec<Personal>> = Mutex::new(Vec::new());

pub(super) fn active(user: &str, cluster: &str, now: i64) -> Vec<Window> {
    let mut all = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|r| r.window.until > now);
    all.iter()
        .filter(|r| r.user == user && r.cluster == cluster)
        .map(|r| r.window.clone())
        .collect()
}

pub(super) fn update(
    user: &str,
    cluster: &str,
    target: Target,
    mute: bool,
    now: i64,
) -> Result<Option<i64>> {
    let mut all = ACTIVE.lock().unwrap_or_else(|e| e.into_inner());
    all.retain(|r| r.window.until > now);
    let mine = |r: &Personal| r.user == user && r.cluster == cluster;
    if let Some(i) = all
        .iter()
        .position(|r| mine(r) && r.window.target == target)
    {
        if mute {
            return Ok(Some(all[i].window.until));
        } // Retries cannot extend a mute.
        all.swap_remove(i);
    }
    if !mute {
        return Ok(None);
    }
    if all.len() >= 4096 || all.iter().filter(|r| mine(r)).count() >= super::health::LIST_CAP {
        return Err(Error::Conflict(
            "Too many maintenance windows. Resume an alert first.".into(),
        ));
    }
    let until = now + 1800;
    all.push(Personal {
        user: user.into(),
        cluster: cluster.into(),
        window: Window { target, until },
    });
    Ok(Some(until))
}

pub(super) fn annotate(mut response: Value, windows: &[Window]) -> Value {
    if !windows.is_empty() {
        if let Some(rows) = response["workloads"].as_array_mut() {
            for r in rows {
                if let Some(w) = windows.iter().find(|w| {
                    r["namespace"] == w.target.namespace
                        && r["workload"] == w.target.workload
                        && r["kind"] == w.target.kind
                }) {
                    r["maintenance_until"] = json!(w.until);
                }
            }
        }
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    fn target() -> Target {
        Target {
            namespace: "shop".into(),
            workload: "api".into(),
            kind: "deployment".into(),
        }
    }

    #[test]
    fn maintenance_is_personal_scoped_bounded_and_reversible() {
        let clock = 123456;
        let end = update("person", "alpha", target(), true, clock).unwrap();
        assert_eq!(end, Some(clock + 1800));
        assert_eq!(
            update("person", "alpha", target(), true, clock + 20).unwrap(),
            end
        );
        assert!(active("other", "alpha", clock).is_empty());
        assert!(active("person", "beta", clock).is_empty());
        let report = annotate(
            json!({"workloads":[
                {"namespace":"shop","workload":"api","kind":"deployment"},
                {"namespace":"ops","workload":"api","kind":"deployment"},
                {"namespace":"shop","workload":"api","kind":"rollout"}
            ]}),
            &active("person", "alpha", clock + 1799),
        );
        assert_eq!(report["workloads"][0]["maintenance_until"], clock + 1800);
        assert!(report["workloads"][1]["maintenance_until"].is_null());
        assert!(report["workloads"][2]["maintenance_until"].is_null());
        assert!(active("person", "alpha", clock + 1800).is_empty());
        update("person", "alpha", target(), true, clock + 1900).unwrap();
        update("person", "alpha", target(), false, clock + 1901).unwrap();
        assert!(active("person", "alpha", clock + 1902).is_empty());
    }

    #[test]
    fn suppress_only_a_verified_unambiguous_owner() {
        let mut snapshot = Snapshot::new();
        assert!(!target().verified(&snapshot));
        for (ns, name, owner) in [
            ("shop", "api-1", "ReplicaSet"),
            ("ops", "api-1", "StatefulSet"),
            ("shop", "api-2", "StatefulSet"),
        ] {
            snapshot.extend(super::super::classify::snapshot_from_pod_list(&json!({"items":[{
                "metadata":{"namespace":ns,"name":name,"uid":name,"ownerReferences":[{"kind":owner,"name":"api","controller":true}]}
            }]})));
            assert_eq!(target().verified(&snapshot), name != "api-2");
        }
    }
}
