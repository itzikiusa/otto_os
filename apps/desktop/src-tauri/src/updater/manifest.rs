//! The existing release manifest is also consumed by older installed builds.
//! Verify both the archive and the exact signed version before staging.
use super::{is_newer_version, plugin_config, AppHandle};
use base64::{engine::general_purpose::STANDARD, Engine};
use minisign_verify::{PublicKey, Signature};
use serde_json::Value;

pub(super) fn target() -> &'static str {
    if cfg!(target_arch = "aarch64") {
        "darwin-aarch64"
    } else {
        "darwin-x86_64"
    }
}
#[derive(Clone)]
pub(super) struct Update {
    pub version: String,
    pub raw_json: Value,
    pub body: Option<String>,
    pub download_url: reqwest::Url,
    pub(super) signature: String,
    pubkey: String,
}
fn unpack(value: &str) -> Result<String, String> {
    let bytes = STANDARD
        .decode(value.trim())
        .map_err(|_| "invalid base64")?;
    String::from_utf8(bytes).map_err(|_| "invalid text".into())
}
impl Update {
    pub fn read(app: &AppHandle, raw_json: Value) -> Result<Option<Self>, String> {
        let cfg = plugin_config(app);
        let key = cfg["pubkey"].as_str().ok_or("missing update key")?;
        let version = raw_json["version"]
            .as_str()
            .ok_or("missing release version")?
            .strip_prefix('v')
            .unwrap_or_else(|| raw_json["version"].as_str().unwrap());
        let parsed = semver::Version::parse(version).map_err(|_| "invalid release version")?;
        if !parsed.build.is_empty() {
            return Err("ambiguous release version".into());
        }
        #[cfg(test)]
        let current = app
            .update_test
            .as_ref()
            .map(|v| v.1.as_str())
            .unwrap_or(env!("CARGO_PKG_VERSION"));
        #[cfg(not(test))]
        let current = env!("CARGO_PKG_VERSION");
        if !is_newer_version(version, current) {
            return Ok(None);
        }
        let platform = &raw_json["platforms"][target()];
        let download_url = platform["url"]
            .as_str()
            .ok_or("no download for this Mac")?
            .parse()
            .map_err(|_| "invalid download URL")?;
        let signature = platform["signature"]
            .as_str()
            .ok_or("missing signature")?
            .to_owned();
        Ok(Some(Self {
            version: version.into(),
            download_url,
            signature,
            pubkey: key.into(),
            body: raw_json["notes"].as_str().map(str::to_owned),
            raw_json,
        }))
    }
    pub fn verify(&self, bytes: &[u8]) -> Result<(), String> {
        let key = PublicKey::decode(&unpack(&self.pubkey)?).map_err(|e| e.to_string())?;
        let signature = Signature::decode(&unpack(&self.signature)?).map_err(|e| e.to_string())?;
        key.verify(bytes, &signature, false)
            .map_err(|e| e.to_string())?;
        let mut fields = signature
            .trusted_comment()
            .split('\t')
            .filter_map(|s| s.strip_prefix("version:"));
        if fields.next() != Some(self.version.as_str()) || fields.next().is_some() {
            return Err("signed version does not match the release".into());
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn release_manifest_requires_bound_version_and_platform() {
        let config = plugin_config(&AppHandle::default());
        assert_eq!(config["requireSignedVersion"], true);
        PublicKey::decode(&unpack(config["pubkey"].as_str().unwrap()).unwrap()).unwrap();
        let url = super::super::endpoint(&config).unwrap();
        assert_eq!(
            (url.scheme(), url.host_str()),
            ("https", Some("github.com"))
        );
        assert!(url
            .path()
            .ends_with("/releases/latest/download/latest.json"));
        let value = serde_json::json!({"version":"123.1.2","platforms":{}});
        assert!(Update::read(&AppHandle::default(), value).is_err());
    }
}
