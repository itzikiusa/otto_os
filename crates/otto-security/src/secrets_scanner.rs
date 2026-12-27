//! Fast, deterministic, zero-external-binary native secret detector.
//!
//! Runs alongside Gitleaks and Trivy whenever [`Check::Secret`] is enabled:
//! - Catches secret families frequently missed by single scanners (PEM private
//!   key headers, hardcoded `AKIA`/`ASIA` AWS keys in assignments, hardcoded JWT
//!   signing secrets in `jwt.sign`/`jwt.encode`/`SignedString`/HMAC calls,
//!   compact Bearer JWTs, DB URIs with embedded passwords, Stripe/GitHub/OpenAI/
//!   Anthropic/Slack/Google/Twilio/SendGrid/npm/PyPI/GitLab/Vault/Shopify/Square
//!   tokens, and high-entropy assigned credentials).
//! - Uses `LazyLock<AhoCorasick>` multi-pattern prefiltering + exact structural
//!   validation + Shannon entropy scoring + placeholder/test-value suppression.
//! - **Security invariant:** raw secret values are NEVER persisted in finding
//!   titles, descriptions, fixes, rules, or fingerprints.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use std::time::Instant;

use aho_corasick::{AhoCorasick, AhoCorasickBuilder, MatchKind};
use base64::Engine as _;
use ignore::WalkBuilder;
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::engine::BASE_EXCLUDED_DIRS;
use crate::governor::cancelled;
use crate::report::relative_path;
use crate::{
    Check, EngineRun, EngineVersion, Finding, ScanMetrics, ScanMode, ScanSettings, Severity,
};

pub const ENGINE_NAME: &str = "otto-secrets";
pub const ENGINE_VERSION: &str = "1.1.0";

const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024;
const MAX_LINE_BYTES: usize = 16 * 1024;

const SKIP_FILENAMES: &[&str] = &[
    "package-lock.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "cargo.lock",
    "go.sum",
    "poetry.lock",
    "pipfile.lock",
    "composer.lock",
    "gemfile.lock",
];

const SKIP_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "ico", "bmp", "tiff", "svg", "woff", "woff2", "ttf",
    "otf", "eot", "mp3", "mp4", "wav", "mov", "avi", "mkv", "pdf", "zip", "tar", "gz", "bz2", "xz",
    "7z", "rar", "jar", "war", "class", "pyc", "pyo", "so", "dylib", "dll", "exe", "bin", "wasm",
    "o", "a", "map", "lock", "sqlite", "db",
];

const DOC_EXTENSIONS: &[&str] = &["md", "mdx", "rst", "adoc", "txt"];

/// Compute Shannon entropy (bits per byte) of `s` without heap allocation.
pub fn shannon_entropy(s: &str) -> f64 {
    let bytes = s.as_bytes();
    if bytes.is_empty() {
        return 0.0;
    }
    let mut counts = [0u32; 256];
    for &b in bytes {
        counts[b as usize] += 1;
    }
    let len = bytes.len() as f64;
    let mut entropy = 0.0;
    for &count in &counts {
        if count > 0 {
            let p = f64::from(count) / len;
            entropy -= p * p.log2();
        }
    }
    entropy
}

/// Returns `true` when `value` is clearly a placeholder, template, redacted
/// marker, or low-complexity dummy string rather than a real credential.
pub fn is_placeholder_value(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();

    // Template / interpolation / env-var expressions.
    if trimmed.starts_with("${")
        || trimmed.starts_with("{{")
        || trimmed.starts_with("<%")
        || (trimmed.starts_with('<') && trimmed.ends_with('>') && trimmed.len() <= 64)
        || trimmed.starts_with("$ENV")
        || trimmed.starts_with("process.env")
        || trimmed.starts_with("os.environ")
        || trimmed.starts_with("os.getenv")
        || trimmed.starts_with("std::env::")
        || trimmed.contains("${")
        || trimmed.contains("{{")
        || lower == "%s"
        || lower == "{password}"
        || lower == "{secret}"
    {
        return true;
    }

    // Well-known AWS / cloud documentation examples.
    if trimmed == "AKIAIOSFODNN7EXAMPLE"
        || trimmed == "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"
        || lower.ends_with("example")
        || lower.ends_with("examplekey")
    {
        return true;
    }

    // Explicit placeholder / test / redaction keywords.
    const PLACEHOLDER_MARKERS: &[&str] = &[
        "example",
        "changeme",
        "change_me",
        "change-me",
        "placeholder",
        "your_key",
        "your-key",
        "your_secret",
        "your-secret",
        "your_token",
        "your-token",
        "your_api",
        "your-api",
        "your_password",
        "your-password",
        "insert_here",
        "insert-here",
        "replace_me",
        "replace-me",
        "replace_with",
        "replace-with",
        "redacted",
        "dummy",
        "fake_key",
        "fake-key",
        "fake_secret",
        "fake-secret",
        "fake_token",
        "sample_key",
        "sample-key",
        "sample_secret",
        "not_a_secret",
        "not-a-secret",
        "notasecret",
        "test_key",
        "test-key",
        "test_secret",
        "test-secret",
        "mock_key",
        "mock_secret",
        "mock_token",
        "loremipsum",
        "todo_replace",
        "fixme",
    ];
    if PLACEHOLDER_MARKERS.iter().any(|m| lower.contains(m)) {
        return true;
    }

    // Exact dummy words.
    if matches!(
        lower.as_str(),
        "xxx"
            | "xxxx"
            | "xxxxx"
            | "xxxxxx"
            | "secret"
            | "password"
            | "passwd"
            | "pass"
            | "token"
            | "apikey"
            | "api_key"
            | "none"
            | "null"
            | "undefined"
            | "true"
            | "false"
            | "test"
            | "testing"
            | "dev"
            | "development"
            | "local"
            | "localhost"
            | "default"
            | "admin"
            | "root"
            | "postgres"
            | "mysql"
            | "redis"
            | "guest"
            | "1234"
            | "12345"
            | "123456"
            | "12345678"
            | "abcdef"
            | "abcdefg"
            | "abcdefgh"
    ) {
        return true;
    }

    // Long runs of identical characters (`xxxxxxx`, `00000000`, `********`, `aaaaaaaa`).
    let bytes = trimmed.as_bytes();
    let mut run = 1usize;
    let mut max_run = 1usize;
    let mut freq = [0u32; 256];
    freq[bytes[0] as usize] = 1;
    for i in 1..bytes.len() {
        freq[bytes[i] as usize] += 1;
        if bytes[i].eq_ignore_ascii_case(&bytes[i - 1]) {
            run += 1;
            max_run = max_run.max(run);
        } else {
            run = 1;
        }
    }
    if max_run >= 6 {
        return true;
    }
    let max_freq = *freq.iter().max().unwrap_or(&0) as usize;
    if bytes.len() >= 8 && max_freq * 100 / bytes.len() >= 55 {
        return true;
    }

    // Monotonic placeholder sequences (`0123456789...`, `abcdefghij...`).
    if lower.contains("0123456789") || lower.contains("abcdefghij") || lower.contains("xxxxxxxx") {
        return true;
    }

    false
}

fn is_uuid_like(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() == 36
        && b[8] == b'-'
        && b[13] == b'-'
        && b[18] == b'-'
        && b[23] == b'-'
        && b.iter()
            .enumerate()
            .all(|(i, c)| matches!(i, 8 | 13 | 18 | 23) || c.is_ascii_hexdigit())
}

fn is_url_or_path(s: &str) -> bool {
    let lower = s.to_ascii_lowercase();
    if lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("file://")
        || lower.starts_with("ws://")
        || lower.starts_with("wss://")
        || s.starts_with("./")
        || s.starts_with("../")
        || s.starts_with("/usr/")
        || s.starts_with("/etc/")
        || s.starts_with("/var/")
        || s.starts_with("/opt/")
        || s.starts_with("/home/")
        || s.starts_with("/Users/")
    {
        return true;
    }
    // HTTP/REST route templates & Unix/API paths like `"/bonus/:version/login/:brand_id"` or
    // `"/api/v1/auth/tokens/{id}"`: leading `/`, at least 2 path segments, and only URL-path
    // characters (no raw base64/token ambiguity because real keys never start with `/` + route segments).
    s.starts_with('/')
        && s.bytes().filter(|&b| b == b'/').count() >= 2
        && s.bytes().all(|b| {
            b.is_ascii_alphanumeric()
                || matches!(b, b'/' | b':' | b'-' | b'_' | b'.' | b'{' | b'}' | b'*')
        })
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn has_left_boundary(bytes: &[u8], start: usize) -> bool {
    start == 0 || !is_word_byte(bytes[start - 1])
}

fn has_right_boundary(bytes: &[u8], end: usize) -> bool {
    end >= bytes.len() || !is_word_byte(bytes[end])
}

fn take_while(bytes: &[u8], start: usize, pred: impl Fn(&u8) -> bool) -> usize {
    let mut i = start;
    while i < bytes.len() && pred(&bytes[i]) {
        i += 1;
    }
    i
}

#[derive(Debug, Clone, Copy)]
enum PrefixKind {
    PemBegin,
    AwsKey,
    GitHubClassic,
    GitHubFineGrained,
    StripeLive,
    StripeWebhook,
    StripeTest,
    OpenAiModern,
    Anthropic,
    OpenAiLegacy,
    SlackToken,
    SlackWebhook,
    GoogleApiKey,
    GoogleOAuth,
    SendGrid,
    JwtCompact,
    DbUri,
    NpmToken,
    PyPiToken,
    GitLabToken,
    DigitalOcean,
    HuggingFace,
    VaultToken,
    ShopifyToken,
    SquareToken,
    BitbucketAppPassword,
    AtlassianApiToken,
}

const PREFIX_PATTERNS: &[(&str, PrefixKind)] = &[
    ("-----BEGIN ", PrefixKind::PemBegin),
    ("AKIA", PrefixKind::AwsKey),
    ("ASIA", PrefixKind::AwsKey),
    ("AIDA", PrefixKind::AwsKey),
    ("AROA", PrefixKind::AwsKey),
    ("ABIA", PrefixKind::AwsKey),
    ("ACCA", PrefixKind::AwsKey),
    ("ghp_", PrefixKind::GitHubClassic),
    ("gho_", PrefixKind::GitHubClassic),
    ("ghu_", PrefixKind::GitHubClassic),
    ("ghs_", PrefixKind::GitHubClassic),
    ("ghr_", PrefixKind::GitHubClassic),
    ("github_pat_", PrefixKind::GitHubFineGrained),
    ("sk_live_", PrefixKind::StripeLive),
    ("rk_live_", PrefixKind::StripeLive),
    ("whsec_", PrefixKind::StripeWebhook),
    ("sk_test_", PrefixKind::StripeTest),
    ("sk-proj-", PrefixKind::OpenAiModern),
    ("sk-svcacct-", PrefixKind::OpenAiModern),
    ("sk-admin-", PrefixKind::OpenAiModern),
    ("sk-ant-", PrefixKind::Anthropic),
    ("sk-", PrefixKind::OpenAiLegacy),
    ("xoxb-", PrefixKind::SlackToken),
    ("xoxp-", PrefixKind::SlackToken),
    ("xoxa-", PrefixKind::SlackToken),
    ("xoxr-", PrefixKind::SlackToken),
    ("xoxs-", PrefixKind::SlackToken),
    ("xapp-", PrefixKind::SlackToken),
    (
        "https://hooks.slack.com/services/T",
        PrefixKind::SlackWebhook,
    ),
    ("AIza", PrefixKind::GoogleApiKey),
    ("ya29.", PrefixKind::GoogleOAuth),
    ("SG.", PrefixKind::SendGrid),
    ("eyJ", PrefixKind::JwtCompact),
    ("postgres://", PrefixKind::DbUri),
    ("postgresql://", PrefixKind::DbUri),
    ("mysql://", PrefixKind::DbUri),
    ("mysql2://", PrefixKind::DbUri),
    ("mongodb://", PrefixKind::DbUri),
    ("mongodb+srv://", PrefixKind::DbUri),
    ("redis://", PrefixKind::DbUri),
    ("rediss://", PrefixKind::DbUri),
    ("amqp://", PrefixKind::DbUri),
    ("amqps://", PrefixKind::DbUri),
    ("mssql://", PrefixKind::DbUri),
    ("sqlserver://", PrefixKind::DbUri),
    ("clickhouse://", PrefixKind::DbUri),
    ("mariadb://", PrefixKind::DbUri),
    ("npm_", PrefixKind::NpmToken),
    ("pypi-AgEI", PrefixKind::PyPiToken),
    ("glpat-", PrefixKind::GitLabToken),
    ("dop_v1_", PrefixKind::DigitalOcean),
    ("doo_v1_", PrefixKind::DigitalOcean),
    ("hf_", PrefixKind::HuggingFace),
    ("hvs.", PrefixKind::VaultToken),
    ("shpat_", PrefixKind::ShopifyToken),
    ("shpca_", PrefixKind::ShopifyToken),
    ("shppa_", PrefixKind::ShopifyToken),
    ("sq0csp-", PrefixKind::SquareToken),
    ("sq0atp-", PrefixKind::SquareToken),
    ("ATBB", PrefixKind::BitbucketAppPassword),
    ("ATATT3xFfGF0", PrefixKind::AtlassianApiToken),
];

static PREFIX_AC: LazyLock<AhoCorasick> = LazyLock::new(|| {
    let needles: Vec<&str> = PREFIX_PATTERNS.iter().map(|(p, _)| *p).collect();
    AhoCorasickBuilder::new()
        .match_kind(MatchKind::LeftmostLongest)
        .build(needles)
        .expect("static secret prefix automaton builds")
});

const CONTEXT_PATTERNS: &[&str] = &[
    // JWT signing / verification APIs & secret vars
    "jwt.sign(",
    "jwt.verify(",
    "jsonwebtoken.sign(",
    "jsonwebtoken.verify(",
    "jwt.encode(",
    "jwt.decode(",
    "signedstring(",
    "algorithm.hmac256(",
    "algorithm.hmac384(",
    "algorithm.hmac512(",
    "encodingkey::from_secret(",
    "decodingkey::from_secret(",
    ".signwith(",
    "jwt_secret",
    "jwtsecret",
    "jwt_signing_key",
    "jwt_key",
    "token_secret",
    // AWS secret key assignments
    "aws_secret_access_key",
    "aws_secret_key",
    "awssecretaccesskey",
    "aws_session_token",
    // Twilio context
    "twilio",
    // Generic sensitive assignments
    "api_key",
    "apikey",
    "api_secret",
    "apisecret",
    "secret_key",
    "secretkey",
    "access_token",
    "accesstoken",
    "auth_token",
    "authtoken",
    "client_secret",
    "clientsecret",
    "signing_secret",
    "signingsecret",
    "webhook_secret",
    "webhooksecret",
    "encryption_key",
    "encryptionkey",
    "master_key",
    "masterkey",
    "bearer_token",
    "bearertoken",
    "db_password",
    "database_password",
    "private_key",
    "privatekey",
];

static CONTEXT_AC: LazyLock<AhoCorasick> = LazyLock::new(|| {
    AhoCorasickBuilder::new()
        .ascii_case_insensitive(true)
        .build(CONTEXT_PATTERNS)
        .expect("static secret context automaton builds")
});

#[derive(Debug, Clone)]
struct SecretHit {
    rule: &'static str,
    title: &'static str,
    severity: Severity,
    line: u64,
    end_line: Option<u64>,
    cwe_ids: &'static [&'static str],
    fix: &'static str,
}

const DEFAULT_SECRET_FIX: &str =
    "Remove the hardcoded credential from source control, rotate it immediately, and load it from a secret manager or environment variable.";
const PEM_SECRET_FIX: &str =
    "Remove the private key material from the repository, revoke/reissue the key pair, and inject keys at runtime from a secret store.";
const JWT_SECRET_FIX: &str =
    "Remove the hardcoded JWT signing secret, rotate signing keys, and load a high-entropy secret (>=256 bits) from a secret manager.";
const DB_URI_FIX: &str =
    "Remove embedded database credentials from the connection URI, rotate the database password, and inject credentials via environment variables or IAM auth.";

fn line_bounds(content: &[u8], offset: usize) -> (usize, usize) {
    let start = memchr::memrchr(b'\n', &content[..offset]).map_or(0, |pos| pos + 1);
    let end = memchr::memchr(b'\n', &content[offset..]).map_or(content.len(), |rel| offset + rel);
    (start, end)
}

fn is_valid_jwt_header(segment: &str) -> bool {
    let Ok(decoded) = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(segment) else {
        return false;
    };
    let Ok(text) = std::str::from_utf8(&decoded) else {
        return false;
    };
    let trimmed = text.trim();
    trimmed.starts_with('{') && (trimmed.contains("\"alg\"") || trimmed.contains("\"typ\""))
}

fn check_pem_private_key(content: &str, match_start: usize, line_no: u64) -> Option<SecretHit> {
    let bytes = content.as_bytes();
    let (line_start, line_end) = line_bounds(bytes, match_start);
    let line_prefix = &content[line_start..match_start];
    // Skip HTML/Svelte/JSX form input placeholder attributes (`placeholder="-----BEGIN PRIVATE KEY-----..."`).
    if line_prefix.to_ascii_lowercase().contains("placeholder") {
        return None;
    }
    let rest = &content[match_start..line_end];
    let upper = rest.to_ascii_uppercase();

    // Explicitly ignore public keys, certificates, and CSRs.
    if upper.contains("PUBLIC KEY")
        || upper.contains("CERTIFICATE")
        || upper.contains("X509 CRL")
        || upper.contains("TRUSTED CERTIFICATE")
    {
        return None;
    }

    const PEM_HEADERS: &[&str] = &[
        "-----BEGIN PRIVATE KEY-----",
        "-----BEGIN RSA PRIVATE KEY-----",
        "-----BEGIN EC PRIVATE KEY-----",
        "-----BEGIN DSA PRIVATE KEY-----",
        "-----BEGIN OPENSSH PRIVATE KEY-----",
        "-----BEGIN ENCRYPTED PRIVATE KEY-----",
        "-----BEGIN PGP PRIVATE KEY BLOCK-----",
        "-----BEGIN PUTTY-USER-KEY-FILE",
    ];

    let matched_hdr = PEM_HEADERS.iter().find(|h| upper.starts_with(**h))?;

    // Suppress explicit placeholder/redacted PEM templates on the header or immediate body line.
    if upper.contains("EXAMPLE") || upper.contains("REDACTED") || upper.contains("PLACEHOLDER") {
        return None;
    }
    let after_header = if line_end < content.len() {
        &content[line_end + 1..]
    } else {
        ""
    };
    if let Some(first_body) = after_header.lines().next() {
        let body_upper = first_body.trim().to_ascii_uppercase();
        if body_upper.contains("EXAMPLE")
            || body_upper.contains("REDACTED")
            || body_upper.contains("PLACEHOLDER")
            || body_upper.contains("YOUR_PRIVATE_KEY")
        {
            return None;
        }
    }

    // Require actual PEM key body material (at least 16 contiguous base64 chars either inline
    // after `\\n` or on one of the next 4 body lines) so UI label/hint stubs like
    // `"-----BEGIN PRIVATE KEY-----\\n...\\n-----END PRIVATE KEY-----"` never false-positive.
    let has_base64_run = |s: &str| {
        s.split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=')))
            .any(|tok| {
                tok.len() >= 16
                    && !tok.eq_ignore_ascii_case("PRIVATEKEY")
                    && tok
                        .bytes()
                        .any(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            })
    };
    let same_line_after_hdr = &rest[matched_hdr.len()..];
    let has_key_body = has_base64_run(same_line_after_hdr)
        || after_header
            .lines()
            .take(4)
            .take_while(|l| !l.contains("-----END "))
            .any(has_base64_run);
    if !has_key_body {
        return None;
    }

    // Scan up to 120 lines ahead for the closing `-----END ...-----` marker to compute end_line.
    let mut end_line = None;
    for (idx, body_line) in after_header.lines().take(120).enumerate() {
        if body_line.contains("-----END ") {
            end_line = Some(line_no + idx as u64 + 1);
            break;
        }
    }

    Some(SecretHit {
        rule: "otto-secret-private-key-pem",
        title: "Hardcoded private key (PEM)",
        severity: Severity::Critical,
        line: line_no,
        end_line,
        cwe_ids: &["CWE-798", "CWE-321"],
        fix: PEM_SECRET_FIX,
    })
}

fn check_db_uri(
    content: &str,
    match_start: usize,
    prefix_len: usize,
    line_no: u64,
) -> Option<SecretHit> {
    let bytes = content.as_bytes();
    let (_, line_end) = line_bounds(bytes, match_start);
    let authority_start = match_start + prefix_len;
    let uri_end = take_while(bytes, authority_start, |&b| {
        !b.is_ascii_whitespace()
            && !matches!(
                b,
                b'"' | b'\'' | b'`' | b')' | b']' | b'}' | b',' | b';' | b'<'
            )
    });
    let uri_end = uri_end.min(line_end);
    if uri_end <= authority_start {
        return None;
    }
    let rest = &content[authority_start..uri_end];
    let authority = rest.split('/').next().unwrap_or(rest);
    let (userinfo, host_part) = authority.rsplit_once('@')?;
    let host = host_part.split(':').next().unwrap_or(host_part).trim();
    if host.is_empty() || host.starts_with('$') || host.starts_with('{') {
        return None;
    }
    let (user, password) = userinfo.split_once(':')?;
    let pass = password.trim();
    if pass.len() < 4 || is_placeholder_value(pass) {
        return None;
    }
    // Suppress RFC 2606 reserved example/test domains and trivial local/dummy passwords.
    let host_lower = host.to_ascii_lowercase();
    if matches!(
        host_lower.as_str(),
        "example.com" | "example.org" | "example.net"
    ) || host_lower.ends_with(".example.com")
        || host_lower.ends_with(".example.org")
        || host_lower.ends_with(".example.net")
        || host_lower.ends_with(".example")
        || host_lower.ends_with(".test")
        || host_lower.ends_with(".invalid")
    {
        return None;
    }
    let pass_lower = pass.to_ascii_lowercase();
    if matches!(
        pass_lower.as_str(),
        "hunter2"
            | "s3cr3t"
            | "secret123"
            | "topsecret"
            | "pass123"
            | "testpass"
            | "p%40ss"
            | "bad%zz"
    ) {
        return None;
    }
    if (host_lower == "localhost" || host_lower == "127.0.0.1") && user.eq_ignore_ascii_case(pass) {
        return None;
    }
    Some(SecretHit {
        rule: "otto-secret-db-uri",
        title: "Database connection URI with embedded password",
        severity: Severity::Critical,
        line: line_no,
        end_line: Some(line_no),
        cwe_ids: &["CWE-798"],
        fix: DB_URI_FIX,
    })
}

fn check_cloud_and_vcs_prefix(
    content: &str,
    kind: PrefixKind,
    match_start: usize,
    match_end: usize,
    line_no: u64,
) -> Option<SecretHit> {
    let bytes = content.as_bytes();
    match kind {
        PrefixKind::AwsKey => {
            if !has_left_boundary(bytes, match_start) {
                return None;
            }
            let end = match_start + 20;
            if end > bytes.len() || !has_right_boundary(bytes, end) {
                return None;
            }
            let suffix = &bytes[match_start + 4..end];
            if !suffix
                .iter()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
            {
                return None;
            }
            let token = &content[match_start..end];
            if is_placeholder_value(token) {
                return None;
            }
            // Real AWS key IDs are base32-encoded (must mix letters & digits or high entropy).
            let has_digit = suffix.iter().any(u8::is_ascii_digit);
            let has_alpha = suffix.iter().any(u8::is_ascii_uppercase);
            if !(has_digit && has_alpha) || shannon_entropy(token) < 2.6 {
                return None;
            }
            Some(SecretHit {
                rule: "otto-secret-aws-access-key",
                title: "Hardcoded AWS Access Key ID",
                severity: Severity::Critical,
                line: line_no,
                end_line: Some(line_no),
                cwe_ids: &["CWE-798"],
                fix: DEFAULT_SECRET_FIX,
            })
        }
        PrefixKind::GitHubClassic => {
            if !has_left_boundary(bytes, match_start) {
                return None;
            }
            let end = take_while(bytes, match_end, |&b| {
                b.is_ascii_alphanumeric() || b == b'_'
            });
            let body = &content[match_end..end];
            if body.len() < 36 || !has_right_boundary(bytes, end) {
                return None;
            }
            if is_placeholder_value(body) || shannon_entropy(body) < 3.0 {
                return None;
            }
            Some(SecretHit {
                rule: "otto-secret-github-token",
                title: "Hardcoded GitHub access token",
                severity: Severity::Critical,
                line: line_no,
                end_line: Some(line_no),
                cwe_ids: &["CWE-798"],
                fix: DEFAULT_SECRET_FIX,
            })
        }
        PrefixKind::GitHubFineGrained => {
            if !has_left_boundary(bytes, match_start) {
                return None;
            }
            let end = take_while(bytes, match_end, |&b| {
                b.is_ascii_alphanumeric() || b == b'_'
            });
            let body = &content[match_end..end];
            if body.len() < 22 || !has_right_boundary(bytes, end) {
                return None;
            }
            if is_placeholder_value(body) || shannon_entropy(body) < 3.0 {
                return None;
            }
            Some(SecretHit {
                rule: "otto-secret-github-token",
                title: "Hardcoded GitHub fine-grained personal access token",
                severity: Severity::Critical,
                line: line_no,
                end_line: Some(line_no),
                cwe_ids: &["CWE-798"],
                fix: DEFAULT_SECRET_FIX,
            })
        }
        PrefixKind::GoogleApiKey => {
            if !has_left_boundary(bytes, match_start) {
                return None;
            }
            let end = take_while(bytes, match_end, |&b| {
                b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
            });
            let body = &content[match_end..end];
            if body.len() != 35 || !has_right_boundary(bytes, end) {
                return None;
            }
            if is_placeholder_value(body) || shannon_entropy(body) < 3.0 {
                return None;
            }
            Some(SecretHit {
                rule: "otto-secret-google-api-key",
                title: "Hardcoded Google / GCP API key",
                severity: Severity::High,
                line: line_no,
                end_line: Some(line_no),
                cwe_ids: &["CWE-798"],
                fix: DEFAULT_SECRET_FIX,
            })
        }
        PrefixKind::GoogleOAuth => {
            if !has_left_boundary(bytes, match_start) {
                return None;
            }
            let end = take_while(bytes, match_end, |&b| {
                b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
            });
            let body = &content[match_end..end];
            if body.len() < 30 || is_placeholder_value(body) || shannon_entropy(body) < 3.5 {
                return None;
            }
            Some(SecretHit {
                rule: "otto-secret-google-api-key",
                title: "Hardcoded Google OAuth2 access token",
                severity: Severity::High,
                line: line_no,
                end_line: Some(line_no),
                cwe_ids: &["CWE-798"],
                fix: DEFAULT_SECRET_FIX,
            })
        }
        PrefixKind::GitLabToken => {
            if !has_left_boundary(bytes, match_start) {
                return None;
            }
            let end = take_while(bytes, match_end, |&b| {
                b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
            });
            let body = &content[match_end..end];
            if body.len() < 20
                || !has_right_boundary(bytes, end)
                || is_placeholder_value(body)
                || shannon_entropy(body) < 3.0
            {
                return None;
            }
            Some(SecretHit {
                rule: "otto-secret-gitlab-token",
                title: "Hardcoded GitLab personal access token",
                severity: Severity::Critical,
                line: line_no,
                end_line: Some(line_no),
                cwe_ids: &["CWE-798"],
                fix: DEFAULT_SECRET_FIX,
            })
        }
        PrefixKind::DigitalOcean => {
            if !has_left_boundary(bytes, match_start) {
                return None;
            }
            let end = take_while(bytes, match_end, u8::is_ascii_hexdigit);
            let body = &content[match_end..end];
            if body.len() != 64
                || !has_right_boundary(bytes, end)
                || is_placeholder_value(body)
                || shannon_entropy(body) < 3.0
            {
                return None;
            }
            Some(SecretHit {
                rule: "otto-secret-digitalocean-token",
                title: "Hardcoded DigitalOcean API token",
                severity: Severity::Critical,
                line: line_no,
                end_line: Some(line_no),
                cwe_ids: &["CWE-798"],
                fix: DEFAULT_SECRET_FIX,
            })
        }
        PrefixKind::VaultToken => {
            if !has_left_boundary(bytes, match_start) {
                return None;
            }
            let end = take_while(bytes, match_end, |&b| {
                b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
            });
            let body = &content[match_end..end];
            if body.len() < 24
                || !has_right_boundary(bytes, end)
                || is_placeholder_value(body)
                || shannon_entropy(body) < 3.5
            {
                return None;
            }
            Some(SecretHit {
                rule: "otto-secret-vault-token",
                title: "Hardcoded HashiCorp Vault service token",
                severity: Severity::Critical,
                line: line_no,
                end_line: Some(line_no),
                cwe_ids: &["CWE-798"],
                fix: DEFAULT_SECRET_FIX,
            })
        }
        _ => None,
    }
}

fn check_saas_prefix(
    content: &str,
    kind: PrefixKind,
    match_start: usize,
    match_end: usize,
    line_no: u64,
) -> Option<SecretHit> {
    let bytes = content.as_bytes();
    match kind {
        PrefixKind::StripeLive => {
            if !has_left_boundary(bytes, match_start) {
                return None;
            }
            let end = take_while(bytes, match_end, u8::is_ascii_alphanumeric);
            let body = &content[match_end..end];
            if body.len() < 20 || !has_right_boundary(bytes, end) {
                return None;
            }
            if is_placeholder_value(body) || shannon_entropy(body) < 3.0 {
                return None;
            }
            Some(SecretHit {
                rule: "otto-secret-stripe-key",
                title: "Hardcoded Stripe live API key",
                severity: Severity::Critical,
                line: line_no,
                end_line: Some(line_no),
                cwe_ids: &["CWE-798"],
                fix: DEFAULT_SECRET_FIX,
            })
        }
        PrefixKind::StripeWebhook => {
            if !has_left_boundary(bytes, match_start) {
                return None;
            }
            let end = take_while(bytes, match_end, u8::is_ascii_alphanumeric);
            let body = &content[match_end..end];
            if body.len() < 24 || !has_right_boundary(bytes, end) {
                return None;
            }
            if is_placeholder_value(body) || shannon_entropy(body) < 3.2 {
                return None;
            }
            Some(SecretHit {
                rule: "otto-secret-stripe-key",
                title: "Hardcoded Stripe webhook signing secret",
                severity: Severity::High,
                line: line_no,
                end_line: Some(line_no),
                cwe_ids: &["CWE-798"],
                fix: DEFAULT_SECRET_FIX,
            })
        }
        PrefixKind::StripeTest => {
            if !has_left_boundary(bytes, match_start) {
                return None;
            }
            let end = take_while(bytes, match_end, u8::is_ascii_alphanumeric);
            let body = &content[match_end..end];
            if body.len() < 24 || !has_right_boundary(bytes, end) {
                return None;
            }
            if is_placeholder_value(body) || shannon_entropy(body) < 3.4 {
                return None;
            }
            Some(SecretHit {
                rule: "otto-secret-stripe-key",
                title: "Hardcoded Stripe test secret key",
                severity: Severity::Medium,
                line: line_no,
                end_line: Some(line_no),
                cwe_ids: &["CWE-798"],
                fix: DEFAULT_SECRET_FIX,
            })
        }
        PrefixKind::OpenAiModern => {
            if !has_left_boundary(bytes, match_start) {
                return None;
            }
            let end = take_while(bytes, match_end, |&b| {
                b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
            });
            let body = &content[match_end..end];
            if body.len() < 20 || !has_right_boundary(bytes, end) {
                return None;
            }
            if is_placeholder_value(body) || shannon_entropy(body) < 3.3 {
                return None;
            }
            Some(SecretHit {
                rule: "otto-secret-openai-key",
                title: "Hardcoded OpenAI API key",
                severity: Severity::Critical,
                line: line_no,
                end_line: Some(line_no),
                cwe_ids: &["CWE-798"],
                fix: DEFAULT_SECRET_FIX,
            })
        }
        PrefixKind::Anthropic => {
            if !has_left_boundary(bytes, match_start) {
                return None;
            }
            let end = take_while(bytes, match_end, |&b| {
                b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
            });
            let body = &content[match_end..end];
            if body.len() < 20 || !has_right_boundary(bytes, end) {
                return None;
            }
            if is_placeholder_value(body) || shannon_entropy(body) < 3.3 {
                return None;
            }
            Some(SecretHit {
                rule: "otto-secret-anthropic-key",
                title: "Hardcoded Anthropic API key",
                severity: Severity::Critical,
                line: line_no,
                end_line: Some(line_no),
                cwe_ids: &["CWE-798"],
                fix: DEFAULT_SECRET_FIX,
            })
        }
        PrefixKind::OpenAiLegacy => {
            if !has_left_boundary(bytes, match_start) {
                return None;
            }
            // Skip Anthropic / modern prefixes handled above.
            if content[match_start..].starts_with("sk-ant-")
                || content[match_start..].starts_with("sk-proj-")
                || content[match_start..].starts_with("sk-svcacct-")
                || content[match_start..].starts_with("sk-admin-")
            {
                return None;
            }
            let end = take_while(bytes, match_end, u8::is_ascii_alphanumeric);
            let body = &content[match_end..end];
            if !has_right_boundary(bytes, end) {
                return None;
            }
            let valid_shape = (body.len() >= 20 && body.contains("T3BlbkFJ")) || body.len() == 48;
            if !valid_shape || is_placeholder_value(body) || shannon_entropy(body) < 3.5 {
                return None;
            }
            Some(SecretHit {
                rule: "otto-secret-openai-key",
                title: "Hardcoded OpenAI API key",
                severity: Severity::Critical,
                line: line_no,
                end_line: Some(line_no),
                cwe_ids: &["CWE-798"],
                fix: DEFAULT_SECRET_FIX,
            })
        }
        PrefixKind::SlackToken => {
            if !has_left_boundary(bytes, match_start) {
                return None;
            }
            let end = take_while(bytes, match_end, |&b| {
                b.is_ascii_alphanumeric() || b == b'-'
            });
            let body = &content[match_end..end];
            if body.len() < 20 || !body.contains('-') || !has_right_boundary(bytes, end) {
                return None;
            }
            if is_placeholder_value(body) || shannon_entropy(body) < 2.8 {
                return None;
            }
            Some(SecretHit {
                rule: "otto-secret-slack-token",
                title: "Hardcoded Slack token",
                severity: Severity::High,
                line: line_no,
                end_line: Some(line_no),
                cwe_ids: &["CWE-798"],
                fix: DEFAULT_SECRET_FIX,
            })
        }
        PrefixKind::SlackWebhook => {
            let end = take_while(bytes, match_end, |&b| {
                b.is_ascii_alphanumeric() || b == b'/'
            });
            let suffix = &content[match_end..end];
            let mut parts = suffix.split('/');
            let team = parts.next().unwrap_or("");
            let channel = parts.next().unwrap_or("");
            let secret = parts.next().unwrap_or("");
            if team.len() < 7
                || !channel.starts_with('B')
                || channel.len() < 8
                || secret.len() < 16
                || is_placeholder_value(secret)
            {
                return None;
            }
            Some(SecretHit {
                rule: "otto-secret-slack-token",
                title: "Hardcoded Slack incoming webhook URL",
                severity: Severity::High,
                line: line_no,
                end_line: Some(line_no),
                cwe_ids: &["CWE-798"],
                fix: DEFAULT_SECRET_FIX,
            })
        }
        PrefixKind::SendGrid => {
            if !has_left_boundary(bytes, match_start) {
                return None;
            }
            let end = take_while(bytes, match_end, |&b| {
                b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
            });
            let body = &content[match_end..end];
            let (seg1, seg2) = body.split_once('.')?;
            if !(16..=32).contains(&seg1.len())
                || !(24..=64).contains(&seg2.len())
                || seg2.contains('.')
                || is_placeholder_value(body)
                || shannon_entropy(seg2) < 3.5
            {
                return None;
            }
            Some(SecretHit {
                rule: "otto-secret-sendgrid-key",
                title: "Hardcoded SendGrid API key",
                severity: Severity::Critical,
                line: line_no,
                end_line: Some(line_no),
                cwe_ids: &["CWE-798"],
                fix: DEFAULT_SECRET_FIX,
            })
        }
        _ => None,
    }
}

fn check_registry_and_commerce_prefix(
    content: &str,
    kind: PrefixKind,
    match_start: usize,
    match_end: usize,
    line_no: u64,
) -> Option<SecretHit> {
    let bytes = content.as_bytes();
    match kind {
        PrefixKind::NpmToken => {
            if !has_left_boundary(bytes, match_start) {
                return None;
            }
            let end = take_while(bytes, match_end, u8::is_ascii_alphanumeric);
            let body = &content[match_end..end];
            if body.len() != 36
                || !has_right_boundary(bytes, end)
                || is_placeholder_value(body)
                || shannon_entropy(body) < 3.2
            {
                return None;
            }
            Some(SecretHit {
                rule: "otto-secret-npm-token",
                title: "Hardcoded npm access token",
                severity: Severity::Critical,
                line: line_no,
                end_line: Some(line_no),
                cwe_ids: &["CWE-798"],
                fix: DEFAULT_SECRET_FIX,
            })
        }
        PrefixKind::PyPiToken => {
            if !has_left_boundary(bytes, match_start) {
                return None;
            }
            let end = take_while(bytes, match_end, |&b| {
                b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
            });
            let body = &content[match_end..end];
            if body.len() < 40
                || !has_right_boundary(bytes, end)
                || is_placeholder_value(body)
                || shannon_entropy(body) < 3.5
            {
                return None;
            }
            Some(SecretHit {
                rule: "otto-secret-pypi-token",
                title: "Hardcoded PyPI API token",
                severity: Severity::Critical,
                line: line_no,
                end_line: Some(line_no),
                cwe_ids: &["CWE-798"],
                fix: DEFAULT_SECRET_FIX,
            })
        }
        PrefixKind::HuggingFace => {
            if !has_left_boundary(bytes, match_start) {
                return None;
            }
            let end = take_while(bytes, match_end, u8::is_ascii_alphabetic);
            let body = &content[match_end..end];
            if body.len() < 30
                || !has_right_boundary(bytes, end)
                || is_placeholder_value(body)
                || shannon_entropy(body) < 3.3
            {
                return None;
            }
            Some(SecretHit {
                rule: "otto-secret-huggingface-token",
                title: "Hardcoded Hugging Face access token",
                severity: Severity::High,
                line: line_no,
                end_line: Some(line_no),
                cwe_ids: &["CWE-798"],
                fix: DEFAULT_SECRET_FIX,
            })
        }
        PrefixKind::ShopifyToken => {
            if !has_left_boundary(bytes, match_start) {
                return None;
            }
            let end = take_while(bytes, match_end, u8::is_ascii_hexdigit);
            let body = &content[match_end..end];
            if body.len() < 32
                || !has_right_boundary(bytes, end)
                || is_placeholder_value(body)
                || shannon_entropy(body) < 3.0
            {
                return None;
            }
            Some(SecretHit {
                rule: "otto-secret-shopify-token",
                title: "Hardcoded Shopify access token",
                severity: Severity::Critical,
                line: line_no,
                end_line: Some(line_no),
                cwe_ids: &["CWE-798"],
                fix: DEFAULT_SECRET_FIX,
            })
        }
        PrefixKind::SquareToken => {
            if !has_left_boundary(bytes, match_start) {
                return None;
            }
            let end = take_while(bytes, match_end, |&b| {
                b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
            });
            let body = &content[match_end..end];
            if body.len() < 22
                || !has_right_boundary(bytes, end)
                || is_placeholder_value(body)
                || shannon_entropy(body) < 3.2
            {
                return None;
            }
            Some(SecretHit {
                rule: "otto-secret-square-token",
                title: "Hardcoded Square access token",
                severity: Severity::High,
                line: line_no,
                end_line: Some(line_no),
                cwe_ids: &["CWE-798"],
                fix: DEFAULT_SECRET_FIX,
            })
        }
        PrefixKind::BitbucketAppPassword => {
            if !has_left_boundary(bytes, match_start) {
                return None;
            }
            let end = take_while(bytes, match_end, |&b| {
                b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
            });
            let body = &content[match_end..end];
            if body.len() < 20
                || !has_right_boundary(bytes, end)
                || is_placeholder_value(body)
                || shannon_entropy(body) < 3.2
            {
                return None;
            }
            Some(SecretHit {
                rule: "otto-secret-bitbucket-app-password",
                title: "Hardcoded Bitbucket App Password",
                severity: Severity::Critical,
                line: line_no,
                end_line: Some(line_no),
                cwe_ids: &["CWE-798"],
                fix: DEFAULT_SECRET_FIX,
            })
        }
        PrefixKind::AtlassianApiToken => {
            if !has_left_boundary(bytes, match_start) {
                return None;
            }
            let end = take_while(bytes, match_end, |&b| {
                b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'=' | b'+')
            });
            let body = &content[match_end..end];
            if body.len() < 40
                || !has_right_boundary(bytes, end)
                || is_placeholder_value(body)
                || shannon_entropy(body) < 3.5
            {
                return None;
            }
            Some(SecretHit {
                rule: "otto-secret-atlassian-api-token",
                title: "Hardcoded Atlassian API token",
                severity: Severity::Critical,
                line: line_no,
                end_line: Some(line_no),
                cwe_ids: &["CWE-798"],
                fix: DEFAULT_SECRET_FIX,
            })
        }
        _ => None,
    }
}

fn check_uri_and_jwt_prefix(
    content: &str,
    kind: PrefixKind,
    match_start: usize,
    match_end: usize,
    line_no: u64,
) -> Option<SecretHit> {
    let bytes = content.as_bytes();
    let prefix_len = match_end - match_start;
    match kind {
        PrefixKind::PemBegin => check_pem_private_key(content, match_start, line_no),
        PrefixKind::JwtCompact => {
            if !has_left_boundary(bytes, match_start) {
                return None;
            }
            let end = take_while(bytes, match_start, |&b| {
                b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.')
            });
            let token = &content[match_start..end];
            let mut segs = token.split('.');
            let hdr = segs.next()?;
            let payload = segs.next()?;
            let sig = segs.next()?;
            if segs.next().is_some()
                || hdr.len() < 12
                || !payload.starts_with("eyJ")
                || payload.len() < 12
                || sig.len() < 16
                || is_placeholder_value(sig)
                || shannon_entropy(sig) < 3.0
                || !is_valid_jwt_header(hdr)
            {
                return None;
            }
            // Reject synthetic test JWT signatures written as human-readable words
            // (e.g. `"redaction-test-signature"`, `"malformed-header-signature"`).
            let sig_lower = sig.to_ascii_lowercase();
            let is_prose_sig =
                sig.contains('-') && sig.bytes().all(|b| b.is_ascii_lowercase() || b == b'-');
            if is_prose_sig
                || [
                    "signature",
                    "redaction",
                    "test",
                    "dummy",
                    "fake",
                    "mock",
                    "invalid",
                    "sample",
                ]
                .iter()
                .any(|w| sig_lower.contains(w))
            {
                return None;
            }
            Some(SecretHit {
                rule: "otto-secret-jwt-token",
                title: "Hardcoded JWT / Bearer token",
                severity: Severity::High,
                line: line_no,
                end_line: Some(line_no),
                cwe_ids: &["CWE-798"],
                fix: DEFAULT_SECRET_FIX,
            })
        }
        PrefixKind::DbUri => check_db_uri(content, match_start, prefix_len, line_no),
        _ => None,
    }
}

fn check_prefix_match(
    content: &str,
    kind: PrefixKind,
    match_start: usize,
    match_end: usize,
    line_no: u64,
) -> Option<SecretHit> {
    match kind {
        PrefixKind::PemBegin | PrefixKind::JwtCompact | PrefixKind::DbUri => {
            check_uri_and_jwt_prefix(content, kind, match_start, match_end, line_no)
        }
        PrefixKind::AwsKey
        | PrefixKind::GitHubClassic
        | PrefixKind::GitHubFineGrained
        | PrefixKind::GoogleApiKey
        | PrefixKind::GoogleOAuth
        | PrefixKind::GitLabToken
        | PrefixKind::DigitalOcean
        | PrefixKind::VaultToken => {
            check_cloud_and_vcs_prefix(content, kind, match_start, match_end, line_no)
        }
        PrefixKind::StripeLive
        | PrefixKind::StripeWebhook
        | PrefixKind::StripeTest
        | PrefixKind::OpenAiModern
        | PrefixKind::Anthropic
        | PrefixKind::OpenAiLegacy
        | PrefixKind::SlackToken
        | PrefixKind::SlackWebhook
        | PrefixKind::SendGrid => check_saas_prefix(content, kind, match_start, match_end, line_no),
        PrefixKind::NpmToken
        | PrefixKind::PyPiToken
        | PrefixKind::HuggingFace
        | PrefixKind::ShopifyToken
        | PrefixKind::SquareToken
        | PrefixKind::BitbucketAppPassword
        | PrefixKind::AtlassianApiToken => {
            check_registry_and_commerce_prefix(content, kind, match_start, match_end, line_no)
        }
    }
}

/// Extract the string literal value if `expr` (trimmed) is a quoted literal
/// (`"..."`, `'...'`, `` `...` ``, `b"..."`, `[]byte("...")`, `Buffer.from("...")`).
fn extract_string_literal(expr: &str) -> Option<&str> {
    let mut s = expr.trim();
    // Unwrap common byte-slice wrappers (`[]byte("...")`, `b"..."`, `Buffer.from("...")`).
    for wrapper in ["[]byte(", "Buffer.from(", "bytes(", "String::from("] {
        if let Some(rest) = s.strip_prefix(wrapper) {
            if let Some(inner) = rest.strip_suffix(')') {
                s = inner.trim();
                // For `Buffer.from("secret", "utf8")` / `bytes("secret", "utf-8")`, take first arg.
                if let Some((first, _)) = split_top_level_first_arg(s) {
                    s = first.trim();
                }
            }
        }
    }
    if let Some(rest) = s
        .strip_prefix('b')
        .filter(|r| r.starts_with('"') || r.starts_with('\''))
    {
        s = rest;
    }
    let bytes = s.as_bytes();
    if bytes.len() < 2 {
        return None;
    }
    let quote = bytes[0];
    if !matches!(quote, b'"' | b'\'' | b'`') {
        return None;
    }
    // Find matching unescaped closing quote.
    let mut i = 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i += 2;
            continue;
        }
        if bytes[i] == quote {
            // Ensure no trailing concatenation with a dynamic variable outside the quote.
            let trailing = s[i + 1..].trim();
            if trailing.is_empty()
                || trailing.starts_with(".as_bytes()")
                || trailing.starts_with(".getBytes(")
                || trailing.starts_with(".encode(")
            {
                return Some(&s[1..i]);
            }
            return None;
        }
        i += 1;
    }
    None
}

fn split_top_level_first_arg(args: &str) -> Option<(&str, &str)> {
    let bytes = args.as_bytes();
    let mut depth = 0i32;
    let mut in_quote: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            }
        } else {
            match b {
                b'"' | b'\'' | b'`' => in_quote = Some(b),
                b'(' | b'[' | b'{' => depth += 1,
                b')' | b']' | b'}' => depth -= 1,
                b',' if depth == 0 => return Some((&args[..i], &args[i + 1..])),
                _ => {}
            }
        }
        i += 1;
    }
    None
}

/// Extract balanced argument list inside `(...)` starting at `open_paren_idx`.
fn extract_paren_args(line: &str, open_paren_idx: usize) -> Option<&str> {
    let bytes = line.as_bytes();
    if bytes.get(open_paren_idx) != Some(&b'(') {
        return None;
    }
    let mut depth = 0i32;
    let mut in_quote: Option<u8> = None;
    let mut i = open_paren_idx;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = in_quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                in_quote = None;
            }
        } else {
            match b {
                b'"' | b'\'' | b'`' => in_quote = Some(b),
                b'(' => depth += 1,
                b')' => {
                    depth -= 1;
                    if depth == 0 {
                        return Some(&line[open_paren_idx + 1..i]);
                    }
                }
                _ => {}
            }
        }
        i += 1;
    }
    None
}

fn check_jwt_call_hardcoded_secret(line: &str, line_no: u64) -> Option<SecretHit> {
    let lower = line.to_ascii_lowercase();

    // Two-arg calls where the 2nd argument is the secret:
    // `jwt.sign(payload, "secret")`, `jwt.verify(tok, "secret")`, `jwt.encode(payload, "secret", ...)`,
    // `jwt.decode(tok, "secret", ...)`, `.signWith(alg, "secret")`.
    const TWO_ARG_CALLS: &[&str] = &[
        "jwt.sign(",
        "jwt.verify(",
        "jsonwebtoken.sign(",
        "jsonwebtoken.verify(",
        "jwt.encode(",
        "jwt.decode(",
        ".signwith(",
    ];
    for needle in TWO_ARG_CALLS {
        if let Some(pos) = lower.find(needle) {
            let open_paren = pos + needle.len() - 1;
            if let Some(args) = extract_paren_args(line, open_paren) {
                if let Some((_, rest)) = split_top_level_first_arg(args) {
                    let second_arg = split_top_level_first_arg(rest)
                        .map_or(rest, |(second, _)| second)
                        .trim();
                    // Handle Python keyword arg `key="..."` / `secret="..."`.
                    let candidate = second_arg
                        .strip_prefix("key=")
                        .or_else(|| second_arg.strip_prefix("secret="))
                        .unwrap_or(second_arg)
                        .trim();
                    if let Some(secret) = extract_string_literal(candidate) {
                        if secret.len() >= 4 && !is_placeholder_value(secret) {
                            return Some(SecretHit {
                                rule: "otto-secret-jwt-hardcoded",
                                title: "Hardcoded JWT signing secret",
                                severity: Severity::High,
                                line: line_no,
                                end_line: Some(line_no),
                                cwe_ids: &["CWE-798", "CWE-347"],
                                fix: JWT_SECRET_FIX,
                            });
                        }
                    }
                }
            }
        }
    }

    // One-arg calls where the 1st argument is the secret:
    // `SignedString([]byte("secret"))`, `Algorithm.HMAC256("secret")`, `EncodingKey::from_secret(b"secret")`.
    const ONE_ARG_CALLS: &[&str] = &[
        "signedstring(",
        "algorithm.hmac256(",
        "algorithm.hmac384(",
        "algorithm.hmac512(",
        "encodingkey::from_secret(",
        "decodingkey::from_secret(",
    ];
    for needle in ONE_ARG_CALLS {
        if let Some(pos) = lower.find(needle) {
            let open_paren = pos + needle.len() - 1;
            if let Some(args) = extract_paren_args(line, open_paren) {
                let first_arg = split_top_level_first_arg(args)
                    .map_or(args, |(first, _)| first)
                    .trim();
                if let Some(secret) = extract_string_literal(first_arg) {
                    if secret.len() >= 4 && !is_placeholder_value(secret) {
                        return Some(SecretHit {
                            rule: "otto-secret-jwt-hardcoded",
                            title: "Hardcoded JWT signing secret",
                            severity: Severity::High,
                            line: line_no,
                            end_line: Some(line_no),
                            cwe_ids: &["CWE-798", "CWE-347"],
                            fix: JWT_SECRET_FIX,
                        });
                    }
                }
            }
        }
    }

    None
}

/// Parse an assignment (`KEY = "value"`, `KEY: "value"`, or `.env` `KEY=value`) on `line`.
fn parse_assignment_value(line: &str, is_env_file: bool) -> Option<(&str, &str)> {
    let trimmed = line.trim();
    if trimmed.starts_with("//")
        || trimmed.starts_with('#')
        || trimmed.starts_with("/*")
        || trimmed.starts_with('*')
    {
        return None;
    }

    // Find `=` or `:` delimiter (not `==`, `!=`, `<=`, `>=`, `:=` handled).
    let bytes = trimmed.as_bytes();
    let mut delim_idx = None;
    for i in 0..bytes.len() {
        let b = bytes[i];
        if b == b'=' {
            let prev = i.checked_sub(1).map(|p| bytes[p]);
            let next = bytes.get(i + 1).copied();
            if matches!(prev, Some(b'=' | b'!' | b'<' | b'>')) || next == Some(b'=') {
                continue;
            }
            delim_idx = Some(i);
            break;
        } else if b == b':' && !is_env_file {
            let next = bytes.get(i + 1).copied();
            if next == Some(b':') || next == Some(b'=') {
                continue;
            }
            delim_idx = Some(i);
            break;
        }
    }
    let idx = delim_idx?;
    let lhs = trimmed[..idx].trim();
    let rhs_raw = trimmed[idx + 1..]
        .trim()
        .trim_end_matches(';')
        .trim_end_matches(',')
        .trim();

    if let Some(lit) = extract_string_literal(rhs_raw) {
        return Some((lhs, lit));
    }

    // In `.env` / `.yaml` / `.yml` / `.properties` / `.ini` files, values can be unquoted.
    if is_env_file {
        let unquoted = rhs_raw
            .split(" #")
            .next()
            .unwrap_or(rhs_raw)
            .trim()
            .trim_matches('"')
            .trim_matches('\'');
        if !unquoted.is_empty() && !unquoted.contains(' ') {
            return Some((lhs, unquoted));
        }
    }

    None
}

fn check_twilio_context(line: &str, line_no: u64) -> Option<SecretHit> {
    let lower = line.to_ascii_lowercase();
    if !lower.contains("twilio") {
        return None;
    }
    let bytes = line.as_bytes();
    let mut i = 0;
    while i + 34 <= bytes.len() {
        if bytes[i] == b'S'
            && bytes[i + 1] == b'K'
            && has_left_boundary(bytes, i)
            && has_right_boundary(bytes, i + 34)
            && bytes[i + 2..i + 34].iter().all(u8::is_ascii_hexdigit)
        {
            let token = &line[i..i + 34];
            if !is_placeholder_value(token) && shannon_entropy(&token[2..]) >= 3.0 {
                return Some(SecretHit {
                    rule: "otto-secret-twilio-key",
                    title: "Hardcoded Twilio API key",
                    severity: Severity::High,
                    line: line_no,
                    end_line: Some(line_no),
                    cwe_ids: &["CWE-798"],
                    fix: DEFAULT_SECRET_FIX,
                });
            }
        }
        i += 1;
    }
    None
}

fn has_mixed_classes(s: &str) -> bool {
    let mut classes = 0u8;
    if s.bytes().any(|b| b.is_ascii_lowercase()) {
        classes += 1;
    }
    if s.bytes().any(|b| b.is_ascii_uppercase()) {
        classes += 1;
    }
    if s.bytes().any(|b| b.is_ascii_digit()) {
        classes += 1;
    }
    if s.bytes().any(|b| !b.is_ascii_alphanumeric()) {
        classes += 1;
    }
    classes >= 2
}

fn check_contextual_line(
    line: &str,
    line_no: u64,
    is_env_or_config: bool,
    line_has_specific_hit: bool,
) -> Vec<SecretHit> {
    let mut hits = Vec::new();

    // 1. Hardcoded JWT signing/verification call (`jwt.sign(..., "hardcoded")`).
    if let Some(hit) = check_jwt_call_hardcoded_secret(line, line_no) {
        hits.push(hit);
    }

    // 2. Twilio SK + 32-hex key in Twilio context.
    if let Some(hit) = check_twilio_context(line, line_no) {
        hits.push(hit);
    }

    // 3. Sensitive assignments (AWS Secret Access Key, JWT secret variable, Generic high-entropy).
    if let Some((lhs, val)) = parse_assignment_value(line, is_env_or_config) {
        let lhs_trim = lhs.trim();
        // Skip HTML / Angular / Vue / Svelte template property bindings (`[authToken]="fn()"`)
        // and values that are code call expressions rather than literal secret strings.
        let is_template_binding = lhs_trim.starts_with('[')
            || lhs_trim.starts_with('(')
            || lhs_trim.starts_with(':')
            || lhs_trim.starts_with("v-bind:")
            || lhs_trim.ends_with(']');
        if is_template_binding || val.ends_with("()") || val.contains('(') || val.contains(')') {
            return hits;
        }
        let lhs_ident = lhs_trim
            .rsplit(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .find(|s| !s.is_empty())
            .unwrap_or("");
        let is_self_named_const = !lhs_ident.is_empty() && val.eq_ignore_ascii_case(lhs_ident);
        let is_screaming_key_name = val.contains('_')
            && val.len() >= 8
            && val.bytes().all(|b| b.is_ascii_uppercase() || b == b'_');
        let lhs_lower = lhs.to_ascii_lowercase();

        // 3a. AWS Secret Access Key (40-char base64-like secret).
        if (lhs_lower.contains("aws_secret_access_key")
            || lhs_lower.contains("aws_secret_key")
            || lhs_lower.contains("awssecretaccesskey"))
            && val.len() == 40
            && val
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'/' | b'+' | b'='))
            && !is_placeholder_value(val)
            && shannon_entropy(val) >= 3.5
        {
            hits.push(SecretHit {
                rule: "otto-secret-aws-secret-key",
                title: "Hardcoded AWS Secret Access Key",
                severity: Severity::Critical,
                line: line_no,
                end_line: Some(line_no),
                cwe_ids: &["CWE-798"],
                fix: DEFAULT_SECRET_FIX,
            });
            return hits;
        }

        // 3b. Hardcoded JWT secret variable assignment (`JWT_SECRET = "..."`).
        if (lhs_lower.contains("jwt_secret")
            || lhs_lower.contains("jwtsecret")
            || lhs_lower.contains("jwt_signing_key")
            || lhs_lower.contains("jwt_key")
            || lhs_lower.contains("token_secret"))
            && val.len() >= 6
            && val.len() <= 256
            && !is_placeholder_value(val)
            && !is_url_or_path(val)
            && hits.is_empty()
            && !line_has_specific_hit
        {
            hits.push(SecretHit {
                rule: "otto-secret-jwt-hardcoded",
                title: "Hardcoded JWT signing secret assignment",
                severity: Severity::High,
                line: line_no,
                end_line: Some(line_no),
                cwe_ids: &["CWE-798", "CWE-347"],
                fix: JWT_SECRET_FIX,
            });
            return hits;
        }

        // 3c. Generic high-entropy assigned credential (only when no specific detector fired).
        if hits.is_empty() && !line_has_specific_hit {
            const GENERIC_LHS_KEYS: &[&str] = &[
                "api_key",
                "apikey",
                "api_secret",
                "apisecret",
                "secret_key",
                "secretkey",
                "access_token",
                "accesstoken",
                "auth_token",
                "authtoken",
                "client_secret",
                "clientsecret",
                "signing_secret",
                "signingsecret",
                "webhook_secret",
                "webhooksecret",
                "encryption_key",
                "encryptionkey",
                "master_key",
                "masterkey",
                "bearer_token",
                "bearertoken",
                "db_password",
                "database_password",
                "private_key",
                "privatekey",
            ];
            let lhs_sensitive = GENERIC_LHS_KEYS.iter().any(|k| lhs_lower.contains(k));
            if lhs_sensitive
                && (20..=256).contains(&val.len())
                && !is_self_named_const
                && !is_screaming_key_name
                && !is_placeholder_value(val)
                && !is_url_or_path(val)
                && !is_uuid_like(val)
                && !val.contains(' ')
            {
                let entropy = shannon_entropy(val);
                let is_long_hex =
                    val.len() >= 32 && val.bytes().all(|b| b.is_ascii_hexdigit()) && entropy >= 3.3;
                let is_high_entropy_mixed = has_mixed_classes(val) && entropy >= 3.7;
                if is_long_hex || is_high_entropy_mixed {
                    hits.push(SecretHit {
                        rule: "otto-secret-generic-high-entropy",
                        title: "Hardcoded high-entropy secret credential",
                        severity: Severity::Medium,
                        line: line_no,
                        end_line: Some(line_no),
                        cwe_ids: &["CWE-798"],
                        fix: DEFAULT_SECRET_FIX,
                    });
                }
            }
        }
    }

    hits
}

/// Scan a single UTF-8 source buffer and return normalized secret [`Finding`]s.
///
/// Pure, deterministic, zero I/O — ideal for both workspace scanning and unit tests.
pub fn scan_content(
    root: &Path,
    rel_path: &str,
    content: &str,
    include_tests: bool,
) -> Vec<Finding> {
    if content.is_empty() {
        return Vec::new();
    }

    let path_lower = rel_path.to_ascii_lowercase();
    let is_doc = Path::new(&path_lower)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| DOC_EXTENSIONS.contains(&ext));
    let is_env_or_config = path_lower.ends_with(".env")
        || path_lower.contains(".env.")
        || path_lower.ends_with(".properties")
        || path_lower.ends_with(".ini")
        || path_lower.ends_with(".yaml")
        || path_lower.ends_with(".yml")
        || path_lower.ends_with(".toml");

    let bytes = content.as_bytes();
    let mut hits: Vec<SecretHit> = Vec::new();
    let mut seen: HashSet<(&'static str, u64)> = HashSet::new();
    let mut specific_lines: HashSet<u64> = HashSet::new();

    // Pass 1: Fast single-pass Aho-Corasick scan for structured secret prefixes.
    let mut cursor = 0usize;
    let mut line_no = 1u64;
    for m in PREFIX_AC.find_iter(content) {
        let start = m.start();
        let end = m.end();
        line_no += memchr::memchr_iter(b'\n', &bytes[cursor..start]).count() as u64;
        cursor = start;

        let (_, kind) = PREFIX_PATTERNS[m.pattern().as_usize()];
        // Skip generic doc snippets when `!include_tests`, except real PEM/AWS/cloud keys.
        if is_doc && !include_tests && matches!(kind, PrefixKind::DbUri | PrefixKind::JwtCompact) {
            continue;
        }
        let (ls, le) = line_bounds(bytes, start);
        if le - ls > MAX_LINE_BYTES {
            continue;
        }
        if let Some(hit) = check_prefix_match(content, kind, start, end, line_no) {
            if seen.insert((hit.rule, hit.line)) {
                specific_lines.insert(hit.line);
                hits.push(hit);
            }
        }
    }

    // Pass 2: Contextual line scan (JWT signing calls, AWS secret assignments,
    // Twilio keys, generic high-entropy secrets). Only visits lines with a
    // contextual trigger match.
    if !(is_doc && !include_tests) {
        let mut ctx_cursor = 0usize;
        let mut ctx_line = 1u64;
        let mut visited_lines: HashSet<u64> = HashSet::new();
        for m in CONTEXT_AC.find_iter(content) {
            let start = m.start();
            ctx_line += memchr::memchr_iter(b'\n', &bytes[ctx_cursor..start]).count() as u64;
            ctx_cursor = start;

            if !visited_lines.insert(ctx_line) {
                continue;
            }
            let (ls, le) = line_bounds(bytes, start);
            if le - ls > MAX_LINE_BYTES {
                continue;
            }
            let line_str = &content[ls..le];
            let has_specific = specific_lines.contains(&ctx_line);
            for hit in check_contextual_line(line_str, ctx_line, is_env_or_config, has_specific) {
                if seen.insert((hit.rule, hit.line)) {
                    hits.push(hit);
                }
            }
        }
    }

    if hits.is_empty() {
        return Vec::new();
    }

    let root_str = root.to_string_lossy().into_owned();
    let in_test = is_test_secret_path(rel_path);
    let is_rust = path_lower.ends_with(".rs");
    let content_lines: Vec<String> = if in_test || is_rust {
        content.lines().map(str::to_owned).collect()
    } else {
        Vec::new()
    };
    hits.into_iter()
        .map(|hit| {
            let in_rust_test =
                is_rust && crate::audit_notes::rust_in_cfg_test(&content_lines, hit.line);
            let in_test_ctx = in_test || in_rust_test;
            // Demote low-specificity/fixture secret rules (and obviously synthetic test tokens)
            // inside unit/e2e test fixtures or Rust `#[cfg(test)]` modules, while ALWAYS keeping
            // real live cloud/VCS keys active even in tests.
            let is_fixture_rule = matches!(
                hit.rule,
                "otto-secret-generic-high-entropy"
                    | "otto-secret-jwt-hardcoded"
                    | "otto-secret-jwt-token"
                    | "otto-secret-db-uri"
                    | "otto-secret-private-key-pem"
            );
            let line_str = content_lines
                .get((hit.line as usize).saturating_sub(1))
                .map(String::as_str)
                .unwrap_or("");
            let is_synthetic_test_token = in_test_ctx && is_fake_test_secret_line(line_str);
            let (relevance, mitigation_reason) =
                if in_test_ctx && (is_fixture_rule || is_synthetic_test_token) {
                    (
                        Some(crate::FindingRelevance::LowConfidence),
                        Some("Test fixture or synthetic secret inside test code.".into()),
                    )
                } else {
                    (None, None)
                };
            // Never include secret text in fingerprint or metadata fields.
            let identity = format!(
                "{ENGINE_NAME}\0{root_str}\0{rel_path}\0{}\0{:?}",
                hit.rule,
                Some(hit.line)
            );
            Finding {
                sarif_source: None,
                fingerprint: hex::encode(Sha256::digest(identity.as_bytes())),
                engine: ENGINE_NAME.into(),
                check: Check::Secret,
                severity: hit.severity,
                root: root_str.clone(),
                path: rel_path.to_owned(),
                line: Some(hit.line),
                end_line: hit.end_line,
                rule: hit.rule.into(),
                title: hit.title.into(),
                description: format!(
                    "Otto native secret detector rule '{}' matched a potential credential. Secret values are redacted and never persisted.",
                    hit.rule
                ),
                fix: hit.fix.into(),
                cve_ids: Vec::new(),
                cwe_ids: hit.cwe_ids.iter().map(|s| (*s).into()).collect(),
                package_name: None,
                installed_version: None,
                fixed_version: None,
                references: Vec::new(),
                original_severity: None,
                relevance,
                mitigation_reason,
                reachability: None,
                suppressions: Vec::new(),
            }
        })
        .collect()
}

/// Returns `true` when `rel_path` sits in a unit/integration/e2e test directory or carries a
/// standard test-file naming convention across Go, Java, JS/TS, Python, Rust, and C#.
pub(crate) fn is_test_secret_path(rel_path: &str) -> bool {
    let norm = rel_path.replace('\\', "/").to_ascii_lowercase();
    let mut parts = norm.rsplit('/');
    let fname = parts.next().unwrap_or("");
    for dir in parts {
        if matches!(
            dir,
            "test"
                | "tests"
                | "unit"
                | "e2e"
                | "testing"
                | "testutil"
                | "spec"
                | "specs"
                | "__tests__"
                | "__mocks__"
                | "testdata"
                | "fixtures"
                | "mocks"
        ) {
            return true;
        }
    }
    fname.starts_with("test_")
        || fname.starts_with("tests_")
        || fname.ends_with("_test.go")
        || fname.ends_with("_test.py")
        || fname.ends_with("_test.rs")
        || fname.ends_with("_tests.rs")
        || fname.ends_with("test.java")
        || fname.ends_with("tests.java")
        || fname.ends_with("itcase.java")
        || fname.ends_with("ctcase.java")
        || fname.ends_with("vectors.json")
        || fname.contains(".test.")
        || fname.contains(".spec.")
}

/// Returns `true` when a line inside test code carries an obviously synthetic/fake credential
/// (never matching genuine leaked live `AKIA...` cloud tokens).
pub(crate) fn is_fake_test_secret_line(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    [
        "fakekey",
        "fake_key",
        "fake-key",
        "fake_secret",
        "fake-secret",
        "not-real",
        "not_real",
        "test-token",
        "test_token",
        "slack-bot-token",
        "0123456789",
        "1234567890",
        "000000",
        "alice:secret",
        "alice:pw",
        "user:pass",
        "dxnlcjpwyxnz",
    ]
    .iter()
    .any(|m| lower.contains(m))
}

fn should_skip_file(path: &Path) -> bool {
    if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
        let lower = name.to_ascii_lowercase();
        if SKIP_FILENAMES.contains(&lower.as_str())
            || lower.ends_with(".min.js")
            || lower.ends_with(".min.css")
        {
            return true;
        }
    }
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        let lower = ext.to_ascii_lowercase();
        if SKIP_EXTENSIONS.contains(&lower.as_str()) {
            return true;
        }
    }
    false
}

/// Scan all `roots` synchronously with the native high-recall secret detector,
/// honoring `.gitignore`, `BASE_EXCLUDED_DIRS`, `settings.effective_excludes_for_root`,
/// `settings.include_tests`, and `cancel`.
pub fn scan_roots_blocking(
    roots: &[PathBuf],
    settings: &ScanSettings,
    cancel: &CancellationToken,
) -> otto_core::Result<(EngineRun, Vec<Finding>)> {
    scan_roots_with_index_blocking(roots, settings, None, cancel)
}

fn scan_indexed_files_parallel(
    root: &Path,
    files: &[crate::incremental::IndexedFile],
    include_tests: bool,
    cancel: &CancellationToken,
) -> otto_core::Result<Vec<Finding>> {
    let eligible: Vec<&crate::incremental::IndexedFile> = files
        .iter()
        .filter(|f| {
            !f.gitignored
                && f.size > 0
                && f.size <= MAX_FILE_BYTES
                && !should_skip_file(&f.abs_path)
        })
        .collect();
    if eligible.is_empty() {
        return Ok(Vec::new());
    }
    let scan_one = |f: &crate::incremental::IndexedFile| -> Vec<Finding> {
        if cancel.is_cancelled() {
            return Vec::new();
        }
        let Ok(raw) = std::fs::read(&f.abs_path) else {
            return Vec::new();
        };
        let probe_len = raw.len().min(8192);
        if memchr::memchr(0, &raw[..probe_len]).is_some() {
            return Vec::new();
        }
        let Ok(text) = std::str::from_utf8(&raw) else {
            return Vec::new();
        };
        let norm_rel = crate::consensus::normalize_path(&f.rel_path);
        scan_content(root, &norm_rel, text, include_tests)
    };
    let workers = std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(4)
        .clamp(1, 8);
    if eligible.len() < 64 || workers <= 1 {
        let mut out = Vec::new();
        for f in eligible {
            if cancel.is_cancelled() {
                return Err(cancelled());
            }
            out.append(&mut scan_one(f));
        }
        return Ok(out);
    }
    let chunk_size = eligible.len().div_ceil(workers);
    let buckets: Vec<Vec<Finding>> = std::thread::scope(|s| {
        let handles: Vec<_> = eligible
            .chunks(chunk_size)
            .map(|chunk| {
                s.spawn(move || {
                    let mut local = Vec::new();
                    for f in chunk {
                        if cancel.is_cancelled() {
                            break;
                        }
                        local.append(&mut scan_one(f));
                    }
                    local
                })
            })
            .collect();
        handles
            .into_iter()
            .map(|h| h.join().unwrap_or_default())
            .collect()
    });
    if cancel.is_cancelled() {
        return Err(cancelled());
    }
    let total: usize = buckets.iter().map(Vec::len).sum();
    let mut out = Vec::with_capacity(total);
    for mut b in buckets {
        out.append(&mut b);
    }
    Ok(out)
}

/// Cached + parallel native secret scan across `roots`. Warm scans with unchanged file
/// snapshots return directly from `security-extra-cache` in <10ms.
pub(crate) async fn scan_roots_cached(
    toolchains: &Path,
    roots: &[PathBuf],
    settings: &ScanSettings,
    index: Option<&crate::incremental::WorkspaceFileIndex>,
    cancel: &CancellationToken,
) -> otto_core::Result<(EngineRun, Vec<Finding>)> {
    let started = Instant::now();
    let mut findings = Vec::new();
    let mut any_uncached = false;

    for root in roots {
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        let root_idx = index.and_then(|idx| idx.get(root)).cloned();
        let effective_excludes = settings.effective_excludes_for_root(root);
        let cache_key = if let Some(ref idx) = root_idx {
            let idx_c = idx.clone();
            let c = cancel.clone();
            let fp = tokio::task::spawn_blocking(move || {
                crate::extra_scanners::root_snapshot_fingerprint(Some(&idx_c), &c)
            })
            .await
            .ok()
            .flatten();
            fp.and_then(|fp| {
                crate::store::encode(&(
                    crate::extra_scanners::EXTRA_CACHE_VERSION,
                    ENGINE_NAME,
                    ENGINE_VERSION,
                    settings.include_tests,
                    &effective_excludes,
                    &fp,
                ))
                .ok()
            })
        } else {
            None
        };
        let cache_path = crate::extra_scanners::extra_cache_path(toolchains, ENGINE_NAME, root);
        if let Some(ref key) = cache_key {
            if let Some(mut cached) =
                crate::extra_scanners::read_cached_findings(&cache_path, key).await
            {
                findings.append(&mut cached);
                continue;
            }
        }
        any_uncached = true;
        let root_owned = root.clone();
        let settings_owned = settings.clone();
        let cancel_owned = cancel.clone();
        let mut root_findings = tokio::task::spawn_blocking(move || {
            if let Some(idx) = root_idx {
                scan_indexed_files_parallel(
                    &root_owned,
                    &idx.files,
                    settings_owned.include_tests,
                    &cancel_owned,
                )
            } else {
                let (_, found) = scan_roots_with_index_blocking(
                    std::slice::from_ref(&root_owned),
                    &settings_owned,
                    None,
                    &cancel_owned,
                )?;
                Ok(found)
            }
        })
        .await
        .map_err(|_| otto_core::Error::Internal("native secret scanner worker stopped".into()))??;
        if let Some(key) = cache_key {
            crate::extra_scanners::write_cached_findings(&cache_path, key, &root_findings).await;
        }
        findings.append(&mut root_findings);
    }

    let now = crate::store::now();
    let run = EngineRun {
        name: ENGINE_NAME.into(),
        version: EngineVersion {
            version: ENGINE_VERSION.into(),
            updated_at: now.clone(),
            checked_at: now,
        },
        metrics: ScanMetrics {
            wall_ms: started.elapsed().as_millis() as u64,
            peak_cpu_percent: 0.0,
            peak_rss_bytes: 0,
        },
        mode: if any_uncached {
            ScanMode::Full
        } else {
            ScanMode::Cached
        },
    };
    Ok((run, findings))
}

pub(crate) fn scan_roots_with_index_blocking(
    roots: &[PathBuf],
    settings: &ScanSettings,
    index: Option<&crate::incremental::WorkspaceFileIndex>,
    cancel: &CancellationToken,
) -> otto_core::Result<(EngineRun, Vec<Finding>)> {
    let started = Instant::now();
    let mut findings = Vec::new();

    for root in roots {
        if cancel.is_cancelled() {
            return Err(cancelled());
        }
        if let Some(root_idx) = index.and_then(|idx| idx.get(root)) {
            let mut root_findings =
                scan_indexed_files_parallel(root, &root_idx.files, settings.include_tests, cancel)?;
            findings.append(&mut root_findings);
            continue;
        }
        let effective_excludes = settings.effective_excludes_for_root(root);
        let exclude_set = crate::incremental::exclude_globs_for_patterns(&effective_excludes)?;

        let mut builder = WalkBuilder::new(root);
        builder
            .hidden(false) // Scan `.env`, `.npmrc`, `.github/workflows`, etc.
            .git_ignore(true)
            .git_global(false)
            .git_exclude(true)
            .follow_links(false)
            .filter_entry(|entry| {
                if entry.depth() == 0 {
                    return true;
                }
                if entry.file_type().is_some_and(|ft| ft.is_dir()) {
                    if let Some(name) = entry.file_name().to_str() {
                        if name == ".git" || BASE_EXCLUDED_DIRS.contains(&name) {
                            return false;
                        }
                    }
                }
                true
            });

        for entry in builder.build().flatten() {
            if cancel.is_cancelled() {
                return Err(cancelled());
            }
            if !entry.file_type().is_some_and(|ft| ft.is_file()) {
                continue;
            }
            let abs = entry.path();
            if should_skip_file(abs) {
                continue;
            }
            let Some(rel) = relative_path(&abs.to_string_lossy(), root) else {
                continue;
            };
            if exclude_set.is_match(Path::new(&rel)) {
                continue;
            }
            let Ok(meta) = std::fs::metadata(abs) else {
                continue;
            };
            if meta.len() == 0 || meta.len() > MAX_FILE_BYTES {
                continue;
            }
            let Ok(raw) = std::fs::read(abs) else {
                continue;
            };
            // Skip binary files (NUL byte in first 8 KiB).
            let probe_len = raw.len().min(8192);
            if memchr::memchr(0, &raw[..probe_len]).is_some() {
                continue;
            }
            let Ok(text) = std::str::from_utf8(&raw) else {
                continue;
            };
            let mut file_findings = scan_content(root, &rel, text, settings.include_tests);
            findings.append(&mut file_findings);
        }
    }

    let now = crate::store::now();
    let run = EngineRun {
        name: ENGINE_NAME.into(),
        version: EngineVersion {
            version: ENGINE_VERSION.into(),
            updated_at: now.clone(),
            checked_at: now,
        },
        metrics: ScanMetrics {
            wall_ms: started.elapsed().as_millis() as u64,
            peak_cpu_percent: 0.0,
            peak_rss_bytes: 0,
        },
        mode: ScanMode::Full,
    };

    Ok((run, findings))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(rel: &str, body: &str) -> Vec<Finding> {
        scan_content(Path::new("/repo"), rel, body, true)
    }

    #[test]
    fn detects_all_15_plus_secret_families_without_persisting_raw_values() {
        // Construct realistic synthetic tokens dynamically so the source file itself
        // does not trigger external secret scanners.
        let pem_rsa = concat!(
            "-----BEGIN ",
            "RSA PRIVATE KEY-----\n",
            "MIIEpAIBAAKCAQEA7VZn6v2k9q3xLmNpQrStUvWxYz0123456789abcdefghijkl\n",
            "-----END ",
            "RSA PRIVATE KEY-----\n"
        );
        let pem_pkcs8 = concat!(
            "-----BEGIN ",
            "PRIVATE KEY-----\n",
            "MIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC9x8k2m7p4q1w3\n",
            "-----END ",
            "PRIVATE KEY-----\n"
        );
        let pem_ec = concat!(
            "-----BEGIN ",
            "EC PRIVATE KEY-----\n",
            "MHcCAQEEIP4k7m2n9x3q1w5r8t6y0u2i4o6p8a1s3d5f7g9hAoGCCqGSM49AwEHo\n",
            "-----END ",
            "EC PRIVATE KEY-----\n"
        );
        let aws_akia = concat!("aws_access_key_id = \"", "AKIA", "3X9K2M7P4Q8R5T1W\"");
        let aws_asia = concat!("AWS_ACCESS_KEY_ID=", "ASIA", "7Z4N9V2B6C8D3F5G");
        let aws_secret = concat!(
            "AWS_SECRET_ACCESS_KEY=",
            "k9Xm2Pq7Rt4Wv8Yz1Nb5",
            "Cd3Fg6Hj0Kl9Mn2Pq4Rs"
        );
        let gh_pat = concat!(
            "token = \"",
            "ghp_",
            "9kLmN2pQrS4tUvW6xYzA8bCdE1fGhI3jKlM5\""
        );
        let gh_oauth = concat!(
            "oauth = \"",
            "gho_",
            "7aBcD3eFgH5iJkL9mNoP2qRsT4uVwX6yZaB8\""
        );
        let gh_fg = concat!(
            "GH_TOKEN=",
            "github_pat_",
            "11K9X2M7P4Q8R5T1W3V_zY8wV6uT4sR2qP9oN7mL5kJ3hG1fD8cB6"
        );
        let stripe_live = concat!("STRIPE_KEY=", "sk_live_", "4eC39HqLyjWDarjtT1zdp7dc9KmP");
        let stripe_wh = concat!(
            "WEBHOOK_SECRET=",
            "whsec_",
            "9xK2mN7pQr4sT8vW1yZ3bC6dF5gH0jL2"
        );
        let openai = concat!(
            "OPENAI_API_KEY=",
            "sk-proj-",
            "8kLm2Pq7Rt4Wv8Yz1Nb5",
            "Cd3Fg6Hj0Kl9Mn2Pq4Rs"
        );
        let anthropic = concat!(
            "ANTHROPIC_API_KEY=",
            "sk-ant-api03-",
            "9xYz2Km7Pq4Rv8Wt1Nb5",
            "Cd3Fg6Hj0Kl9Mn2Pq4Rs"
        );
        let slack = concat!(
            "SLACK_BOT_TOKEN=",
            "xoxb-",
            "384920194827-987654321098-zY8wV6uT4sR2qP9oN7mL5kJ3"
        );
        let google = concat!(
            "GOOGLE_API_KEY=",
            "AIza",
            "SyD9kL3mN7pQ2rS5tU8vW1xY4zA6bC0dE3f"
        );
        let twilio = concat!(
            "TWILIO_API_KEY = \"",
            "SK",
            "9a8b7c6d5e4f3a2b1c0d9e8f7a6b5c4d\""
        );
        let sendgrid = concat!(
            "SENDGRID_API_KEY=",
            "SG.",
            "k9Xm2Pq7Rt4Wv8Yz1Nb5Cd.zY8wV6uT4sR2qP9oN7mL5kJ3hG1fD8cB6aE4wQ2"
        );
        let jwt_call =
            r#"const token = jwt.sign({ userId: 42 }, "my-super-hardcoded-jwt-key-99");"#;
        let jwt_go = r#"signed, err := tok.SignedString([]byte("hardcoded-go-hmac-key-77"))"#;
        // Real-shaped compact JWS (`{"alg":"HS256","typ":"JWT"}.{"sub":"1234567890"}.<sig>`)
        let bearer_jwt = concat!(
            "Authorization: Bearer ",
            "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.",
            "eyJzdWIiOiIxMjM0NTY3ODkwIiwibmFtZSI6IkFsaWNlIn0.",
            "SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c"
        );
        let db_uri =
            "DATABASE_URL=postgresql://app_prod:K9x!mP2qR7vL4zW8@db.prod.internal:5432/orders";
        let npm_tok = concat!("NPM_TOKEN=", "npm_", "aB1cD2eF3gH4iJ5kL6mN7oP8qR9sT0uV1wX2");
        let gitlab_tok = concat!("GITLAB_TOKEN=", "glpat-", "9xK2mN7pQr4sT8vW1yZ3bC");
        let generic_hi = "const client_secret = \"9kLm2Pq7Rt4Wv8Yz1Nb5Cd3Fg6Hj0!\";";

        let cases: &[(&str, &str, &str, &str)] = &[
            (
                "keys/rsa.pem",
                pem_rsa,
                "otto-secret-private-key-pem",
                "MIIEpAIBAA",
            ),
            (
                "keys/pkcs8.pem",
                pem_pkcs8,
                "otto-secret-private-key-pem",
                "MIIEvQIBAD",
            ),
            (
                "keys/ec.pem",
                pem_ec,
                "otto-secret-private-key-pem",
                "MHcCAQEEIP",
            ),
            (
                "src/aws.py",
                aws_akia,
                "otto-secret-aws-access-key",
                "3X9K2M7P4Q8R5T1W",
            ),
            (
                ".env",
                aws_asia,
                "otto-secret-aws-access-key",
                "7Z4N9V2B6C8D3F5G",
            ),
            (
                ".env",
                aws_secret,
                "otto-secret-aws-secret-key",
                "k9Xm2Pq7Rt4Wv8Yz",
            ),
            (
                "src/gh.py",
                gh_pat,
                "otto-secret-github-token",
                "9kLmN2pQrS4tUvW6",
            ),
            (
                "src/gh.py",
                gh_oauth,
                "otto-secret-github-token",
                "7aBcD3eFgH5iJkL9",
            ),
            (
                ".env",
                gh_fg,
                "otto-secret-github-token",
                "11K9X2M7P4Q8R5T1W3V",
            ),
            (
                ".env",
                stripe_live,
                "otto-secret-stripe-key",
                "4eC39HqLyjWDarjt",
            ),
            (
                ".env",
                stripe_wh,
                "otto-secret-stripe-key",
                "9xK2mN7pQr4sT8vW",
            ),
            (".env", openai, "otto-secret-openai-key", "8kLm2Pq7Rt4Wv8Yz"),
            (
                ".env",
                anthropic,
                "otto-secret-anthropic-key",
                "9xYz2Km7Pq4Rv8Wt",
            ),
            (".env", slack, "otto-secret-slack-token", "zY8wV6uT4sR2qP9o"),
            (
                ".env",
                google,
                "otto-secret-google-api-key",
                "SyD9kL3mN7pQ2rS5",
            ),
            (
                "src/sms.py",
                twilio,
                "otto-secret-twilio-key",
                "9a8b7c6d5e4f3a2b",
            ),
            (
                ".env",
                sendgrid,
                "otto-secret-sendgrid-key",
                "zY8wV6uT4sR2qP9o",
            ),
            (
                "src/auth.ts",
                jwt_call,
                "otto-secret-jwt-hardcoded",
                "my-super-hardcoded",
            ),
            (
                "pkg/auth.go",
                jwt_go,
                "otto-secret-jwt-hardcoded",
                "hardcoded-go-hmac",
            ),
            (
                "src/client.ts",
                bearer_jwt,
                "otto-secret-jwt-token",
                "SflKxwRJSMeKKF2Q",
            ),
            (".env", db_uri, "otto-secret-db-uri", "K9x!mP2qR7vL4zW8"),
            (".env", npm_tok, "otto-secret-npm-token", "aB1cD2eF3gH4iJ5k"),
            (
                ".env",
                gitlab_tok,
                "otto-secret-gitlab-token",
                "9xK2mN7pQr4sT8vW",
            ),
            (
                "src/oauth.ts",
                generic_hi,
                "otto-secret-generic-high-entropy",
                "9kLm2Pq7Rt4Wv8Yz",
            ),
        ];

        for (file, body, expected_rule, raw_secret_fragment) in cases {
            let found = scan(file, body);
            assert!(
                found.iter().any(|f| f.rule == *expected_rule),
                "expected {expected_rule} in {file}, got: {found:?}"
            );
            for f in &found {
                assert_eq!(f.engine, ENGINE_NAME);
                assert_eq!(f.check, Check::Secret);
                assert!(f.cwe_ids.contains(&"CWE-798".to_string()));
                // Security invariant: raw secret fragment must NEVER appear in finding fields.
                assert!(!f.title.contains(raw_secret_fragment));
                assert!(!f.description.contains(raw_secret_fragment));
                assert!(!f.fix.contains(raw_secret_fragment));
                assert!(!f.fingerprint.contains(raw_secret_fragment));
            }
        }
    }

    #[test]
    fn suppresses_placeholders_public_keys_env_lookups_and_low_entropy_values() {
        let safe_cases: &[(&str, &str)] = &[
            // Public keys and certificates are NOT private keys.
            (
                "keys/pub.pem",
                "-----BEGIN PUBLIC KEY-----\nMIIBIjANBgkqhkiG9w0BAQEFAAOCAQ8A\n-----END PUBLIC KEY-----\n",
            ),
            (
                "keys/cert.pem",
                "-----BEGIN CERTIFICATE-----\nMIIDXTCCAkWgAwIBAgIJALa\n-----END CERTIFICATE-----\n",
            ),
            // Official AWS docs example key.
            (".env.example", "AWS_ACCESS_KEY_ID=AKIAIOSFODNN7EXAMPLE"),
            // Stripe publishable key (safe client-side key).
            ("src/pay.ts", "const pk = \"pk_live_51H7x9K2mN4pQ8rS6tU3vW0xY1zA2bC\";"),
            // Dynamic JWT secret from environment variable.
            ("src/auth.ts", "const tok = jwt.sign(payload, process.env.JWT_SECRET);"),
            ("src/auth.py", "tok = jwt.encode(payload, os.environ['JWT_SECRET'], algorithm='HS256')"),
            // Placeholders & templates.
            ("src/cfg.ts", "const api_key = \"your_api_key_here_1234567890\";"),
            ("src/cfg.ts", "const secret_key = \"changeme_placeholder_value_99\";"),
            ("src/cfg.ts", "const auth_token = \"xxxxxxxxxxxxxxxxxxxxxxxxxxxx\";"),
            ("src/cfg.ts", "const client_secret = \"${CLIENT_SECRET}\";"),
            ("src/cfg.ts", "const api_key = \"550e8400-e29b-41d4-a716-446655440000\";"),
            ("src/cfg.ts", "const api_key = \"https://api.example.com/v1/keys/fetch\";"),
            // DB URI with template or placeholder or localhost user==pass.
            (".env", "DATABASE_URL=postgres://user:${DB_PASS}@prod.db:5432/app"),
            (".env", "DATABASE_URL=postgres://postgres:postgres@localhost:5432/dev"),
            (".env", "DATABASE_URL=postgres://admin:changeme@db.internal:5432/app"),
            // Redacted PEM template.
            ("docs/setup.md", "-----BEGIN RSA PRIVATE KEY-----\nREDACTED_EXAMPLE_KEY\n-----END RSA PRIVATE KEY-----"),
            // Low-entropy string.
            ("src/cfg.ts", "const secret_key = \"aaaaaaaaaaaaaaaaaaaaaaaaaaaa\";"),
        ];

        for (file, body) in safe_cases {
            let found = scan(file, body);
            assert!(
                found.is_empty(),
                "expected NO findings for safe input in {file} ({body}), got: {found:?}"
            );
        }
    }

    #[test]
    fn honors_include_tests_excludes_and_scans_directory_fast() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::create_dir_all(root.join("tests")).unwrap();
        std::fs::create_dir_all(root.join("node_modules/pkg")).unwrap();

        let prod_secret = concat!("const k = \"", "AKIA", "3X9K2M7P4Q8R5T1W\";\n");
        let test_secret = concat!("const t = \"", "AKIA", "7Z4N9V2B6C8D3F5G\";\n");
        std::fs::write(root.join("src/app.ts"), prod_secret).unwrap();
        std::fs::write(root.join("tests/fixture.ts"), test_secret).unwrap();
        // node_modules must always be skipped.
        std::fs::write(root.join("node_modules/pkg/index.js"), prod_secret).unwrap();

        let cancel = CancellationToken::new();

        // include_tests = false -> only src/app.ts reported.
        let settings_no_tests = ScanSettings {
            checks: vec![Check::Secret],
            include_tests: false,
            ..Default::default()
        };
        let (run, findings_no_tests) =
            scan_roots_blocking(std::slice::from_ref(&root), &settings_no_tests, &cancel).unwrap();
        assert_eq!(run.name, ENGINE_NAME);
        assert_eq!(findings_no_tests.len(), 1);
        assert_eq!(findings_no_tests[0].path, "src/app.ts");

        // include_tests = true -> both src/app.ts and tests/fixture.ts reported (never node_modules).
        let settings_with_tests = ScanSettings {
            checks: vec![Check::Secret],
            include_tests: true,
            ..Default::default()
        };
        let (_, findings_with_tests) =
            scan_roots_blocking(std::slice::from_ref(&root), &settings_with_tests, &cancel)
                .unwrap();
        assert_eq!(findings_with_tests.len(), 2);
        assert!(findings_with_tests
            .iter()
            .all(|f| !f.path.contains("node_modules")));
    }

    #[test]
    fn pem_key_records_end_line_span_for_cross_scanner_clustering() {
        let pem = concat!(
            "line1\n",
            "-----BEGIN ",
            "RSA PRIVATE KEY-----\n",
            "MIIEpAIBAAKCAQEA7VZn6v2k9q3xLmNpQrStUvWxYz0123456789abcdefghijkl\n",
            "-----END ",
            "RSA PRIVATE KEY-----\n"
        );
        let found = scan("certs/server.key", pem);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].line, Some(2));
        assert_eq!(found[0].end_line, Some(4));
        assert_eq!(found[0].severity, Severity::Critical);
    }

    #[test]
    fn scans_one_mib_of_source_in_milliseconds() {
        // 200 files x ~5 KiB = ~1 MiB of realistic mixed source code with 20 embedded secrets.
        let filler = "export function handleRequest(req: Request, res: Response) { const id = req.params.id; return res.json({ ok: true, id }); }\n".repeat(40);
        let secret_line = concat!("const aws = \"", "AKIA", "3X9K2M7P4Q8R5T1W\";\n");
        let files: Vec<(String, String)> = (0..200)
            .map(|i| {
                let mut body = filler.clone();
                if i % 10 == 0 {
                    body.push_str(secret_line);
                }
                (format!("src/module_{i}.ts"), body)
            })
            .collect();

        // Warm up LazyLock automatons once before timing.
        let _ = scan_content(Path::new("/repo"), "warmup.ts", "const x = 1;", true);

        let started = Instant::now();
        let mut total_findings = 0usize;
        let mut total_bytes = 0usize;
        for (path, body) in &files {
            total_bytes += body.len();
            total_findings += scan_content(Path::new("/repo"), path, body, true).len();
        }
        let elapsed_us = started.elapsed().as_micros();
        eprintln!(
            "otto-secrets throughput: {} files ({} KiB) -> {} findings in {} us",
            files.len(),
            total_bytes / 1024,
            total_findings,
            elapsed_us
        );
        assert_eq!(total_findings, 20);
        assert!(
            elapsed_us < 500_000,
            "native secret scanner too slow: {elapsed_us} us for ~1 MiB"
        );
    }
}
