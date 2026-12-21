//! S3 — buckets, prefix listing, head, preview (text inline; images/PDF via
//! the size-capped `download?inline=true` stream), streamed download (§2.2),
//! plus the Edit-gated writes: upload (`s3 cp <tmp> s3://…`), delete
//! (`s3api delete-object`) and presigned GET links (`s3 presign`). All `s3api`
//! JSON except the high-level `s3 cp` / `s3 presign` calls.

use std::process::Stdio;

use otto_core::{Error, Result};
use otto_state::AwsAccountRow;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::accounts::AwsService;

/// Default / hard cap for `preview?max_bytes=`.
pub const PREVIEW_DEFAULT: u64 = 64 * 1024;
pub const PREVIEW_CAP: u64 = 1024 * 1024;
/// Download refusal threshold (§2.2).
pub const DOWNLOAD_CAP: u64 = 2 * 1024 * 1024 * 1024;
/// Inline (in-app) image/PDF preview cap — bigger objects must be downloaded.
pub const INLINE_PREVIEW_CAP: u64 = 25 * 1024 * 1024;
/// Upload cap for the in-app uploader (the body is spooled to a temp file).
pub const UPLOAD_CAP: u64 = 5 * 1024 * 1024 * 1024;
/// Presigned link lifetime: default 1 h, S3's SigV4 maximum is 7 days.
pub const PRESIGN_DEFAULT_SECS: u64 = 3600;
pub const PRESIGN_MAX_SECS: u64 = 7 * 24 * 3600;
/// `s3 cp` upload budget (a multi-GB upload over a slow link).
pub const UPLOAD_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60 * 60);

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct S3Bucket {
    pub name: String,
    pub creation_date: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub region: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BucketsResp {
    pub buckets: Vec<S3Bucket>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_token: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct BucketsQuery {
    pub region: Option<String>,
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default)]
    pub max: Option<u32>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct S3Object {
    pub key: String,
    pub size: u64,
    pub last_modified: Option<String>,
    pub storage_class: Option<String>,
    pub etag: Option<String>,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ObjectsResp {
    pub prefixes: Vec<String>,
    pub objects: Vec<S3Object>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub next_token: Option<String>,
    pub is_truncated: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct HeadResp {
    pub restore: Option<String>,
    pub archive_status: Option<String>,
    pub version_id: Option<String>,
    pub key: String,
    pub size: u64,
    pub content_type: Option<String>,
    pub last_modified: Option<String>,
    pub etag: Option<String>,
    pub metadata: Value,
    pub storage_class: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PreviewResp {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    pub truncated: bool,
    pub content_type: Option<String>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub binary: bool,
    /// How the UI should render it: `text` (in `text`), `image` / `pdf`
    /// (fetch `download?inline=true`, ≤ [`INLINE_PREVIEW_CAP`]) or `binary`
    /// (download only).
    pub kind: PreviewKind,
    /// Object size in bytes (from `head-object`), when known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub size: Option<u64>,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PreviewKind {
    Text,
    Image,
    Pdf,
    Binary,
}

#[derive(Debug, Clone, Deserialize, Default)]
pub struct ObjectsQuery {
    pub prefix: Option<String>,
    pub token: Option<String>,
    pub max: Option<u32>,
    pub region: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct KeyQuery {
    pub key: String,
    pub max_bytes: Option<u64>,
    pub region: Option<String>,
    /// `download` only: serve for in-app preview (`Content-Disposition:
    /// inline`, capped at [`INLINE_PREVIEW_CAP`]).
    pub inline: Option<bool>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct PresignReq {
    pub key: String,
    /// Link lifetime in seconds (1..=604800, default 3600).
    pub expires_in: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PresignResp {
    pub url: String,
    pub expires_at: chrono::DateTime<chrono::Utc>,
    /// Set when the account signs with temporary (SSO / assumed-role)
    /// credentials that end before `expires_at` — the link dies with them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct UploadQuery {
    pub key: String,
    pub region: Option<String>,
    /// Replace an existing object (default false ⇒ 409 when the key exists).
    pub overwrite: Option<bool>,
}

#[derive(Debug, Clone, Serialize)]
pub struct UploadResp {
    pub key: String,
    pub size: u64,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DeleteQuery {
    pub key: String,
    pub region: Option<String>,
    /// Must equal `key` on prod accounts (typed confirmation).
    pub confirm: Option<String>,
}

/// A delete on a production account needs `confirm == key`, given by a
/// person (an agent credential's confirm is refused, see
/// [`crate::access::refuse_agent_confirm`]). Other accounts need neither.
pub fn check_delete_confirm(
    env: otto_core::domain::Environment,
    account: &str,
    q: &DeleteQuery,
) -> Result<()> {
    if env != otto_core::domain::Environment::Prod {
        return Ok(());
    }
    if q.confirm.as_deref() != Some(q.key.as_str()) {
        return Err(Error::Invalid(format!(
            "'{account}' is a production account — type the object key to confirm the delete"
        )));
    }
    crate::access::refuse_agent_confirm("deleting an object on a production account")
}

/// Whether an upload must ask S3 if its key exists. A plain upload refuses an
/// existing key (409). With `overwrite=true` only an AGENT's upload to a
/// production account asks — to tell a new key (fine) from a replacement
/// (a person's call, [`check_overwrite_confirm`]); a person's overwrite, or
/// any off production, never pays the HEAD.
pub fn upload_needs_existence_check(env: otto_core::domain::Environment, overwrite: bool) -> bool {
    !overwrite
        || (env == otto_core::domain::Environment::Prod && otto_core::auth::request_is_agent())
}

/// Replacing an existing object destroys its bytes (unless the bucket keeps
/// versions), so on a production account the client-asserted
/// `overwrite=true` must come from a person — the rule a prod delete follows
/// ([`check_delete_confirm`]). A new key, or any other account, needs neither.
/// `exists` is the HEAD's answer: when S3 could not answer it, the upload may
/// replace an object, so an agent is refused (fail closed) and told why.
pub fn check_overwrite_confirm(
    env: otto_core::domain::Environment,
    overwrite: bool,
    exists: Result<bool>,
) -> Result<()> {
    if env != otto_core::domain::Environment::Prod || !overwrite {
        return Ok(());
    }
    match exists {
        Ok(false) => Ok(()),
        Ok(true) => {
            crate::access::refuse_agent_confirm("replacing an object on a production account")
        }
        Err(e) => crate::access::refuse_agent_confirm(&format!(
            "an overwrite on a production account whose key could not be checked ({e})"
        )),
    }
}

// ---------------------------------------------------------------------------
// Normalizers (pure)
// ---------------------------------------------------------------------------

fn s(v: &Value, k: &str) -> Option<String> {
    v.get(k).and_then(|x| x.as_str()).map(str::to_string)
}

pub fn normalize_buckets(v: &Value) -> Vec<S3Bucket> {
    v.get("Buckets")
        .and_then(|b| b.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|b| {
                    Some(S3Bucket {
                        name: s(b, "Name")?,
                        creation_date: s(b, "CreationDate"),
                        region: s(b, "BucketRegion"),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// `list-objects-v2` (paginated via `--max-items`/`--starting-token`, so the
/// continuation lives in `NextToken`; a raw page carries
/// `NextContinuationToken`) → folders first, then objects. The prefix
/// "directory marker" object (key == prefix) is dropped.
pub fn normalize_objects(v: &Value, prefix: &str) -> ObjectsResp {
    let prefixes: Vec<String> = v
        .get("CommonPrefixes")
        .and_then(|p| p.as_array())
        .map(|arr| arr.iter().filter_map(|p| s(p, "Prefix")).collect())
        .unwrap_or_default();
    let objects: Vec<S3Object> = v
        .get("Contents")
        .and_then(|c| c.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|o| {
                    let key = s(o, "Key")?;
                    if !prefix.is_empty() && key == prefix {
                        return None;
                    }
                    Some(S3Object {
                        key,
                        size: o.get("Size").and_then(|x| x.as_u64()).unwrap_or(0),
                        last_modified: s(o, "LastModified"),
                        storage_class: s(o, "StorageClass"),
                        etag: s(o, "ETag").map(|e| e.trim_matches('"').to_string()),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let next_token = s(v, "NextToken").or_else(|| s(v, "NextContinuationToken"));
    let is_truncated = next_token.is_some()
        || v.get("IsTruncated")
            .and_then(|x| x.as_bool())
            .unwrap_or(false);
    ObjectsResp {
        prefixes,
        objects,
        next_token,
        is_truncated,
    }
}

pub fn normalize_head(key: &str, v: &Value) -> HeadResp {
    HeadResp {
        key: key.to_string(),
        size: v.get("ContentLength").and_then(|x| x.as_u64()).unwrap_or(0),
        content_type: s(v, "ContentType"),
        last_modified: s(v, "LastModified"),
        etag: s(v, "ETag").map(|e| e.trim_matches('"').to_string()),
        metadata: v
            .get("Metadata")
            .cloned()
            .unwrap_or_else(|| Value::Object(Default::default())),
        storage_class: s(v, "StorageClass"),
        restore: s(v, "Restore"),
        archive_status: s(v, "ArchiveStatus"),
        version_id: s(v, "VersionId"),
    }
}

const TEXT_EXTS: &[&str] = &[
    "txt",
    "log",
    "json",
    "jsonl",
    "ndjson",
    "csv",
    "tsv",
    "yaml",
    "yml",
    "xml",
    "md",
    "html",
    "htm",
    "sql",
    "sh",
    "toml",
    "ini",
    "conf",
    "cfg",
    "env",
    "properties",
    "js",
    "ts",
    "py",
    "rb",
    "go",
    "rs",
];

/// Is this previewable as text? Text MIME families, the structured-data
/// application types, or — for the ubiquitous `application/octet-stream` /
/// `binary/octet-stream` / missing — a text-looking key extension (§2.2
/// "refuse non-text content types except JSON/CSV/YAML/log").
pub fn is_texty(content_type: Option<&str>, key: &str) -> bool {
    let ct = content_type
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if ct.starts_with("text/") {
        return true;
    }
    if matches!(
        ct.as_str(),
        "application/json"
            | "application/x-ndjson"
            | "application/jsonl"
            | "application/xml"
            | "application/yaml"
            | "application/x-yaml"
            | "application/csv"
            | "application/javascript"
            | "application/x-sh"
            | "application/sql"
            | "application/toml"
    ) {
        return true;
    }
    if ct.is_empty() || ct == "application/octet-stream" || ct == "binary/octet-stream" {
        let ext = key.rsplit('.').next().unwrap_or("");
        // `.gz`-style suffixes are NOT text even if the stem is.
        return TEXT_EXTS.iter().any(|e| ext.eq_ignore_ascii_case(e));
    }
    false
}

/// Bytes → preview text; a NUL byte in the sample means binary regardless of
/// the declared type.
pub fn preview_from_bytes(
    bytes: &[u8],
    content_type: Option<String>,
    total_size: Option<u64>,
    key: &str,
) -> PreviewResp {
    let texty = is_texty(content_type.as_deref(), key) && !bytes.contains(&0);
    if !texty {
        return PreviewResp {
            text: None,
            truncated: false,
            kind: preview_kind(content_type.as_deref(), key),
            content_type,
            binary: true,
            size: total_size,
        };
    }
    let truncated = total_size.map(|t| t > bytes.len() as u64).unwrap_or(false);
    PreviewResp {
        text: Some(String::from_utf8_lossy(bytes).into_owned()),
        truncated,
        content_type,
        binary: false,
        kind: PreviewKind::Text,
        size: total_size,
    }
}

const IMAGE_EXTS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "ico", "avif",
];

/// How a non-text object can be previewed: by MIME type first, then (for the
/// generic octet-stream / missing types S3 often stores) by key extension.
pub fn preview_kind(content_type: Option<&str>, key: &str) -> PreviewKind {
    let ct = content_type
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    if ct.starts_with("image/") {
        return PreviewKind::Image;
    }
    if ct == "application/pdf" {
        return PreviewKind::Pdf;
    }
    if ct.is_empty() || ct == "application/octet-stream" || ct == "binary/octet-stream" {
        let ext = key.rsplit('.').next().unwrap_or("");
        if IMAGE_EXTS.iter().any(|e| ext.eq_ignore_ascii_case(e)) {
            return PreviewKind::Image;
        }
        if ext.eq_ignore_ascii_case("pdf") {
            return PreviewKind::Pdf;
        }
    }
    PreviewKind::Binary
}

/// The MIME type to serve an inline preview with: the stored type when it is
/// already specific, else one derived from the extension (WKWebView will not
/// render `application/octet-stream` as an image or PDF).
pub fn inline_content_type(content_type: Option<&str>, key: &str) -> String {
    let ct = content_type.unwrap_or("").trim();
    let generic = ct.is_empty()
        || ct.eq_ignore_ascii_case("application/octet-stream")
        || ct.eq_ignore_ascii_case("binary/octet-stream");
    if !generic {
        return ct.to_string();
    }
    let ext = key.rsplit('.').next().unwrap_or("");
    let mime = if ext.eq_ignore_ascii_case("png") {
        "image/png"
    } else if ext.eq_ignore_ascii_case("jpg") || ext.eq_ignore_ascii_case("jpeg") {
        "image/jpeg"
    } else if ext.eq_ignore_ascii_case("gif") {
        "image/gif"
    } else if ext.eq_ignore_ascii_case("webp") {
        "image/webp"
    } else if ext.eq_ignore_ascii_case("svg") {
        "image/svg+xml"
    } else if ext.eq_ignore_ascii_case("bmp") {
        "image/bmp"
    } else if ext.eq_ignore_ascii_case("ico") {
        "image/x-icon"
    } else if ext.eq_ignore_ascii_case("avif") {
        "image/avif"
    } else if ext.eq_ignore_ascii_case("pdf") {
        "application/pdf"
    } else {
        "application/octet-stream"
    };
    mime.to_string()
}

/// Guard against `..`, leading `/` and control chars in a caller-supplied key
/// (keys are passed as argv, never a shell, but a tidy 400 beats a CLI error).
pub fn validate_key(key: &str) -> Result<()> {
    if key.is_empty() || key.len() > 1024 {
        return Err(Error::Invalid("key must be 1..1024 chars".into()));
    }
    if key.chars().any(|c| c.is_control()) {
        return Err(Error::Invalid("key contains control characters".into()));
    }
    crate::cli::reject_url_param_expansion("key", key)?;
    Ok(())
}

pub fn validate_bucket(b: &str) -> Result<()> {
    if b.len() < 3
        || b.len() > 63
        || b.starts_with(['-', '.'])
        || b.ends_with(['-', '.'])
        || !b
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '.')
    {
        return Err(Error::Invalid(format!("invalid bucket name '{b}'")));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Calls
// ---------------------------------------------------------------------------

pub async fn list_buckets(
    svc: &AwsService,
    a: &AwsAccountRow,
    region: Option<&str>,
) -> Result<BucketsResp> {
    list_buckets_paged(
        svc,
        a,
        &BucketsQuery {
            region: region.map(str::to_string),
            token: None,
            max: None,
        },
    )
    .await
}

pub async fn list_buckets_paged(
    svc: &AwsService,
    a: &AwsAccountRow,
    q: &BucketsQuery,
) -> Result<BucketsResp> {
    let region = q.region.as_deref();
    let max_num = q.max.map(|m| m.clamp(1, 1000));
    let raw_token = q.token.as_deref().filter(|t| !t.is_empty());
    if let Some(t) = raw_token {
        crate::cli::reject_url_param_expansion("token", t)?;
    }
    let native_tok = raw_token.and_then(crate::native::native_token);
    let is_cli_token = raw_token.is_some() && native_tok.is_none();

    if !is_cli_token {
        if let Some(t) = svc.native_target(a, region).await? {
            if let Some(v) = crate::native::fallback(
                crate::native::s3_list_buckets_paged(&t, max_num, native_tok).await,
            )? {
                svc.touch(a).await;
                let next_token = s(&v, "NextToken")
                    .or_else(|| s(&v, "ContinuationToken"))
                    .filter(|t| !t.is_empty());
                return Ok(BucketsResp {
                    buckets: normalize_buckets(&v),
                    next_token,
                });
            }
        }
        if native_tok.is_some() {
            return Err(crate::native::foreign_token_error());
        }
    }

    let max_arg;
    let tok_arg;
    let mut args: Vec<&str> = vec!["s3api", "list-buckets"];
    if let Some(m) = max_num {
        max_arg = m.to_string();
        args.extend(["--max-buckets", max_arg.as_str()]);
    }
    if let Some(t) = raw_token {
        tok_arg = format!("--continuation-token={t}");
        args.push(tok_arg.as_str());
    }
    let v = svc.run_json(a, region, &args).await?;
    let next_token = s(&v, "ContinuationToken")
        .or_else(|| s(&v, "NextToken"))
        .filter(|t| !t.is_empty());
    Ok(BucketsResp {
        buckets: normalize_buckets(&v),
        next_token,
    })
}

pub async fn list_objects(
    svc: &AwsService,
    a: &AwsAccountRow,
    bucket: &str,
    q: &ObjectsQuery,
) -> Result<ObjectsResp> {
    validate_bucket(bucket)?;
    let prefix = q.prefix.clone().unwrap_or_default();
    if !prefix.is_empty() {
        crate::cli::reject_url_param_expansion("prefix", &prefix)?;
    }
    let max_num = q.max.unwrap_or(500).clamp(1, 1000);
    let raw_token = q.token.as_deref().filter(|t| !t.is_empty());
    if let Some(t) = raw_token {
        crate::cli::reject_url_param_expansion("token", t)?;
    }
    let native_tok = raw_token.and_then(crate::native::native_token);
    let is_cli_token = raw_token.is_some() && native_tok.is_none();

    if !is_cli_token {
        if let Some(t) = svc.native_target(a, q.region.as_deref()).await? {
            if let Some(v) = crate::native::fallback(
                crate::native::s3_list_objects_v2(&t, bucket, &prefix, max_num, native_tok).await,
            )? {
                svc.touch(a).await;
                return Ok(normalize_objects(&v, &prefix));
            }
        }
        if native_tok.is_some() {
            return Err(crate::native::foreign_token_error());
        }
    }

    let max = max_num.to_string();
    let prefix_arg;
    let token_arg;
    let mut args: Vec<&str> = vec![
        "s3api",
        "list-objects-v2",
        "--bucket",
        bucket,
        "--delimiter",
        "/",
        "--max-items",
        &max,
    ];
    if !prefix.is_empty() {
        prefix_arg = format!("--prefix={prefix}");
        args.push(prefix_arg.as_str());
    }
    if let Some(t) = raw_token {
        token_arg = format!("--starting-token={t}");
        args.push(token_arg.as_str());
    }
    let v = svc.run_json(a, q.region.as_deref(), &args).await?;
    Ok(normalize_objects(&v, &prefix))
}

pub async fn head_object(
    svc: &AwsService,
    a: &AwsAccountRow,
    bucket: &str,
    key: &str,
    region: Option<&str>,
) -> Result<HeadResp> {
    validate_bucket(bucket)?;
    validate_key(key)?;
    let native = match svc.native_target(a, region).await? {
        Some(t) => crate::native::fallback(crate::native::s3_head_object(&t, bucket, key).await)?,
        None => None,
    };
    let v = match native {
        Some(v) => {
            svc.touch(a).await;
            v
        }
        None => {
            let key_arg = format!("--key={key}");
            svc.run_json(
                a,
                region,
                &["s3api", "head-object", "--bucket", bucket, key_arg.as_str()],
            )
            .await?
        }
    };
    Ok(normalize_head(key, &v))
}

/// Ranged `get-object` into a temp file under `<data_dir>/tmp` (the CLI's
/// `get-object` insists on an outfile), then classify + read.
pub async fn preview(
    svc: &AwsService,
    a: &AwsAccountRow,
    bucket: &str,
    key: &str,
    max_bytes: Option<u64>,
    region: Option<&str>,
) -> Result<PreviewResp> {
    validate_bucket(bucket)?;
    validate_key(key)?;
    let max = max_bytes.unwrap_or(PREVIEW_DEFAULT).clamp(1, PREVIEW_CAP);
    // One spawn instead of two when the key already looks like text: the
    // ranged get-object's own JSON carries ContentType + ContentRange, which
    // is everything the head call would have told us. Unknown extensions
    // still head first so a 2 GB binary is never range-read for nothing.
    if is_texty(None, key) {
        match ranged_get(svc, a, bucket, key, max, region).await {
            Ok((bytes, meta)) => {
                let size = meta.total_size();
                return Ok(preview_from_bytes(&bytes, meta.content_type, size, key));
            }
            // An empty object cannot satisfy `bytes=0-N`: take the head path.
            Err(Error::Invalid(m)) if is_invalid_range(&m) => {}
            Err(e) => return Err(e),
        }
    }
    let head = head_object(svc, a, bucket, key, region).await?;
    if !is_texty(head.content_type.as_deref(), key) {
        return Ok(PreviewResp {
            text: None,
            truncated: false,
            kind: preview_kind(head.content_type.as_deref(), key),
            content_type: head.content_type,
            binary: true,
            size: Some(head.size),
        });
    }
    if head.size == 0 {
        return Ok(preview_from_bytes(&[], head.content_type, Some(0), key));
    }
    let (bytes, _) = ranged_get(svc, a, bucket, key, max, region).await?;
    Ok(preview_from_bytes(
        &bytes,
        head.content_type,
        Some(head.size),
        key,
    ))
}

/// What a ranged `get-object` printed about the object.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RangedMeta {
    pub content_type: Option<String>,
    pub content_length: Option<u64>,
    /// `bytes 0-99/12345`.
    pub content_range: Option<String>,
}

impl RangedMeta {
    pub fn from_json(v: &Value) -> Self {
        Self {
            content_type: s(v, "ContentType"),
            content_length: v.get("ContentLength").and_then(|x| x.as_u64()),
            content_range: s(v, "ContentRange"),
        }
    }

    /// The whole object's size: the `/total` of ContentRange, else (no range
    /// applied — the object fit) ContentLength.
    pub fn total_size(&self) -> Option<u64> {
        self.content_range
            .as_deref()
            .and_then(|r| r.rsplit('/').next())
            .and_then(|t| t.trim().parse().ok())
            .or(self.content_length)
    }
}

fn is_invalid_range(msg: &str) -> bool {
    msg.contains("InvalidRange") || msg.contains("not satisfiable")
}

/// Ranged `get-object`: streams directly into memory over native SigV4 HTTP
/// when static creds exist (zero temp-file I/O), falling back to the CLI's
/// temp-file `get-object` otherwise.
async fn ranged_get(
    svc: &AwsService,
    a: &AwsAccountRow,
    bucket: &str,
    key: &str,
    max: u64,
    region: Option<&str>,
) -> Result<(Vec<u8>, RangedMeta)> {
    if let Some(t) = svc.native_target(a, region).await? {
        if let Some((bytes, content_type, content_length, content_range)) =
            crate::native::fallback(crate::native::s3_get_object_range(&t, bucket, key, max).await)?
        {
            svc.touch(a).await;
            return Ok((
                bytes,
                RangedMeta {
                    content_type,
                    content_length,
                    content_range,
                },
            ));
        }
    }
    // Scratch file at an Otto-owned location: <data_dir>/tmp/<fresh ULID>.
    // `bucket`/`key` only ever travel as argv to the CLI, never into the path.
    let tmp_dir = crate::paths::owned_dir(&svc.data_dir, "tmp")?;
    let tmp = crate::paths::owned_file(&tmp_dir, &otto_core::new_id(), "")?;
    let tmp_s = tmp.to_string_lossy().into_owned();
    let range = format!("bytes=0-{}", max - 1);
    let res = svc
        .run(
            a,
            region,
            &[
                "s3api",
                "get-object",
                "--bucket",
                bucket,
                "--key",
                key,
                "--range",
                &range,
                &tmp_s,
            ],
        )
        .await;
    // Async fs: up to 1 MB must not be read on a runtime worker thread.
    let bytes = tokio::fs::read(&tmp).await.unwrap_or_default();
    let _ = tokio::fs::remove_file(&tmp).await;
    let out = res?;
    let meta = crate::cli::parse_stdout(&out.stdout)
        .map(|v| RangedMeta::from_json(&v))
        .unwrap_or_default();
    Ok((bytes, meta))
}

/// A running `aws s3 cp s3://b/k -` whose stdout is streamed to the client;
/// dropping the stream kills the child (`kill_on_drop`).
pub struct DownloadStream {
    pub head: HeadResp,
    pub body: axum::body::Body,
}

pub async fn download(
    svc: &AwsService,
    a: &AwsAccountRow,
    bucket: &str,
    key: &str,
    region: Option<&str>,
    inline: bool,
) -> Result<DownloadStream> {
    download_with_cap(svc, a, bucket, key, region, inline, None).await
}

pub async fn download_with_cap(
    svc: &AwsService,
    a: &AwsAccountRow,
    bucket: &str,
    key: &str,
    region: Option<&str>,
    inline: bool,
    max_bytes: Option<u64>,
) -> Result<DownloadStream> {
    validate_bucket(bucket)?;
    validate_key(key)?;
    // Head first so over-cap / 404 / 403 objects never consume a transfer slot
    // or spawn a wasted Python process.
    let head = head_object(svc, a, bucket, key, region).await?;
    if inline && head.size > INLINE_PREVIEW_CAP {
        return Err(Error::PayloadTooLarge(format!(
            "object is {:.1} MB; in-app preview is capped at {} MB — use Download instead",
            head.size as f64 / 1_048_576.0,
            INLINE_PREVIEW_CAP / 1_048_576
        )));
    }
    let effective_cap = if inline {
        INLINE_PREVIEW_CAP
    } else {
        max_bytes.map_or(DOWNLOAD_CAP, |m| m.clamp(1, DOWNLOAD_CAP))
    };
    if head.size > effective_cap {
        return Err(Error::PayloadTooLarge(if effective_cap < DOWNLOAD_CAP {
            format!(
                "object is {:.1} MB; the in-browser download cap is {:.0} MB — use Download to folder or a presigned link",
                head.size as f64 / 1_048_576.0,
                effective_cap as f64 / 1_048_576.0
            )
        } else {
            format!(
                "object is {} bytes; the in-app download cap is 2 GiB — use the CLI",
                head.size
            )
        }));
    }
    let permit = crate::cli::acquire_transfer_permit(crate::cli::TRANSFER_ACQUIRE_TIMEOUT).await?;
    let (bin, env) = svc.bin_and_env(a, region).await?;
    let uri = format!("s3://{bucket}/{key}");
    let mut child = otto_core::aws_env::apply_aws_env(
        tokio::process::Command::new(&bin).args(["s3", "cp", &uri, "-", "--no-progress"]),
        env.iter().map(|(k, v)| (k.as_str(), v.as_str())),
    )
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::null())
    .kill_on_drop(true)
    .spawn()
    .map_err(|e| Error::Internal(format!("spawn aws s3 cp: {e}")))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| Error::Internal("no stdout on aws s3 cp".into()))?;
    svc.repo.touch_used(&a.id).await;
    Ok(DownloadStream {
        head,
        body: axum::body::Body::from_stream(capped_child_stream_with_limits(
            child,
            stdout,
            effective_cap,
            Some(permit),
            crate::cli::TRANSFER_IDLE_TIMEOUT,
            crate::cli::DOWNLOAD_TIMEOUT,
        )),
    })
}

/// Stream `stdout` in 64 KiB chunks, ending with an error once more than
/// `cap` bytes arrived or if the child stalls past `idle_timeout` / exceeds
/// `overall_timeout`. A pump task owns the child and the transfer permit and
/// races the whole request (read + hand-off) against the deadline and the
/// receiver going away, so a paused or dropped client releases the slot.
#[cfg_attr(not(test), allow(dead_code))]
fn capped_child_stream(
    child: tokio::process::Child,
    stdout: tokio::process::ChildStdout,
    cap: u64,
) -> impl futures_util::Stream<Item = std::result::Result<bytes::Bytes, std::io::Error>> {
    capped_child_stream_with_limits(
        child,
        stdout,
        cap,
        None,
        crate::cli::TRANSFER_IDLE_TIMEOUT,
        crate::cli::DOWNLOAD_TIMEOUT,
    )
}

fn capped_child_stream_with_limits(
    child: tokio::process::Child,
    stdout: tokio::process::ChildStdout,
    cap: u64,
    permit: Option<tokio::sync::OwnedSemaphorePermit>,
    idle_timeout: std::time::Duration,
    overall_timeout: std::time::Duration,
) -> impl futures_util::Stream<Item = std::result::Result<bytes::Bytes, std::io::Error>> {
    use std::io::{Error as IoError, ErrorKind};
    let deadline = tokio::time::Instant::now() + overall_timeout;
    let (tx, rx) = tokio::sync::mpsc::channel::<std::result::Result<bytes::Bytes, IoError>>(2);
    // The pump owns the child + permit and races the WHOLE transfer (read AND
    // the hand-off to the client) against the overall deadline and the
    // receiver going away. A paused/stalled reader never polls the body, so a
    // poll-driven stream would hold the transfer slot past the deadline.
    tokio::spawn(async move {
        use tokio::io::AsyncReadExt;
        let mut child = child;
        let mut stdout = stdout;
        let tx_err = tx.clone();
        let pump = async {
            let mut sent = 0u64;
            loop {
                let mut buf = vec![0u8; 64 * 1024];
                let n = match tokio::time::timeout(idle_timeout, stdout.read(&mut buf)).await {
                    Err(_) => {
                        return Some(IoError::new(
                            ErrorKind::TimedOut,
                            "download stalled before completing",
                        ))
                    }
                    Ok(Ok(0)) => break,
                    Ok(Err(e)) => return Some(e),
                    Ok(Ok(n)) => n,
                };
                sent += n as u64;
                if sent > cap {
                    // Abort the body (the client sees a truncated transfer,
                    // never a silently short file).
                    return Some(IoError::other(format!(
                        "object grew past the {cap}-byte cap during the transfer"
                    )));
                }
                buf.truncate(n);
                match tokio::time::timeout(idle_timeout, tx.send(Ok(bytes::Bytes::from(buf)))).await
                {
                    Ok(Ok(())) => {}
                    Ok(Err(_)) => return None, // receiver dropped
                    Err(_) => {
                        return Some(IoError::new(
                            ErrorKind::TimedOut,
                            "download client stopped reading",
                        ))
                    }
                }
            }
            match child.wait().await {
                Ok(status) if status.success() => None,
                Ok(status) => Some(IoError::other(format!("S3 download exited with {status}"))),
                Err(error) => Some(error),
            }
        };
        let failure = tokio::select! {
            () = tx_err.closed() => None,
            () = tokio::time::sleep_until(deadline) => Some(IoError::new(
                ErrorKind::TimedOut,
                "download exceeded overall transfer deadline",
            )),
            f = pump => f,
        };
        // Release the child and the transfer slot BEFORE (possibly) waiting
        // for a paused client to collect the terminal error.
        let _ = child.start_kill();
        drop(child);
        drop(permit);
        if let Some(e) = failure {
            tokio::select! {
                () = tx_err.closed() => {}
                _ = tx_err.send(Err(e)) => {}
            }
        }
    });
    futures_util::stream::unfold(rx, |mut rx| async move {
        let item = rx.recv().await?;
        Some((item, rx))
    })
}

// ---------------------------------------------------------------------------
// Writes (Edit) + presign
// ---------------------------------------------------------------------------

/// Does `bucket/key` exist? `head-object` answers 404 for a missing key.
pub async fn object_exists(
    svc: &AwsService,
    a: &AwsAccountRow,
    bucket: &str,
    key: &str,
    region: Option<&str>,
) -> Result<bool> {
    match head_object(svc, a, bucket, key, region).await {
        Ok(_) => Ok(true),
        Err(Error::Invalid(m)) if m.contains("(404)") || m.contains("Not Found") => Ok(false),
        Err(e) => Err(e),
    }
}

/// Upload the spooled file at `path` to `s3://bucket/key` (`s3 cp` handles
/// multipart for big bodies).
pub async fn upload_file(
    svc: &AwsService,
    a: &AwsAccountRow,
    bucket: &str,
    key: &str,
    path: &std::path::Path,
    content_type: Option<&str>,
    region: Option<&str>,
) -> Result<()> {
    validate_bucket(bucket)?;
    validate_key(key)?;
    if key.ends_with('/') {
        return Err(Error::Invalid(
            "the object key ends with '/' — add a file name".into(),
        ));
    }
    let src = path.to_string_lossy().into_owned();
    let uri = format!("s3://{bucket}/{key}");
    let mut args: Vec<&str> = vec!["s3", "cp", &src, &uri, "--no-progress"];
    let ct = content_type.map(str::trim).filter(|c| {
        !c.is_empty() && c.len() <= 255 && !c.starts_with('-') && !c.chars().any(char::is_control)
    });
    if let Some(ct) = ct {
        args.extend(["--content-type", ct]);
    }
    // An hour-long upload must not pin one of the 10 list slots (N2).
    crate::cli::uncapped(svc.run_with(a, region, &args, UPLOAD_TIMEOUT, None)).await?;
    Ok(())
}

/// Stream a request body of exactly `len` bytes into `aws s3 cp - s3://b/k`
/// (F9): no temp-file copy, no CLI-cap slot (N2). The CLI reads stdin in
/// multipart-sized chunks, so the daemon holds one chunk at a time and
/// back-pressure reaches the client through the pipe.
///
/// If the body ends early, errors, or this future is dropped (client
/// disconnect), the child is killed BEFORE stdin reaches EOF — so `s3 cp`
/// never completes a truncated object — and a detached cleanup aborts any
/// multipart upload it had started for this key, so no orphaned parts are
/// left behind to be billed.
#[allow(clippy::too_many_arguments)]
pub async fn upload_stream<St, E>(
    svc: &AwsService,
    a: &AwsAccountRow,
    bucket: &str,
    key: &str,
    body: St,
    len: u64,
    content_type: Option<&str>,
    region: Option<&str>,
) -> Result<u64>
where
    St: futures_util::Stream<Item = std::result::Result<bytes::Bytes, E>> + Unpin,
    E: std::fmt::Display,
{
    use futures_util::StreamExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    validate_bucket(bucket)?;
    validate_key(key)?;
    if key.ends_with('/') {
        return Err(Error::Invalid(
            "the object key ends with '/' — add a file name".into(),
        ));
    }
    let (bin, env) = svc.bin_and_env(a, region).await?;
    let uri = format!("s3://{bucket}/{key}");
    let size = len.to_string();
    let mut args: Vec<&str> = vec![
        "s3",
        "cp",
        "-",
        &uri,
        "--no-progress",
        "--expected-size",
        &size,
    ];
    let ct = content_type.map(str::trim).filter(|c| {
        !c.is_empty() && c.len() <= 255 && !c.starts_with('-') && !c.chars().any(char::is_control)
    });
    if let Some(ct) = ct {
        args.extend(["--content-type", ct]);
    }
    let _permit = crate::cli::acquire_transfer_permit(crate::cli::TRANSFER_ACQUIRE_TIMEOUT).await?;
    let started = chrono::Utc::now();
    let mut child = otto_core::aws_env::apply_aws_env(
        tokio::process::Command::new(&bin).args(&args),
        env.iter().map(|(k, v)| (k.as_str(), v.as_str())),
    )
    .stdin(Stdio::piped())
    .stdout(Stdio::null())
    .stderr(Stdio::piped())
    .kill_on_drop(true)
    .spawn()
    .map_err(|e| Error::Internal(format!("spawn aws s3 cp: {e}")))?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| Error::Internal("no stdin on aws s3 cp".into()))?;
    let stderr = child.stderr.take();
    // Drained alongside so a chatty child never blocks on a full stderr pipe.
    let stderr_task = tokio::spawn(async move {
        let mut buf = String::new();
        if let Some(e) = stderr {
            let _ = e.take(64 * 1024).read_to_string(&mut buf).await;
        }
        buf
    });
    let mut guard = AbortOnDrop {
        child: Some(child),
        bin,
        env,
        bucket: bucket.to_string(),
        key: key.to_string(),
        started,
        armed: true,
    };
    let pump = async {
        let mut body = body;
        let mut sent: u64 = 0;
        let mut broken = false;
        while let Some(chunk) = tokio::time::timeout(crate::cli::TRANSFER_IDLE_TIMEOUT, body.next())
            .await
            .map_err(|_| Error::Upstream("upload stalled waiting for request body".into()))?
        {
            let chunk = chunk.map_err(|e| Error::Invalid(format!("upload interrupted: {e}")))?;
            sent += chunk.len() as u64;
            if sent > len {
                return Err(Error::Invalid(
                    "upload body is longer than its Content-Length".into(),
                ));
            }
            match tokio::time::timeout(crate::cli::TRANSFER_IDLE_TIMEOUT, stdin.write_all(&chunk))
                .await
            {
                Err(_) => {
                    return Err(Error::Upstream(
                        "upload stalled writing to aws s3 cp".into(),
                    ));
                }
                Ok(Err(_)) => {
                    // The child exited (bad credentials, denied…): its status and
                    // stderr below say why.
                    broken = true;
                    break;
                }
                Ok(Ok(())) => {}
            }
        }
        if !broken && sent != len {
            return Err(Error::Invalid(format!(
                "upload interrupted: received {sent} of {len} bytes"
            )));
        }
        // EOF only for a complete body — this is what lets `s3 cp` finish.
        drop(stdin);
        let child = guard
            .child
            .as_mut()
            .ok_or_else(|| Error::Internal("aws s3 cp child missing".into()))?;
        let status = child
            .wait()
            .await
            .map_err(|e| Error::Internal(format!("aws s3 cp: {e}")))?;
        Ok::<_, Error>((status.code().unwrap_or(-1), sent))
    };
    let (code, sent) = match tokio::time::timeout(UPLOAD_TIMEOUT, pump).await {
        Ok(r) => r?,
        Err(_) => {
            return Err(Error::Upstream(format!(
                "aws s3 cp timed out after {}s",
                UPLOAD_TIMEOUT.as_secs()
            )))
        }
    };
    let stderr = stderr_task.await.unwrap_or_default();
    if code != 0 {
        // A failed `s3 cp` aborts its own multipart upload; the armed guard
        // re-checks anyway.
        return Err(crate::cli::error_for(&crate::cli::CliOutput {
            status: code,
            stdout: String::new(),
            stderr,
            duration_ms: 0,
        }));
    }
    guard.armed = false;
    svc.repo.touch_used(&a.id).await;
    Ok(sent)
}

/// Kills an unfinished `s3 cp -` and aborts the multipart upload(s) it opened
/// for its key — on any early exit, including the handler future being dropped
/// when the client disconnects.
struct AbortOnDrop {
    child: Option<tokio::process::Child>,
    bin: std::path::PathBuf,
    env: Vec<(String, String)>,
    bucket: String,
    key: String,
    started: chrono::DateTime<chrono::Utc>,
    armed: bool,
}

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let Some(mut child) = self.child.take() else {
            return;
        };
        let Ok(rt) = tokio::runtime::Handle::try_current() else {
            return; // runtime shutting down: kill_on_drop still ends the child
        };
        let (bin, env) = (std::mem::take(&mut self.bin), std::mem::take(&mut self.env));
        let (bucket, key, started) = (
            std::mem::take(&mut self.bucket),
            std::mem::take(&mut self.key),
            self.started,
        );
        rt.spawn(async move {
            // Kill and reap first: once the child is gone it can no longer
            // create or complete an upload behind our back.
            let _ = child.kill().await;
            match abort_orphan_uploads(&bin, &env, &bucket, &key, started).await {
                Ok(0) => {}
                Ok(n) => tracing::info!(bucket, n, "aborted interrupted S3 multipart upload"),
                Err(e) => tracing::warn!(
                    bucket,
                    "could not abort an interrupted S3 multipart upload: {e}"
                ),
            }
        });
    }
}

/// Abort the multipart uploads for exactly `key` that were initiated at or
/// after `since` (minus clock slack). Returns how many were aborted.
pub async fn abort_orphan_uploads(
    bin: &std::path::Path,
    env: &[(String, String)],
    bucket: &str,
    key: &str,
    since: chrono::DateTime<chrono::Utc>,
) -> Result<usize> {
    let argv = |a: &[&str]| -> Vec<String> {
        a.iter()
            .map(|s| s.to_string())
            .chain(["--output".to_string(), "json".to_string()])
            .collect()
    };
    let list = argv(&[
        "s3api",
        "list-multipart-uploads",
        "--bucket",
        bucket,
        "--prefix",
        key,
    ]);
    let v = crate::cli::background(crate::cli::run_json(
        bin,
        &list,
        env,
        crate::cli::DEFAULT_TIMEOUT,
    ))
    .await?;
    let ids = orphan_upload_ids(&v, key, since - chrono::Duration::seconds(30));
    for id in &ids {
        let abort = argv(&[
            "s3api",
            "abort-multipart-upload",
            "--bucket",
            bucket,
            "--key",
            key,
            "--upload-id",
            id,
        ]);
        crate::cli::background(crate::cli::run(
            bin,
            &abort,
            env,
            crate::cli::DEFAULT_TIMEOUT,
            None,
        ))
        .await?;
    }
    Ok(ids.len())
}

/// Upload ids in a `list-multipart-uploads` answer for exactly `key`,
/// initiated at/after `since` — never someone else's older upload of the key.
fn orphan_upload_ids(v: &Value, key: &str, since: chrono::DateTime<chrono::Utc>) -> Vec<String> {
    v.get("Uploads")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|u| u.get("Key").and_then(Value::as_str) == Some(key))
        .filter(|u| {
            u.get("Initiated")
                .and_then(Value::as_str)
                .and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok())
                .is_some_and(|t| t >= since)
        })
        .filter_map(|u| u.get("UploadId").and_then(Value::as_str).map(String::from))
        .collect()
}

pub async fn delete_object(
    svc: &AwsService,
    a: &AwsAccountRow,
    bucket: &str,
    key: &str,
    region: Option<&str>,
) -> Result<()> {
    validate_bucket(bucket)?;
    validate_key(key)?;
    let key_arg = format!("--key={key}");
    svc.run(
        a,
        region,
        &[
            "s3api",
            "delete-object",
            "--bucket",
            bucket,
            key_arg.as_str(),
        ],
    )
    .await?;
    Ok(())
}

/// Clamp a requested presign lifetime into S3's SigV4 window.
pub fn presign_secs(requested: Option<u64>) -> u64 {
    requested
        .unwrap_or(PRESIGN_DEFAULT_SECS)
        .clamp(1, PRESIGN_MAX_SECS)
}

pub async fn presign(
    svc: &AwsService,
    a: &AwsAccountRow,
    bucket: &str,
    req: &PresignReq,
    region: Option<&str>,
) -> Result<PresignResp> {
    validate_bucket(bucket)?;
    validate_key(&req.key)?;
    let secs = presign_secs(req.expires_in);
    let secs_s = secs.to_string();
    let uri = format!("s3://{bucket}/{}", req.key);
    let out = svc
        .run(a, region, &["s3", "presign", &uri, "--expires-in", &secs_s])
        .await?;
    let url = out.stdout.trim().to_string();
    if !url.starts_with("http") {
        return Err(Error::Upstream(
            "aws s3 presign returned no URL — check the CLI version (v2 required)".into(),
        ));
    }
    let expires_at = chrono::Utc::now() + chrono::Duration::seconds(secs as i64);
    let warning = svc
        .temporary_credentials_expiry(a)
        .filter(|creds_end| *creds_end < expires_at)
        .map(|creds_end| {
            format!(
                "Signed with temporary credentials: the link stops working when they expire ({} UTC), before the requested lifetime",
                creds_end.format("%Y-%m-%d %H:%M")
            )
        });
    Ok(PresignResp {
        url,
        expires_at,
        warning,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// S6-304: on prod an agent credential's correct delete confirm is
    /// refused; a person's is accepted.
    #[tokio::test]
    async fn an_agent_credential_cannot_confirm_a_prod_delete() {
        use otto_core::auth::{with_request_credential, RequestCredential};
        use otto_core::domain::Environment;
        let q = DeleteQuery {
            key: "a/b.txt".into(),
            region: None,
            confirm: Some("a/b.txt".into()),
        };
        let agent = RequestCredential {
            agent: true,
            root_withheld: false,
        };
        let refused = with_request_credential(agent, async {
            check_delete_confirm(Environment::Prod, "acct", &q)
        })
        .await;
        assert!(matches!(refused, Err(Error::Forbidden(_))), "{refused:?}");
        let person = RequestCredential::default();
        let ok = with_request_credential(person, async {
            check_delete_confirm(Environment::Prod, "acct", &q)
        })
        .await;
        assert!(ok.is_ok(), "{ok:?}");
        // Off prod no confirm is asked for, so there is none to refuse.
        let dev = with_request_credential(agent, async {
            check_delete_confirm(Environment::Dev, "acct", &q)
        })
        .await;
        assert!(dev.is_ok());
    }

    /// F7: `overwrite=true` replacing an existing object on a production
    /// account is a person's call; a new key, or a dev account, is not. A
    /// HEAD that could not answer fails closed for an agent.
    #[tokio::test]
    async fn an_agent_credential_cannot_replace_a_prod_object() {
        use otto_core::auth::{with_request_credential, RequestCredential};
        use otto_core::domain::Environment;
        let agent = RequestCredential {
            agent: true,
            root_withheld: false,
        };
        let person = RequestCredential::default();
        let check =
            |cred: RequestCredential, env: Environment, overwrite: bool, exists: Result<bool>| {
                with_request_credential(cred, async move {
                    check_overwrite_confirm(env, overwrite, exists)
                })
            };
        match check(agent, Environment::Prod, true, Ok(true)).await {
            Err(Error::Forbidden(msg)) => assert!(
                msg.contains("replacing an object on a production account"),
                "{msg}"
            ),
            other => panic!("an agent replaced a prod object: {other:?}"),
        }
        let unknown = Err(Error::Invalid("head-object failed (403)".into()));
        match check(agent, Environment::Prod, true, unknown).await {
            Err(Error::Forbidden(msg)) => assert!(
                msg.contains("could not be checked") && msg.contains("head-object failed (403)"),
                "{msg}"
            ),
            other => panic!("an unanswered HEAD let an agent overwrite on prod: {other:?}"),
        }
        for (env, overwrite, exists) in [
            (Environment::Prod, true, false),
            (Environment::Prod, false, true),
            (Environment::Dev, true, true),
            (Environment::Staging, true, true),
        ] {
            assert!(
                check(agent, env, overwrite, Ok(exists)).await.is_ok(),
                "{env:?} overwrite={overwrite} exists={exists}"
            );
        }
        assert!(check(person, Environment::Prod, true, Ok(true))
            .await
            .is_ok());
        // Who pays the HEAD: a plain upload always; an overwrite only for an
        // agent on production.
        let needs = |cred: RequestCredential, env: Environment, overwrite: bool| {
            with_request_credential(
                cred,
                async move { upload_needs_existence_check(env, overwrite) },
            )
        };
        assert!(needs(person, Environment::Prod, false).await);
        assert!(!needs(person, Environment::Prod, true).await);
        assert!(needs(agent, Environment::Prod, true).await);
        assert!(!needs(agent, Environment::Dev, true).await);
        assert!(needs(agent, Environment::Dev, false).await);
    }

    #[tokio::test]
    async fn download_stream_stops_at_the_cap() {
        use futures_util::StreamExt;
        let spawn = || {
            let mut child = tokio::process::Command::new("sh")
                .args(["-c", "head -c 300000 /dev/zero"])
                .stdout(Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .unwrap();
            let out = child.stdout.take().unwrap();
            (child, out)
        };
        let (c, o) = spawn();
        let items: Vec<_> = capped_child_stream(c, o, 100_000).collect().await;
        let ok: usize = items
            .iter()
            .filter_map(|r| r.as_ref().ok())
            .map(|b| b.len())
            .sum();
        assert!(ok <= 100_000, "{ok}");
        assert!(items.last().unwrap().is_err(), "must end with an error");
        let (c, o) = spawn();
        let items: Vec<_> = capped_child_stream(c, o, 300_000).collect().await;
        assert!(items.iter().all(|r| r.is_ok()));
        assert_eq!(
            items
                .iter()
                .map(|r| r.as_ref().unwrap().len())
                .sum::<usize>(),
            300_000
        );
    }

    #[tokio::test]
    async fn paused_download_reader_releases_the_transfer_permit_at_the_deadline() {
        use futures_util::StreamExt;
        let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
        let permit = sem.clone().acquire_owned().await.unwrap();
        let mut child = tokio::process::Command::new("sh")
            .args(["-c", "yes"])
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let out = child.stdout.take().unwrap();
        // The body is never polled (a paused reader): the slot must still come
        // back once the overall deadline passes.
        let stream = capped_child_stream_with_limits(
            child,
            out,
            u64::MAX,
            Some(permit),
            std::time::Duration::from_secs(30),
            std::time::Duration::from_millis(150),
        );
        let got = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            sem.clone().acquire_owned(),
        )
        .await;
        assert!(
            got.is_ok(),
            "permit held past the deadline by a paused reader"
        );
        drop(got);
        // The late reader then sees the buffered data followed by the deadline error.
        let items: Vec<_> = stream.collect().await;
        assert!(items.last().unwrap().is_err());
    }

    #[tokio::test]
    async fn dropped_download_reader_releases_the_transfer_permit() {
        let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
        let permit = sem.clone().acquire_owned().await.unwrap();
        let mut child = tokio::process::Command::new("sh")
            .args(["-c", "yes"])
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let out = child.stdout.take().unwrap();
        let stream = capped_child_stream_with_limits(
            child,
            out,
            u64::MAX,
            Some(permit),
            std::time::Duration::from_secs(30),
            std::time::Duration::from_secs(300),
        );
        drop(stream);
        let got = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            sem.clone().acquire_owned(),
        )
        .await;
        assert!(got.is_ok(), "permit held after the client disconnected");
    }

    #[test]
    fn ranged_meta_total_size() {
        let m = RangedMeta::from_json(&serde_json::json!({
            "ContentType": "text/plain", "ContentLength": 100, "ContentRange": "bytes 0-99/12345"
        }));
        assert_eq!(m.total_size(), Some(12345));
        assert_eq!(m.content_type.as_deref(), Some("text/plain"));
        let small = RangedMeta::from_json(&serde_json::json!({"ContentLength": 11}));
        assert_eq!(small.total_size(), Some(11));
        assert_eq!(RangedMeta::default().total_size(), None);
        assert!(is_invalid_range("An error occurred (InvalidRange) when calling the GetObject operation: The requested range is not satisfiable"));
        assert!(!is_invalid_range("NoSuchKey"));
    }

    #[test]
    fn preview_kind_and_inline_types() {
        assert_eq!(preview_kind(Some("image/png"), "a"), PreviewKind::Image);
        assert_eq!(preview_kind(Some("application/pdf"), "a"), PreviewKind::Pdf);
        assert_eq!(
            preview_kind(Some("binary/octet-stream"), "logo.SVG"),
            PreviewKind::Image
        );
        assert_eq!(preview_kind(None, "report.pdf"), PreviewKind::Pdf);
        assert_eq!(
            preview_kind(Some("application/zip"), "a.png"),
            PreviewKind::Binary
        );
        assert_eq!(inline_content_type(None, "x.webp"), "image/webp");
        assert_eq!(inline_content_type(Some("image/gif"), "x.bin"), "image/gif");
        assert_eq!(
            inline_content_type(Some("application/octet-stream"), "x.pdf"),
            "application/pdf"
        );
        let p = preview_from_bytes(b"\x89PNG\0", Some("image/png".into()), Some(9), "a.png");
        assert_eq!(p.kind, PreviewKind::Image);
        assert_eq!(p.size, Some(9));
    }

    #[test]
    fn presign_lifetime_is_clamped() {
        assert_eq!(presign_secs(None), 3600);
        assert_eq!(presign_secs(Some(0)), 1);
        assert_eq!(presign_secs(Some(30 * 24 * 3600)), PRESIGN_MAX_SECS);
    }

    #[test]
    fn buckets_normalize() {
        let v: Value = serde_json::from_str(
            r#"{"Buckets": [{"Name": "logs-prod", "CreationDate": "2021-03-01T10:00:00+00:00"}, {"Name": "assets"}], "Owner": {"ID": "abc"}}"#,
        )
        .unwrap();
        let b = normalize_buckets(&v);
        assert_eq!(b.len(), 2);
        assert_eq!(b[0].name, "logs-prod");
        assert_eq!(
            b[0].creation_date.as_deref(),
            Some("2021-03-01T10:00:00+00:00")
        );
        assert!(b[1].creation_date.is_none());
        assert!(normalize_buckets(&serde_json::json!({})).is_empty());
    }

    #[test]
    fn objects_normalize_prefixes_marker_and_token() {
        let v: Value = serde_json::from_str(
            r#"{
              "Contents": [
                {"Key": "logs/", "LastModified": "2024-01-01T00:00:00+00:00", "ETag": "\"d41d8\"", "Size": 0, "StorageClass": "STANDARD"},
                {"Key": "logs/app.log", "LastModified": "2024-01-02T00:00:00+00:00", "ETag": "\"abc\"", "Size": 1234, "StorageClass": "STANDARD_IA"}
              ],
              "CommonPrefixes": [{"Prefix": "logs/2024/"}, {"Prefix": "logs/2025/"}],
              "IsTruncated": true,
              "NextToken": "eyJDb250aW51YXRpb25Ub2tlbiI6IG51bGx9"
            }"#,
        )
        .unwrap();
        let r = normalize_objects(&v, "logs/");
        assert_eq!(r.prefixes, vec!["logs/2024/", "logs/2025/"]);
        assert_eq!(r.objects.len(), 1, "directory marker dropped");
        assert_eq!(r.objects[0].key, "logs/app.log");
        assert_eq!(r.objects[0].size, 1234);
        assert_eq!(r.objects[0].etag.as_deref(), Some("abc"));
        assert_eq!(r.objects[0].storage_class.as_deref(), Some("STANDARD_IA"));
        assert!(r.is_truncated);
        assert_eq!(
            r.next_token.as_deref(),
            Some("eyJDb250aW51YXRpb25Ub2tlbiI6IG51bGx9")
        );

        let last: Value =
            serde_json::json!({"Contents": [{"Key": "a.txt", "Size": 1}], "IsTruncated": false});
        let r = normalize_objects(&last, "");
        assert!(!r.is_truncated && r.next_token.is_none());
        assert_eq!(r.objects[0].key, "a.txt");
    }

    #[test]
    fn head_keeps_archive_and_restore_metadata() {
        let h = normalize_head(
            "orders",
            &serde_json::json!({
                "StorageClass":"INTELLIGENT_TIERING", "ArchiveStatus":"ARCHIVE_ACCESS",
                "Restore": "ongoing-request=\"true\"", "VersionId":"v1",
            }),
        );
        assert_eq!(h.storage_class.as_deref(), Some("INTELLIGENT_TIERING"));
        assert_eq!(h.restore.as_deref(), Some("ongoing-request=\"true\""));
        assert_eq!(h.archive_status.as_deref(), Some("ARCHIVE_ACCESS"));
        assert_eq!(h.version_id.as_deref(), Some("v1"));
    }

    #[test]
    fn head_normalize() {
        let v: Value = serde_json::from_str(
            r#"{"AcceptRanges": "bytes", "LastModified": "2024-05-05T00:00:00+00:00", "ContentLength": 42, "ETag": "\"e\"", "ContentType": "application/json", "Metadata": {"owner": "x"}}"#,
        )
        .unwrap();
        let h = normalize_head("k.json", &v);
        assert_eq!(h.size, 42);
        assert_eq!(h.content_type.as_deref(), Some("application/json"));
        assert_eq!(h.etag.as_deref(), Some("e"));
        assert_eq!(h.metadata["owner"], "x");
        assert!(h.storage_class.is_none());
    }

    #[test]
    fn texty_detection() {
        assert!(is_texty(Some("text/plain"), "x"));
        assert!(is_texty(Some("application/json; charset=utf-8"), "x"));
        assert!(is_texty(Some("application/octet-stream"), "app.log"));
        assert!(is_texty(Some("binary/octet-stream"), "data.csv"));
        assert!(is_texty(None, "conf.yaml"));
        assert!(!is_texty(Some("application/octet-stream"), "app.log.gz"));
        assert!(!is_texty(Some("image/png"), "shot.png"));
        assert!(
            !is_texty(Some("application/zip"), "a.json"),
            "declared binary wins over the extension"
        );
    }

    #[test]
    fn preview_marks_binary_and_truncation() {
        let p = preview_from_bytes(b"hello", Some("text/plain".into()), Some(10), "a.txt");
        assert_eq!(p.text.as_deref(), Some("hello"));
        assert!(p.truncated && !p.binary);
        let p = preview_from_bytes(b"he\0llo", Some("text/plain".into()), Some(6), "a.txt");
        assert!(p.binary && p.text.is_none());
        let v = serde_json::to_value(&p).unwrap();
        assert_eq!(v["binary"], true);
        let p = preview_from_bytes(b"x", Some("text/plain".into()), Some(1), "a.txt");
        assert!(!p.truncated);
        assert!(serde_json::to_value(&p).unwrap().get("binary").is_none());
    }

    #[test]
    fn validators() {
        assert!(validate_bucket("my-bucket.01").is_ok());
        assert!(validate_bucket("My_Bucket").is_err());
        assert!(validate_bucket("ab").is_err());
        assert!(validate_key("a/b c.txt").is_ok());
        assert!(validate_key("").is_err());
        assert!(validate_key("a\nb").is_err());
    }

    #[test]
    fn orphan_upload_ids_only_match_this_key_and_this_attempt() {
        let since = chrono::DateTime::parse_from_rfc3339("2026-10-03T10:00:00Z")
            .unwrap()
            .with_timezone(&chrono::Utc);
        let v = serde_json::json!({ "Uploads": [
            { "Key": "a/b.bin", "UploadId": "mine", "Initiated": "2026-10-03T10:00:05+00:00" },
            { "Key": "a/b.bin", "UploadId": "older", "Initiated": "2026-10-03T09:00:00+00:00" },
            { "Key": "a/b.bin.bak", "UploadId": "other-key", "Initiated": "2026-10-03T10:00:05+00:00" },
            { "Key": "a/b.bin", "UploadId": "no-time" }
        ]});
        assert_eq!(
            orphan_upload_ids(&v, "a/b.bin", since),
            vec!["mine".to_string()]
        );
        assert!(orphan_upload_ids(&serde_json::json!({}), "a/b.bin", since).is_empty());
    }
}
