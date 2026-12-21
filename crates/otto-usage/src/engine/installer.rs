//! Trust GitHub's HTTPS release metadata for ClickHouse/ClickHouse. Only the
//! asset ID, byte count and SHA-256 enter the download path. Never run an
//! installer script, unpack an archive, or overwrite an existing executable.

use std::path::Path;
use std::time::Duration;

use futures_util::{Stream, StreamExt};
use otto_core::{Error, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tempfile::TempDir;
use tokio::io::AsyncWriteExt;

const RELEASES: &str = "https://api.github.com/repos/ClickHouse/ClickHouse/releases";
const MAX_BINARY: u64 = 1024 * 1024 * 1024;

impl super::UsageEngine {
    /// Until the download completes a cancelled request simply drops its
    /// staging directory. Once activation starts, finish or roll back even
    /// if the client disconnects while the old server is stopping.
    pub async fn install_clickhouse<F, Fut>(self: &std::sync::Arc<Self>, persist: F) -> Result<()>
    where
        F: FnOnce(crate::types::UsageConfig) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<()>> + Send + 'static,
    {
        static INSTALL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
        let guard = INSTALL
            .try_lock()
            .map_err(|_| Error::Conflict("ClickHouse installation is already running.".into()))?;
        let staged = download(&self.data_dir.join("bin")).await?;
        let engine = self.clone();
        tokio::spawn(async move {
            let _install = guard;
            let _activation = engine.reinit_lock.lock().await;
            let previous = engine.config();
            let path = staged.path().join("clickhouse");
            let mut next = previous.clone();
            next.enabled = true;
            next.clickhouse_path = Some(
                path.to_str()
                    .ok_or_else(|| Error::Invalid("ClickHouse path requires UTF-8.".into()))?
                    .into(),
            );
            engine.reinit_locked(next.clone()).await;
            let result = if engine.available() {
                persist(next).await
            } else {
                Err(Error::Upstream(
                    "ClickHouse failed to start. Check the local engine logs before retrying."
                        .into(),
                ))
            };
            if let Err(error) = result {
                if engine.reinit_locked(previous).await {
                    engine.recovery.notify.notify_one();
                }
                return Err(error);
            }
            let _ = staged.keep();
            Ok(())
        })
        .await
        .map_err(|_| Error::internal_public("ClickHouse activation was interrupted."))?
    }
}

#[derive(Deserialize)]
struct Release {
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    id: u64,
    name: String,
    size: u64,
    digest: Option<String>,
}

impl Release {
    fn select(self, name: &str) -> Result<Asset> {
        let invalid = || {
            Error::Upstream(
                "ClickHouse verification unavailable. Use an existing binary or retry later."
                    .into(),
            )
        };
        let asset = self
            .assets
            .into_iter()
            .find(|a| a.name == name)
            .ok_or_else(invalid)?;
        if self.draft
            || self.prerelease
            || asset.id == 0
            || !(1..=MAX_BINARY).contains(&asset.size)
            || !asset
                .digest
                .as_deref()
                .and_then(|d| d.strip_prefix("sha256:"))
                .is_some_and(|d| d.len() == 64 && d.bytes().all(|b| b.is_ascii_hexdigit()))
        {
            return Err(invalid());
        }
        Ok(asset)
    }
}

fn network_error() -> Error {
    Error::Upstream(
        "Couldn’t download ClickHouse from GitHub. Check your connection and retry.".into(),
    )
}

fn storage_error(_: std::io::Error) -> Error {
    Error::internal_public(
        "Couldn’t stage ClickHouse. Check free space and Otto’s data directory permissions.",
    )
}

pub(super) async fn download(bin_dir: &Path) -> Result<TempDir> {
    let name = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "clickhouse-macos-aarch64",
        ("macos", "x86_64") => "clickhouse-macos",
        _ => {
            return Err(Error::Invalid(
                "Automatic installation requires macOS. Use an existing binary.".into(),
            ))
        }
    };
    let client = otto_netguard::guarded_client_builder()
        .https_only(true)
        .no_proxy()
        .user_agent("Otto-Usage")
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(600))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|_| network_error())?;
    let manifest = client
        .get(format!("{RELEASES}/latest"))
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|_| network_error())?;
    if manifest.status() != reqwest::StatusCode::OK {
        return Err(network_error());
    }
    let bytes = otto_netguard::read_bytes_capped(manifest, 1024 * 1024)
        .await
        .map_err(|_| network_error())?;
    let release: Release = serde_json::from_slice(&bytes).map_err(|_| network_error())?;
    let asset = release.select(name)?;
    let mut response = client
        .get(format!("{RELEASES}/assets/{}", asset.id))
        .header(reqwest::header::ACCEPT, "application/octet-stream")
        .send()
        .await
        .map_err(|_| network_error())?;
    // Only the fixed GitHub asset endpoint can redirect, and only to its CDN.
    if response.status().is_redirection() {
        let cdn = response
            .headers()
            .get(reqwest::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .and_then(|s| reqwest::Url::parse(s).ok())
            .filter(allowed_cdn)
            .ok_or_else(network_error)?;
        response = client.get(cdn).send().await.map_err(|_| network_error())?;
    }
    if response.status() != reqwest::StatusCode::OK {
        return Err(network_error());
    }
    stage(bin_dir, &asset, response.bytes_stream()).await
}

fn allowed_cdn(url: &reqwest::Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(
            url.host_str(),
            Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
        )
}

/// A private directory owns even a fully verified file until activation
/// succeeds. Dropping this future at any await cleans up its own files.
async fn stage<B: AsRef<[u8]>, E>(
    dir: &Path,
    asset: &Asset,
    chunks: impl Stream<Item = std::result::Result<B, E>>,
) -> Result<TempDir> {
    tokio::fs::create_dir_all(dir)
        .await
        .map_err(storage_error)?;
    if !tokio::fs::symlink_metadata(dir)
        .await
        .map_err(storage_error)?
        .is_dir()
    {
        return Err(Error::Invalid(
            "Otto’s bin directory must be a real directory.".into(),
        ));
    }
    let mut builder = tempfile::Builder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let staging = builder
        .prefix("clickhouse-")
        .tempdir_in(dir)
        .map_err(storage_error)?;
    let path = staging.path().join("clickhouse");
    let mut file = tokio::fs::File::create_new(&path)
        .await
        .map_err(storage_error)?;
    let mut digest = Sha256::new();
    let mut length = 0u64;
    futures_util::pin_mut!(chunks);
    while let Some(chunk) = chunks.next().await {
        let bytes = chunk.map_err(|_| network_error())?;
        let bytes = bytes.as_ref();
        length = length.saturating_add(bytes.len() as u64);
        if length > asset.size {
            return Err(Error::Upstream(
                "ClickHouse exceeded its published size.".into(),
            ));
        }
        digest.update(bytes);
        file.write_all(bytes).await.map_err(storage_error)?;
    }
    let mut actual = String::from("sha256:");
    for byte in digest.finalize() {
        use std::fmt::Write;
        write!(&mut actual, "{byte:02x}").expect("writing to a string");
    }
    if length != asset.size
        || !asset
            .digest
            .as_deref()
            .is_some_and(|d| d.eq_ignore_ascii_case(&actual))
    {
        return Err(Error::Upstream(
            "ClickHouse failed SHA-256 or size verification. Installation stopped.".into(),
        ));
    }
    file.flush().await.map_err(storage_error)?;
    file.sync_all().await.map_err(storage_error)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o500))
            .await
            .map_err(storage_error)?;
    }
    Ok(staging)
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::stream;

    fn fixture() -> Asset {
        Asset {
            id: 42,
            name: "clickhouse-macos".into(),
            size: 3,
            digest: Some(
                "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".into(),
            ),
        }
    }

    #[test]
    fn release_requires_a_digest_and_the_requested_architecture() {
        let release = |a| Release {
            draft: false,
            prerelease: false,
            assets: vec![a],
        };
        assert!(release(fixture())
            .select("clickhouse-macos-aarch64")
            .is_err());
        assert!(release(Asset {
            digest: None,
            ..fixture()
        })
        .select("clickhouse-macos")
        .is_err());
        assert!(release(fixture()).select("clickhouse-macos").is_ok());
        for url in [
            "https://example.org",
            "http://objects.githubusercontent.com",
            "https://objects.githubusercontent.com.example.org",
        ] {
            assert!(!allowed_cdn(&url.parse().unwrap()));
        }
        assert!(allowed_cdn(
            &"https://release-assets.githubusercontent.com/asset"
                .parse()
                .unwrap()
        ));
    }

    #[tokio::test]
    async fn mismatch_and_cancellation_preserve_installed_binary() {
        let dir = tempfile::tempdir().unwrap();
        let installed = dir.path().join("clickhouse");
        std::fs::write(&installed, b"old").unwrap();
        for bad in ["ab!", "ab", "abcd"] {
            let input = stream::iter([Ok::<_, ()>(bad)]);
            assert!(stage(dir.path(), &fixture(), input).await.is_err());
        }

        // Cancel only after the first chunk has been written to disk.
        let (started, ready) = tokio::sync::oneshot::channel();
        let chunks = stream::iter([Ok::<_, ()>("a")]).chain(stream::once(async move {
            started.send(()).unwrap();
            std::future::pending().await
        }));
        let asset = fixture();
        let mut work = Box::pin(stage(dir.path(), &asset, chunks));
        tokio::select! {
            result = &mut work => panic!("unexpected completion: {result:?}"),
            result = ready => result.unwrap(),
        }
        drop(work);
        assert_eq!(std::fs::read(&installed).unwrap(), b"old");
        let mut files = tokio::fs::read_dir(dir.path()).await.unwrap();
        assert_eq!(files.next_entry().await.unwrap().unwrap().path(), installed);
        assert!(files.next_entry().await.unwrap().is_none());

        let valid = stream::iter([Ok::<_, ()>("a"), Ok("bc")]);
        let staged = stage(dir.path(), &asset, valid).await.unwrap();
        assert_eq!(
            std::fs::read(staged.path().join("clickhouse")).unwrap(),
            b"abc"
        );
        assert_eq!(std::fs::read(&installed).unwrap(), b"old");
    }
}
