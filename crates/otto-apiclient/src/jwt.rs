//! Signing: the tokens of a "Signed token (JWT)" login and what the scripts'
//! `pm.jwt.sign` and `pm.crypto.hmacSha256` need. One compact JWS out of a
//! payload that is already JSON text; nothing here reads or keeps a key.

use base64::engine::general_purpose::{GeneralPurpose, STANDARD, URL_SAFE_NO_PAD};
use base64::engine::{DecodePaddingMode, GeneralPurposeConfig};
use base64::{alphabet, Engine};
use ring::{hmac, rand::SystemRandom, signature};

/// Base64 as people paste it: with or without its padding.
const LENIENT: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new()
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(DecodePaddingMode::Indifferent),
);

/// Bytes of base64 text in the standard or the URL alphabet.
pub(crate) fn decode_base64(text: &str) -> Option<Vec<u8>> {
    let text: String = text
        .chars()
        .filter(|c| !c.is_ascii_whitespace() && *c != '=')
        .map(|c| match c {
            '-' => '+',
            '_' => '/',
            c => c,
        })
        .collect();
    LENIENT.decode(text).ok()
}

/// What of the key's text signs with HS256/384/512; `None`: it had to be
/// base64 and is not.
pub(crate) fn hmac_key(text: &str, encoding: &str) -> Option<Vec<u8>> {
    match encoding {
        "base64" => Some(STANDARD.encode(text).into_bytes()),
        "base64-decoded" => decode_base64(text),
        _ => Some(text.as_bytes().to_vec()),
    }
}

/// The HMAC of `data` for `HS256`, `HS384` or `HS512`.
pub(crate) fn hmac_sign(algorithm: &str, key: &[u8], data: &[u8]) -> Option<Vec<u8>> {
    let hash = match algorithm {
        "HS256" => hmac::HMAC_SHA256,
        "HS384" => hmac::HMAC_SHA384,
        "HS512" => hmac::HMAC_SHA512,
        _ => return None,
    };
    let key = hmac::Key::new(hash, key);
    Some(hmac::sign(&key, data).as_ref().to_vec())
}

/// `header.payload` of a token, ready to be signed.
pub(crate) fn signing_input(algorithm: &str, payload: &str) -> String {
    let header = format!(r#"{{"alg":"{algorithm}","typ":"JWT"}}"#);
    format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header),
        URL_SAFE_NO_PAD.encode(payload)
    )
}

/// A signed token over `payload` (JSON text). The errors never quote the key.
pub fn sign(
    algorithm: &str,
    key: &str,
    key_encoding: &str,
    payload: &str,
) -> Result<String, String> {
    let input = signing_input(algorithm, payload);
    let signature = match algorithm {
        "HS256" | "HS384" | "HS512" => {
            let key = hmac_key(key, key_encoding)
                .filter(|key| !key.is_empty())
                .ok_or("The key of the signed token is not base64.")?;
            hmac_sign(algorithm, &key, input.as_bytes()).unwrap_or_default()
        }
        "RS256" => rs256(key, input.as_bytes())?,
        "ES256" => es256(key, input.as_bytes())?,
        other => return Err(format!("A signed token can't use the algorithm '{other}'.")),
    };
    Ok(format!("{input}.{}", URL_SAFE_NO_PAD.encode(signature)))
}

/// The label and bytes of a PEM block, also when its line ends were lost.
fn pem(text: &str) -> Option<(String, Vec<u8>)> {
    let text = text.replace("\\n", "\n");
    let (_, rest) = text.split_once("-----BEGIN ")?;
    let (label, rest) = rest.split_once("-----")?;
    let (body, _) = rest.split_once("-----END ")?;
    Some((label.to_string(), decode_base64(body)?))
}

fn rs256(key: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    let pair = match pem(key) {
        Some((label, der)) if label == "PRIVATE KEY" => signature::RsaKeyPair::from_pkcs8(&der),
        Some((label, der)) if label == "RSA PRIVATE KEY" => signature::RsaKeyPair::from_der(&der),
        _ => {
            return Err(
                "RS256 signs with an RSA private key as PEM text (BEGIN PRIVATE KEY).".into(),
            )
        }
    }
    .map_err(|e| format!("The RSA private key can't be used: {e}."))?;
    let mut out = vec![0; pair.public().modulus_len()];
    pair.sign(
        &signature::RSA_PKCS1_SHA256,
        &SystemRandom::new(),
        data,
        &mut out,
    )
    .map_err(|_| "The token could not be signed with this RSA key.")?;
    Ok(out)
}

fn es256(key: &str, data: &[u8]) -> Result<Vec<u8>, String> {
    let der = match pem(key) {
        Some((label, der)) if label == "PRIVATE KEY" => der,
        _ => {
            return Err(
                "ES256 signs with a P-256 private key as PKCS#8 PEM text (BEGIN PRIVATE KEY)."
                    .into(),
            )
        }
    };
    let rng = SystemRandom::new();
    signature::EcdsaKeyPair::from_pkcs8(&signature::ECDSA_P256_SHA256_FIXED_SIGNING, &der, &rng)
        .map_err(|e| format!("The P-256 private key can't be used: {e}."))?
        .sign(&rng, data)
        .map(|signature| signature.as_ref().to_vec())
        .map_err(|_| "The token could not be signed with this P-256 key.".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Command, Stdio};

    /// Tokens written down from another library (Node's crypto).
    #[test]
    fn hmac_tokens_are_those_of_another_library() {
        for (algorithm, key, encoding, payload, token) in [
            // The key is the base64 text of the configured one.
            (
                "HS256",
                "an-invented-key-for-tests",
                "base64",
                r#"{"sub":"internal","exp":1766509500}"#,
                "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiJpbnRlcm5hbCIsImV4cCI6MTc2NjUwOTUwMH0.7JDdRkl1s7KfZtpPX-RgOv4erXZAOPMRTNSrqFhjx98",
            ),
            (
                "HS256",
                "secret",
                "text",
                r#"{"sub":"42","role":"support"}"#,
                "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiI0MiIsInJvbGUiOiJzdXBwb3J0In0.oO3z0sTOUahmQbznPk-w07tpHSob0xbISbYWccWLq34",
            ),
        ] {
            assert_eq!(sign(algorithm, key, encoding, payload).unwrap(), token);
        }
        assert!(sign("HS256", "%%", "base64-decoded", "{}").is_err());
        assert!(sign("none", "k", "text", "{}").is_err());
    }

    #[allow(clippy::disallowed_methods)] // a synchronous test: blocking is fine here
    fn openssl(dir: &std::path::Path, args: &str) -> bool {
        Command::new("openssl")
            .args(args.split(' '))
            .current_dir(dir)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    /// The DER form openssl reads, out of the two numbers of a JWS signature.
    fn ecdsa_der(raw: &[u8]) -> Vec<u8> {
        let number = |part: &[u8]| {
            let zeros = part.iter().take_while(|b| **b == 0).count();
            let mut body = part[zeros..].to_vec();
            if body.first().is_none_or(|b| *b >= 0x80) {
                body.insert(0, 0);
            }
            [vec![2, body.len() as u8], body].concat()
        };
        let body = [number(&raw[..32]), number(&raw[32..])].concat();
        [vec![0x30, body.len() as u8], body].concat()
    }

    /// RS256 and ES256 with a key made on the spot, checked by openssl.
    #[test]
    fn openssl_accepts_tokens_of_a_private_key() {
        let dir = tempfile::tempdir().unwrap();
        let at = dir.path();
        if !openssl(at, "version") {
            eprintln!("skipped: no openssl on this machine");
            return;
        }
        for (algorithm, make) in [
            ("RS256", "genpkey -algorithm RSA -pkeyopt rsa_keygen_bits:2048 -out key"),
            ("ES256", "genpkey -algorithm EC -pkeyopt ec_paramgen_curve:P-256 -pkeyopt ec_param_enc:named_curve -out key"),
        ] {
            assert!(openssl(at, make), "{algorithm}");
            assert!(openssl(at, "pkey -in key -pubout -out pub"));
            let key = std::fs::read_to_string(at.join("key")).unwrap();
            // Pasted into one line, too.
            for key in [key.clone(), key.replace('\n', "\\n")] {
                let token = sign(algorithm, &key, "text", r#"{"sub":"a"}"#).unwrap();
                let (input, signature) = token.rsplit_once('.').unwrap();
                let signature = decode_base64(signature).unwrap();
                let signature = match algorithm {
                    "ES256" => ecdsa_der(&signature),
                    _ => signature,
                };
                std::fs::write(at.join("input"), input).unwrap();
                std::fs::write(at.join("signature"), signature).unwrap();
                let check = "dgst -sha256 -verify pub -signature signature input";
                assert!(openssl(at, check), "{algorithm}");
                std::fs::write(at.join("input"), format!("{input}x")).unwrap();
                assert!(!openssl(at, check), "{algorithm} accepts anything");
            }
        }
        let error = sign("RS256", "not a key", "text", "{}").unwrap_err();
        assert!(!error.contains("not a key"), "{error}");
    }
}
