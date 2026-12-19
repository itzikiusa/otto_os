//! Sign the update archive using the format understood by installed releases.
//! No private keys on the command line and no release credentials at build time.
use base64::{engine::general_purpose::STANDARD, Engine};
use minisign::{KeyAlgorithm, KeyPair, PublicKey, PublicKeyBox, SecretKey, SecretKeyBox};
use std::{
    env,
    fs::{File, OpenOptions},
    io::{BufReader, Read, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;

fn suffixed(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(suffix);
    name.into()
}

fn write_new(path: &Path, data: &str) -> Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(data.as_bytes())?;
    file.sync_all()?;
    Ok(())
}

fn generate(path: &Path) -> Result<()> {
    let public = suffixed(path, ".pub");
    if path.exists() || public.exists() {
        return Err("Choose a new key path. A key already exists.".into());
    }
    let pair = KeyPair::generate_encrypted_keypair(KeyAlgorithm::Ed25519, None)?;
    let private_box = pair.sk.to_box(None)?;
    let public_box = pair.pk.to_box()?;
    write_new(path, &STANDARD.encode(private_box.to_string()))?;
    write_new(&public, &STANDARD.encode(public_box.to_string()))?;
    Ok(())
}

fn decode(text: &str) -> Result<String> {
    Ok(String::from_utf8(STANDARD.decode(text.trim())?)?)
}

fn signature(
    public: &str,
    key: &SecretKey,
    version: &str,
    archive: &str,
    input: impl Read,
) -> Result<String> {
    let parsed = semver::Version::parse(version)?;
    if parsed.to_string() != version
        || !parsed.build.is_empty()
        || archive != format!("Otto_{version}_aarch64.app.tar.gz")
    {
        return Err("Archive name and release version must match.".into());
    }
    let public = PublicKey::from_box(PublicKeyBox::from_string(&decode(public)?)?)?;
    let now = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let trusted = format!("timestamp:{now}\tfile:{archive}\tversion:{version}");
    // Passing the configured public key also checks the signature before
    // writing it, so a release using the wrong signing key fails here.
    let signed = minisign::sign(
        Some(&public),
        key,
        input,
        Some(&trusted),
        Some("Otto update"),
    )?;
    Ok(STANDARD.encode(signed.to_string()))
}

fn open_key(private: &str, password: String) -> Result<SecretKey> {
    let stored = decode(private).map_err(|_| "Invalid update key encoding")?;
    let boxed = SecretKeyBox::from_string(&stored).map_err(|_| "Invalid update key")?;
    SecretKey::from_box(boxed, Some(password)).map_err(|_| "Could not open the update key".into())
}

fn sign(version: &str, path: &Path) -> Result<()> {
    let private = env::var("OTTO_UPDATE_PRIVATE_KEY").map_err(|_| "Update key is required")?;
    let password =
        env::var("OTTO_UPDATE_KEY_PASSWORD").map_err(|_| "Update key password is required")?;
    let secret = open_key(&private, password)?;
    let config: serde_json::Value =
        serde_json::from_str(include_str!("../../../apps/desktop/src-tauri/desktop.json"))?;
    let public = config["plugins"]["updater"]["pubkey"]
        .as_str()
        .ok_or("Missing application update key")?;
    let archive = path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or("Invalid archive name")?;
    let data = signature(
        public,
        &secret,
        version,
        archive,
        BufReader::new(File::open(path)?),
    )?;
    write_new(&suffixed(path, ".sig"), &data)
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    match args.as_slice() {
        [cmd, path] if cmd == "generate" => generate(Path::new(path)),
        [cmd, version, path] if cmd == "sign" => sign(version, Path::new(path)),
        _ => Err("Use generate <path> or sign <version> <archive>".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const ARCHIVE: &str = "Otto_1.2.3-rc.1_aarch64.app.tar.gz";
    const VERSION: &str = "1.2.3-rc.1";

    #[test]
    fn installed_updater_accepts_the_signed_archive_and_exact_version() {
        let keys = KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).unwrap();
        let public = STANDARD.encode(keys.pk.to_box().unwrap().to_string());
        let data = &b"fixture update archive"[..];
        let encoded = signature(&public, &keys.sk, VERSION, ARCHIVE, data).unwrap();
        let key = minisign_verify::PublicKey::decode(&decode(&public).unwrap()).unwrap();
        let signed = minisign_verify::Signature::decode(&decode(&encoded).unwrap()).unwrap();
        key.verify(data, &signed, false).unwrap();
        assert!(signed
            .trusted_comment()
            .ends_with(&format!("\tversion:{VERSION}")));
        assert!(signature(&public, &keys.sk, "1.2.3", ARCHIVE, data).is_err());
        let another = KeyPair::generate_unencrypted_keypair(KeyAlgorithm::Ed25519).unwrap();
        assert!(signature(&public, &another.sk, VERSION, ARCHIVE, data).is_err());
    }

    #[test]
    fn password_protected_box_round_trips_through_the_release_format() {
        // Exercise precisely the base64-wrapped minisign boxes stored by CI,
        // using an ephemeral pair. Do not read any environment credentials.
        let password = String::from("local release fixture");
        let keys =
            KeyPair::generate_encrypted_keypair(KeyAlgorithm::Ed25519, Some(password.clone()))
                .unwrap();
        let private = STANDARD.encode(keys.sk.to_box(None).unwrap().to_string());
        let public = STANDARD.encode(keys.pk.to_box().unwrap().to_string());
        let key = open_key(&private, password).unwrap();
        let data = &b"test bundle"[..];
        let encoded = signature(&public, &key, VERSION, ARCHIVE, data).unwrap();
        let verifier = minisign_verify::PublicKey::decode(&decode(&public).unwrap()).unwrap();
        let signed = minisign_verify::Signature::decode(&decode(&encoded).unwrap()).unwrap();
        verifier.verify(data, &signed, false).unwrap();
    }

    #[test]
    fn never_overwrites_an_existing_file() {
        let path = env::temp_dir().join(format!("otto-signer-test-{}.txt", std::process::id()));
        write_new(&path, "first").unwrap();
        assert!(write_new(&path, "second").is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "first");
        std::fs::remove_file(path).unwrap();
    }
}
