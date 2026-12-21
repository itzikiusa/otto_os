//! Prune only reviewed immutable IDs. Docker's bulk endpoints can sweep objects
//! created between the last read and the mutation, so never use them here.
use super::{resources, DockerClient};
use crate::types::{ApplyPlan, PrunePhaseError, PrunePlan, PruneRow, SystemPruneResp};
use otto_core::{Error, Result};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

fn project(labels: &BTreeMap<String, String>) -> Option<&str> {
    labels.get("com.docker.compose.project").map(String::as_str)
}

impl DockerClient {
    pub(crate) async fn preview(&self, scope: &str, target: &str) -> Result<PrunePlan> {
        if !matches!(scope, "system" | "images" | "networks" | "volumes") {
            return Err(Error::Invalid("Unknown prune scope".into()));
        }
        resources::invalidate_usage_cache(self.socket_path());
        let (list, images, networks, volumes) = tokio::try_join!(
            self.list_containers(true),
            self.list_images(),
            self.list_networks(),
            self.list_volumes()
        )?;
        if list.truncated {
            return Err(Error::Conflict(
                "Container list incomplete. Refresh before pruning.".into(),
            ));
        }
        let mut rows = Vec::new();
        let mut owners: BTreeMap<&str, Vec<String>> = BTreeMap::new();
        let mut used_networks = BTreeSet::new();
        let mut users_by_image: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for c in &list.containers {
            used_networks.extend(c.networks.iter());
            users_by_image.entry(&c.image_id).or_default().push(&c.name);
            let owner = c.compose_project.as_deref().unwrap_or("Standalone");
            for v in &c.volume_names {
                owners
                    .entry(v)
                    .or_default()
                    .push(format!("{owner} · {}", c.name));
            }
            if matches!(c.state.as_str(), "created" | "exited" | "dead") {
                let keep = if c.compose_project.is_some() {
                    Some("Stopped stack")
                } else if c.mounts_count > 0 {
                    Some("Has mounts")
                } else {
                    None
                };
                rows.push(PruneRow {
                    kind: "containers".into(),
                    id: c.id.clone(),
                    name: c.name.clone(),
                    owner: owner.into(),
                    keep: keep.map(str::to_string),
                });
            }
        }
        for v in volumes.volumes {
            let refs = owners.get(v.name.as_str());
            let owner = refs
                .map(|names| names.join(", "))
                .unwrap_or_else(|| project(&v.labels).unwrap_or("Unknown project").into());
            let reason = if v.usage_unknown {
                "References unknown"
            } else if v.in_use || refs.is_some() {
                "Mounted"
            } else {
                "Unattached · may contain data"
            };
            rows.push(PruneRow {
                kind: "volumes".into(),
                id: v.name.clone(),
                name: v.name,
                owner,
                keep: Some(reason.into()),
            });
        }
        for n in networks.networks {
            if n.built_in || !n.containers.is_empty() {
                continue;
            }
            let stack = project(&n.labels);
            let used = used_networks.contains(&n.name);
            let keep = if stack.is_some() || used {
                Some("Stack or container reference")
            } else if n.scope != "local" {
                Some("Non-local network")
            } else {
                None
            };
            rows.push(PruneRow {
                kind: "networks".into(),
                id: n.id,
                name: n.name,
                owner: stack.unwrap_or("Standalone").into(),
                keep: keep.map(str::to_string),
            });
        }
        for i in images.images {
            if !i.dangling {
                continue;
            }
            let users = users_by_image
                .get(i.id.as_str())
                .map(Vec::as_slice)
                .unwrap_or_default();
            let keep = if i.usage_unknown {
                Some("Usage unknown")
            } else if i.in_use || !users.is_empty() {
                Some("Referenced")
            } else if !i.repo_digests.is_empty() {
                Some("Digest reference")
            } else {
                None
            };
            rows.push(PruneRow {
                kind: "images".into(),
                id: i.id,
                name: i.short_id,
                owner: if users.is_empty() {
                    "Untagged".into()
                } else {
                    users.join(", ")
                },
                keep: keep.map(str::to_string),
            });
        }
        rows.retain(|r| scope == "system" || scope == r.kind);
        rows.sort_by(|a, b| (&a.kind, &a.id).cmp(&(&b.kind, &b.id)));
        let fingerprint = hex::encode(Sha256::digest(serde_json::to_vec(&(scope, target, &rows))?));
        Ok(PrunePlan { fingerprint, rows })
    }

    pub(crate) async fn apply_preview(
        &self,
        req: &ApplyPlan,
        target: &str,
    ) -> Result<SystemPruneResp> {
        let plan = self.preview(&req.scope, target).await?;
        if req.fingerprint != plan.fingerprint {
            return Err(Error::Conflict(
                "Docker resources changed. Review a new preview.".into(),
            ));
        }
        let mut report = SystemPruneResp {
            containers_deleted: vec![],
            images_deleted: vec![],
            networks_deleted: vec![],
            volumes_deleted: vec![],
            space_reclaimed_bytes: 0,
            errors: vec![],
        };
        for row in plan.rows.into_iter().filter(|r| r.keep.is_none()) {
            let (result, deleted) = match row.kind.as_str() {
                "containers" => (
                    self.remove_container(&row.id, false, false).await,
                    &mut report.containers_deleted,
                ),
                "networks" => (
                    self.remove_network(&row.id).await,
                    &mut report.networks_deleted,
                ),
                "images" => (
                    self.remove_image(&row.id, false).await,
                    &mut report.images_deleted,
                ),
                _ => continue,
            };
            match result {
                Ok(_) => deleted.push(row.id),
                Err(err) => report.errors.push(PrunePhaseError {
                    phase: row.name,
                    error: err.public_message(),
                }),
            }
        }
        resources::invalidate_usage_cache(self.socket_path());
        Ok(report)
    }
}
