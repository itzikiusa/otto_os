//! Small projections only. Never forward raw image configuration, health probe
//! output, event attributes or process command lines to diagnostics.
use super::{
    encode_query_component,
    parse::string_array,
    transport::{check_status, DEFAULT_TIMEOUT},
    validate_id, validate_image_ref, DockerClient, API_PREFIX,
};
use crate::types::{
    ContainerInsights, DiskUsage, EngineEvents, LayerSharing, PortMapping, PortOwner,
};
use futures_util::{stream, StreamExt};
use hyper::Method;
use otto_core::{Error, Result};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

pub(super) async fn host_memory() -> Option<u64> {
    static MEMORY: tokio::sync::OnceCell<Option<u64>> = tokio::sync::OnceCell::const_new();
    *MEMORY
        .get_or_init(|| async {
            let result = tokio::time::timeout(
                Duration::from_secs(1),
                tokio::process::Command::new("/usr/sbin/sysctl")
                    .args(["-n", "hw.memsize"])
                    .kill_on_drop(true)
                    .output(),
            )
            .await
            .ok()?
            .ok()?;
            std::str::from_utf8(&result.stdout)
                .ok()?
                .trim()
                .parse()
                .ok()
        })
        .await
}

impl DockerClient {
    pub(crate) fn engine_target(&self, name: &str, info: &Value) -> String {
        let mut sum = Sha256::new();
        sum.update(name);
        sum.update([0]);
        sum.update(self.socket_path().as_os_str().as_encoded_bytes());
        sum.update([0]);
        sum.update(info["ID"].as_str().unwrap_or_default());
        hex::encode(sum.finalize())
    }

    pub(crate) async fn verify_target(
        &self,
        name: &str,
        expected: &str,
        fresh: bool,
    ) -> Result<()> {
        let info = if fresh {
            self.raw_info().await.map(std::sync::Arc::new)
        } else {
            self.fetch_info_cached().await.info
        };
        if !info.is_some_and(|i| self.engine_target(name, &i) == expected) {
            return Err(Error::Conflict(
                "Docker engine changed or disconnected. Refresh and review the target again."
                    .into(),
            ));
        }
        Ok(())
    }

    pub(crate) async fn events(&self, since: u64) -> Result<EngineEvents> {
        let until = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
            .saturating_sub(1);
        let start = since.clamp(until.saturating_sub(60), until);
        let path=format!("{API_PREFIX}/events?since={start}&until={until}&filters=%7B%22type%22%3A%5B%22container%22%5D%7D");
        let raw = self
            .request(
                Method::GET,
                &path,
                None,
                true,
                Duration::from_secs(4),
                1024 * 1024,
            )
            .await?;
        check_status(&raw)?;
        let mut changed = Vec::new();
        let mut missed = start != since || raw.truncated;
        for (index, line) in raw
            .body
            .split(|b| *b == b'\n')
            .filter(|s| !s.is_empty())
            .enumerate()
        {
            if index >= 255 {
                missed = true;
                break;
            }
            let Ok(v) = serde_json::from_slice::<Value>(line) else {
                missed = true;
                continue;
            };
            let action = v["Action"].as_str().unwrap_or_default();
            if action.starts_with("exec_") {
                continue;
            }
            if let Some(id) = v
                .pointer("/Actor/ID")
                .or_else(|| v.get("id"))
                .and_then(Value::as_str)
            {
                changed.push(id.to_string());
            } else {
                missed = true;
            }
        }
        Ok(EngineEvents {
            until,
            changed,
            missed,
        })
    }

    pub(crate) async fn disk(&self) -> Result<DiskUsage> {
        let v: Value = self
            .get_json(
                &format!("{API_PREFIX}/system/df?type=container&type=volume"),
                true,
                DEFAULT_TIMEOUT,
            )
            .await?;
        let sizes = |kind: &str, key: &str, path: &str| {
            v[kind]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|r| Some((r[key].as_str()?.to_owned(), r.pointer(path)?.as_u64()?)))
                .collect()
        };
        Ok(DiskUsage {
            layers: sizes("Containers", "Id", "/SizeRw"),
            volumes: sizes("Volumes", "Name", "/UsageData/Size"),
        })
    }

    pub(crate) async fn insights(&self, id: &str) -> Result<ContainerInsights> {
        validate_id("container id", id)?;
        let v: Value = self
            .get_json(
                &format!(
                    "{API_PREFIX}/containers/{}/json",
                    encode_query_component(id)
                ),
                true,
                DEFAULT_TIMEOUT,
            )
            .await?;
        let d = super::parse::parse_container_detail(&v, false, None);
        if id != d.id {
            return Err(Error::Conflict(
                "Refresh to inspect the full container ID.".into(),
            ));
        }
        let overrides = async {
            validate_image_ref(&d.image_id).ok()?;
            let base: Value = self
                .get_json(
                    &format!(
                        "{API_PREFIX}/images/{}/json",
                        encode_query_component(&d.image_id)
                    ),
                    true,
                    DEFAULT_TIMEOUT,
                )
                .await
                .ok()?;
            let env = string_array(&base["Config"], "Env");
            Some(
                string_array(&v["Config"], "Env")
                    .into_iter()
                    .filter(|s| !env.contains(s))
                    .filter_map(|s| s.split_once('=').map(|(k, _)| k.to_owned()))
                    .collect(),
            )
        };
        let (overrides, listeners, tag) =
            tokio::join!(overrides, listeners(&d.ports), self.inspect_image(&d.image));
        Ok(ContainerInsights {
            id: d.id,
            overrides,
            listeners,
            current_image: tag.ok().map(|img| img.id),
        })
    }

    pub(crate) async fn layer_sharing(&self, id: &str) -> Result<LayerSharing> {
        let image = self.inspect_image(id).await?;
        if image.id != id {
            return Err(Error::Conflict(
                "Image changed. Refresh the image list.".into(),
            ));
        }
        let others: Vec<_> = self
            .list_images()
            .await?
            .images
            .into_iter()
            .filter(|i| i.id != id)
            .collect();
        let mut unknown = others.len().saturating_sub(64);
        let mut shared = BTreeMap::<String, Vec<String>>::new();
        let mut reads = stream::iter(others.into_iter().take(64))
            .map(|i| async move {
                let details = self.inspect_image(&i.id).await.ok()?;
                Some((
                    i.repo_tags.first().cloned().unwrap_or(i.short_id),
                    details.layers,
                ))
            })
            .buffer_unordered(4);
        while let Some(result) = reads.next().await {
            let Some((name, layers)) = result else {
                unknown += 1;
                continue;
            };
            for layer in layers {
                if image.layers.contains(&layer) {
                    shared.entry(layer).or_default().push(name.clone());
                }
            }
        }
        Ok(LayerSharing {
            id: image.id,
            shared,
            total: image.layers.len(),
            unknown,
        })
    }
}

async fn listeners(ports: &[PortMapping]) -> Option<Vec<PortOwner>> {
    let mut cmd = tokio::process::Command::new("/usr/sbin/lsof");
    cmd.args(["-nP", "-FpcPn"]);
    let mut count = 0;
    for p in ports {
        if let Some(port) = p.public_port {
            if !matches!(p.protocol.as_str(), "tcp" | "udp") {
                continue;
            }
            cmd.arg(format!("-i{}:{port}", p.protocol));
            count += 1;
            if count == 64 {
                break;
            }
        }
    }
    if count == 0 {
        return Some(vec![]);
    }
    cmd.arg("-sTCP:LISTEN");
    let out = tokio::time::timeout(Duration::from_secs(2), cmd.kill_on_drop(true).output())
        .await
        .ok()?
        .ok()?;
    if !out.status.success() && out.stdout.is_empty() {
        return None;
    }
    Some(parse_listeners(
        &String::from_utf8_lossy(&out.stdout),
        ports,
    ))
}

fn parse_listeners(output: &str, ports: &[PortMapping]) -> Vec<PortOwner> {
    let mut owners = Vec::new();
    let (mut pid, mut process, mut protocol) = (0, "", String::new());
    for line in output.lines() {
        if let Some(p) = line.strip_prefix('p') {
            pid = p.parse().unwrap_or_default();
            process = "";
            protocol.clear();
        }
        if let Some(c) = line.strip_prefix('c') {
            process = c;
        }
        if let Some(p) = line.strip_prefix('P') {
            protocol = p.to_ascii_lowercase();
        }
        if let Some(binding) = line.strip_prefix('n').filter(|s| !s.contains("->")) {
            let Some(port) = binding.rsplit(':').next().and_then(|s| s.parse().ok()) else {
                continue;
            };
            if pid != 0
                && ports
                    .iter()
                    .any(|p| p.public_port == Some(port) && p.protocol == protocol)
            {
                owners.push(PortOwner {
                    pid,
                    port,
                    process: process.into(),
                    protocol: protocol.clone(),
                    binding: binding.into(),
                });
            }
        }
    }
    owners
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn map_only_matching_listener_protocols_and_ports() {
        let ports = vec![PortMapping {
            ip: None,
            private_port: 80,
            public_port: Some(8080),
            protocol: "tcp".into(),
            url: None,
        }];
        let data = "p42\ncDocker\nPTCP\nn*:8080\nn*:80\np46\ncOther\nPUDP\nn*:8080\n";
        let owners = parse_listeners(data, &ports);
        assert_eq!(owners.len(), 1);
        assert_eq!(owners[0].pid, 42);
    }
}
