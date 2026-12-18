//! "Pin to current digest" for JX005 (design `jenkins-devops.md` §4 "Layer 2"):
//! a read-only registry lookup under otto-netguard `Strict` — public registries
//! only, anonymous pull tokens only. The language server stays offline; the
//! editor asks this route when the person picks the fix.
//!
//! `HEAD https://<registry>/v2/<repository>/manifests/<tag>` with the index and
//! manifest media types; a `401` with a `Bearer` challenge is answered with an
//! anonymous token from its realm (Docker Hub, GHCR, Quay, …), then retried.
//! The digest is the registry's `Docker-Content-Digest` (for a multi-arch
//! image, its index).

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use axum::extract::Query;
use axum::routing::get;
use axum::{Json, Router};
use otto_core::Error;
use reqwest::header::{ACCEPT, AUTHORIZATION, WWW_AUTHENTICATE};
use reqwest::StatusCode;
use serde::{Deserialize, Serialize};

use crate::http::ApiResult;
use crate::JenkinsCtx;

/// Largest anonymous-token answer read from a registry's token service (its
/// address comes from the registry's challenge, so from whoever named it).
const MAX_TOKEN_BODY: usize = 64 * 1024;

fn registry_client() -> Result<&'static reqwest::Client, Error> {
    static CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            otto_netguard::guarded_client_builder()
                .timeout(Duration::from_secs(15))
                .build()
                .map_err(|e| format!("registry client: {e}"))
        })
        .as_ref()
        .map_err(|e| Error::Internal(e.clone()))
}

/// The body of `resp`, refused past `cap` bytes.
async fn capped_body(mut resp: reqwest::Response, cap: usize) -> Result<Vec<u8>, String> {
    let mut body = Vec::new();
    while let Some(chunk) = resp.chunk().await.map_err(|e| e.to_string())? {
        if body.len() + chunk.len() > cap {
            return Err(format!("answered more than {} KiB", cap / 1024));
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

const MANIFEST_TYPES: &str = "application/vnd.oci.image.index.v1+json, application/vnd.docker.distribution.manifest.list.v2+json, application/vnd.docker.distribution.manifest.v2+json, application/vnd.oci.image.manifest.v1+json";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageRef {
    /// `registry-1.docker.io` for Docker Hub.
    pub registry: String,
    /// `library/node` for `node`.
    pub repository: String,
    pub tag: String,
    /// The reference without its tag, as written (`node`, `ghcr.io/o/app`).
    pub name: String,
}

/// Read `[registry/]repository[:tag]`; a reference with a digest is already pinned.
pub fn parse_ref(image: &str) -> Result<ImageRef, Error> {
    let image = image.trim();
    if image.is_empty() || image.contains('@') || image.chars().any(char::is_whitespace) {
        return Err(Error::Invalid(format!(
            "{image:?} is not an image reference without a digest."
        )));
    }
    let slash = image.rfind('/').map_or(0, |i| i + 1);
    let (name, tag) = match image[slash..].find(':') {
        Some(i) => (&image[..slash + i], &image[slash + i + 1..]),
        None => (image, "latest"),
    };
    let (first, rest) = name.split_once('/').unwrap_or(("", name));
    let explicit =
        !first.is_empty() && (first.contains('.') || first.contains(':') || first == "localhost");
    let (registry, repository) = match (explicit, first) {
        (true, "docker.io" | "index.docker.io") => {
            ("registry-1.docker.io".to_string(), rest.to_string())
        }
        (true, host) => (host.to_string(), rest.to_string()),
        (false, _) => ("registry-1.docker.io".to_string(), name.to_string()),
    };
    let repository = if registry == "registry-1.docker.io" && !repository.contains('/') {
        format!("library/{repository}")
    } else {
        repository
    };
    Ok(ImageRef {
        registry,
        repository,
        tag: tag.to_string(),
        name: name.to_string(),
    })
}

/// The `realm`, `service` and `scope` of a `Bearer` challenge.
pub fn bearer_challenge(header: &str) -> Option<Vec<(String, String)>> {
    let rest = header.trim().strip_prefix("Bearer ")?;
    let mut out = Vec::new();
    let mut s = rest;
    while let Some((k, v)) = s.split_once("=\"") {
        let (value, tail) = v.split_once('"')?;
        out.push((
            k.trim().trim_start_matches(',').trim().to_string(),
            value.to_string(),
        ));
        s = tail;
    }
    out.iter().any(|(k, _)| k == "realm").then_some(out)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PinnedImage {
    pub image: String,
    /// `sha256:…`
    pub digest: String,
    /// `<name>@<digest>` — what the fix writes.
    pub pinned: String,
}

/// The digest `image`'s registry reports for its tag now; `registry`: the host
/// a `docker.withRegistry` / `registryUrl` pulls it from (`<registry>/<image>`).
pub async fn digest(image: &str, registry: Option<&str>) -> Result<PinnedImage, Error> {
    let written = parse_ref(image)?;
    let r = match registry {
        Some(host)
            if host.is_empty()
                || !host
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || ".-:".contains(c)) =>
        {
            return Err(Error::Invalid(format!("{host:?} is not a registry host.")))
        }
        Some(host) => parse_ref(&format!("{host}/{}", image.trim()))?,
        None => written.clone(),
    };
    let url = format!(
        "https://{}/v2/{}/manifests/{}",
        r.registry, r.repository, r.tag
    );
    let refused = |e: String| Error::Invalid(format!("Otto does not look up {}: {e}", r.registry));
    otto_netguard::check_url(&url).await.map_err(refused)?;
    let client = registry_client()?;
    let unreachable =
        |e: reqwest::Error| Error::Upstream(format!("{} did not answer: {e}", r.registry));
    let mut resp = client
        .head(&url)
        .header(ACCEPT, MANIFEST_TYPES)
        .send()
        .await
        .map_err(unreachable)?;
    if resp.status() == StatusCode::UNAUTHORIZED {
        let challenge = resp
            .headers()
            .get(WWW_AUTHENTICATE)
            .and_then(|v| v.to_str().ok())
            .and_then(bearer_challenge)
            .ok_or_else(|| {
                Error::Upstream(format!(
                    "{} wants a login; Otto only reads public images.",
                    r.registry
                ))
            })?;
        let realm = challenge
            .iter()
            .find(|(k, _)| k == "realm")
            .map(|(_, v)| v.clone())
            .unwrap_or_default();
        otto_netguard::check_url(&realm).await.map_err(refused)?;
        let query: Vec<(String, String)> = challenge
            .into_iter()
            .filter(|(k, _)| k != "realm")
            .collect();
        let answer = client
            .get(&realm)
            .query(&query)
            .send()
            .await
            .map_err(unreachable)?
            .error_for_status()
            .map_err(|e| {
                Error::Upstream(format!(
                    "{} refused an anonymous pull token: {e}",
                    r.registry
                ))
            })?;
        let body = capped_body(answer, MAX_TOKEN_BODY)
            .await
            .map_err(|e| Error::Upstream(format!("{}'s token service {e}", r.registry)))?;
        let token: serde_json::Value = serde_json::from_slice(&body).map_err(|e| {
            Error::Upstream(format!(
                "{} sent a pull token that is not JSON: {e}",
                r.registry
            ))
        })?;
        let token = token["token"]
            .as_str()
            .or(token["access_token"].as_str())
            .unwrap_or_default()
            .to_string();
        resp = client
            .head(&url)
            .header(ACCEPT, MANIFEST_TYPES)
            .header(AUTHORIZATION, format!("Bearer {token}"))
            .send()
            .await
            .map_err(unreachable)?;
    }
    match resp.status() {
        s if s.is_success() => {}
        StatusCode::NOT_FOUND => {
            return Err(Error::NotFound(format!(
                "{image}: {} has no such image or tag.",
                r.registry
            )))
        }
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            return Err(Error::Upstream(format!(
                "{image} is private on {}; Otto only reads public images.",
                r.registry
            )))
        }
        s => {
            return Err(Error::Upstream(format!(
                "{} answered HTTP {s} for {image}.",
                r.registry
            )))
        }
    }
    let digest = resp
        .headers()
        .get("docker-content-digest")
        .and_then(|v| v.to_str().ok())
        .filter(|d| d.starts_with("sha256:"))
        .ok_or_else(|| {
            Error::Upstream(format!(
                "{} did not report a digest for {image}.",
                r.registry
            ))
        })?
        .to_string();
    Ok(PinnedImage {
        image: image.trim().to_string(),
        pinned: format!("{}@{digest}", written.name),
        digest,
    })
}

#[derive(Deserialize)]
struct DigestQuery {
    image: String,
    registry: Option<String>,
}

pub fn router() -> Router<Arc<dyn JenkinsCtx>> {
    Router::new().route("/jenkins/image-digest", get(image_digest))
}

async fn image_digest(Query(q): Query<DigestQuery>) -> ApiResult<Json<PinnedImage>> {
    Ok(Json(digest(&q.image, q.registry.as_deref()).await?))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A token service that answers 100 KiB is refused at 64 KiB; a normal
    /// answer reads whole.
    #[tokio::test]
    async fn a_token_answer_is_read_up_to_its_cap() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let mut buf = [0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let big = String::from_utf8_lossy(&buf[..n]).starts_with("GET /big ");
                let body = if big {
                    "x".repeat(100 * 1024)
                } else {
                    r#"{"token":"t"}"#.to_string()
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all((head + &body).as_bytes()).await;
            }
        });
        let get = |p: &str| reqwest::get(format!("http://127.0.0.1:{port}/{p}"));
        let e = capped_body(get("big").await.unwrap(), MAX_TOKEN_BODY)
            .await
            .unwrap_err();
        assert!(e.contains("more than 64 KiB"), "{e}");
        let ok = capped_body(get("small").await.unwrap(), MAX_TOKEN_BODY)
            .await
            .unwrap();
        assert_eq!(ok, br#"{"token":"t"}"#);
    }

    #[test]
    fn references_name_their_registry_repository_and_tag() {
        let r = |s: &str| {
            let r = parse_ref(s).unwrap();
            (r.registry, r.repository, r.tag, r.name)
        };
        let hub = "registry-1.docker.io".to_string();
        assert_eq!(
            r("node"),
            (
                hub.clone(),
                "library/node".into(),
                "latest".into(),
                "node".into()
            )
        );
        assert_eq!(
            r("node:latest"),
            (
                hub.clone(),
                "library/node".into(),
                "latest".into(),
                "node".into()
            )
        );
        assert_eq!(
            r("bitnami/kubectl:1.31"),
            (
                hub.clone(),
                "bitnami/kubectl".into(),
                "1.31".into(),
                "bitnami/kubectl".into()
            )
        );
        assert_eq!(
            r("docker.io/alpine"),
            (
                hub,
                "library/alpine".into(),
                "latest".into(),
                "docker.io/alpine".into()
            )
        );
        assert_eq!(
            r("registry.local:5000/team/app"),
            (
                "registry.local:5000".into(),
                "team/app".into(),
                "latest".into(),
                "registry.local:5000/team/app".into()
            )
        );
        assert_eq!(
            r("ghcr.io/o/app:v2"),
            (
                "ghcr.io".into(),
                "o/app".into(),
                "v2".into(),
                "ghcr.io/o/app".into()
            )
        );
        assert!(parse_ref("node@sha256:abc").is_err());
        assert!(parse_ref("").is_err());
    }

    #[test]
    fn a_bearer_challenge_names_realm_service_and_scope() {
        let c = bearer_challenge(r#"Bearer realm="https://auth.docker.io/token",service="registry.docker.io",scope="repository:library/node:pull""#).unwrap();
        assert_eq!(
            c,
            [
                (
                    "realm".to_string(),
                    "https://auth.docker.io/token".to_string()
                ),
                ("service".to_string(), "registry.docker.io".to_string()),
                (
                    "scope".to_string(),
                    "repository:library/node:pull".to_string()
                ),
            ]
        );
        assert!(bearer_challenge("Basic realm=\"x\"").is_none());
    }

    #[tokio::test]
    async fn private_and_local_registries_are_refused_before_any_request() {
        let e = digest("127.0.0.1:5000/app", None).await.unwrap_err();
        assert!(
            e.to_string()
                .contains("Otto does not look up 127.0.0.1:5000"),
            "{e}"
        );
        // The registry of a withRegistry / registryUrl: the image is looked up there.
        let e = digest("team/app", Some("127.0.0.1:5000"))
            .await
            .unwrap_err();
        assert!(
            e.to_string()
                .contains("Otto does not look up 127.0.0.1:5000"),
            "{e}"
        );
        let e = digest("team/app", Some("evil.example/x?"))
            .await
            .unwrap_err();
        assert!(e.to_string().contains("is not a registry host"), "{e}");
    }

    /// Network: `cargo test -p otto-jenkins --lib registry -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn docker_hub_reports_the_digest_of_a_tag() {
        let p = digest("alpine:3.20", None).await.unwrap();
        assert!(
            p.digest.starts_with("sha256:") && p.digest.len() == 71,
            "{p:?}"
        );
        assert_eq!(p.pinned, format!("alpine@{}", p.digest));
        // Inside docker.withRegistry('https://quay.io'): quay's digest, written as named.
        let q = digest("prometheus/busybox", Some("quay.io")).await.unwrap();
        assert!(q.pinned.starts_with("prometheus/busybox@sha256:"), "{q:?}");
        eprintln!("quay.io prometheus/busybox: {}", q.digest);
        eprintln!(
            "Docker Hub prometheus/busybox: {}",
            digest("prometheus/busybox", None)
                .await
                .map_or_else(|e| e.to_string(), |p| p.digest)
        );
    }
}
