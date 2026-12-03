//! Extended native SigV4 operations for EKS (REST-JSON), S3 (REST XML),
//! SQS (AWS JSON 1.0), RDS (Query XML), STS (Query XML), and EC2 single-page
//! permission probes.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use otto_core::Result;
use serde_json::{json, Value};

use super::{
    api_error, child, form_enc, host_for, post, signed_request, text_of, transport_error,
    valid_region, Target, MAX_NATIVE_RESPONSE_BYTES, TOKEN_PREFIX,
};

/// Learned `(endpoint_or_default, bucket) -> region` cache populated from S3
/// 301/400 `x-amz-bucket-region` redirect headers so subsequent calls to a
/// cross-region bucket skip the wasted first RTT.
const BUCKET_REGION_TTL: Duration = Duration::from_secs(30 * 60);
const BUCKET_REGION_MAX: usize = 512;
type BucketRegionCache = Mutex<HashMap<(String, String), (Instant, String)>>;

fn bucket_region_cache() -> &'static BucketRegionCache {
    static C: OnceLock<BucketRegionCache> = OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cached_bucket_region(t: &Target, bucket: &str) -> Option<String> {
    let key = (t.endpoint.clone().unwrap_or_default(), bucket.to_string());
    let guard = bucket_region_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    guard
        .get(&key)
        .filter(|(at, _)| at.elapsed() < BUCKET_REGION_TTL)
        .map(|(_, r)| r.clone())
}

fn remember_bucket_region(t: &Target, bucket: &str, region: &str) {
    let key = (t.endpoint.clone().unwrap_or_default(), bucket.to_string());
    let mut guard = bucket_region_cache()
        .lock()
        .unwrap_or_else(|p| p.into_inner());
    if guard.len() >= BUCKET_REGION_MAX && !guard.contains_key(&key) {
        guard.retain(|_, (at, _)| at.elapsed() < BUCKET_REGION_TTL);
        if guard.len() >= BUCKET_REGION_MAX {
            guard.clear();
        }
    }
    guard.insert(key, (Instant::now(), region.to_string()));
}

/// Convert an epoch-seconds JSON number (EKS REST-JSON `createdAt`) into an
/// RFC3339 timestamp string matching the AWS CLI's JSON output.
fn normalize_epoch_field(obj: &mut serde_json::Map<String, Value>, key: &str) {
    let Some(v) = obj.get(key) else { return };
    if let Some(secs_f) = v.as_f64() {
        let whole = secs_f.trunc() as i64;
        let nanos = ((secs_f.fract().abs()) * 1_000_000_000.0) as u32;
        if let Some(dt) = DateTime::<Utc>::from_timestamp(whole, nanos.min(999_999_999)) {
            obj.insert(key.into(), Value::String(dt.to_rfc3339()));
        }
    }
}

/// Encode each `/`-delimited segment of an S3 key without encoding the slashes.
fn encode_s3_key(prefix: &str, key: &str) -> String {
    if key.is_empty() {
        return if prefix.is_empty() {
            "/".to_string()
        } else {
            format!("{prefix}/")
        };
    }
    let encoded: String = key.split('/').map(form_enc).collect::<Vec<_>>().join("/");
    if prefix.is_empty() {
        format!("/{encoded}")
    } else {
        format!("{prefix}/{encoded}")
    }
}

/// Build `(host, path_prefix)` for an S3 bucket (virtual-hosted for non-dotted
/// bucket names on standard AWS endpoints, path-style for dotted buckets or
/// custom test endpoints).
fn s3_bucket_endpoint(t: &Target, bucket: &str, region: &str) -> (String, String) {
    let base_host = host_for("s3", region);
    if t.endpoint.is_none() && !bucket.contains('.') {
        (format!("{bucket}.{base_host}"), String::new())
    } else {
        (base_host, format!("/{}", form_enc(bucket)))
    }
}

/// Extract `(Code, Message)` from a standard AWS XML `<Error>` / `<ErrorResponse>`.
fn parse_xml_error(text: &str) -> (String, String) {
    let Ok(doc) = roxmltree::Document::parse(text) else {
        return (String::new(), text.trim().to_string());
    };
    let err = doc.descendants().find(|n| n.has_tag_name("Error"));
    let field = |name: &str| {
        err.and_then(|e| child(e, name))
            .and_then(|n| n.text())
            .unwrap_or_default()
            .to_string()
    };
    (field("Code"), field("Message"))
}

// ---------------------------------------------------------------------------
// EKS (REST-JSON)
// ---------------------------------------------------------------------------

async fn eks_get(t: &Target, path: &str, query: &[(String, String)], op: &str) -> Result<Value> {
    let host = host_for("eks", &t.region);
    let (status, headers, bytes, backoff_key) = signed_request(
        t,
        "eks",
        "GET",
        host,
        path,
        query,
        &[],
        Vec::new(),
        None,
        false,
        MAX_NATIVE_RESPONSE_BYTES,
    )
    .await?;
    let text = String::from_utf8_lossy(&bytes);
    let v: Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(_) if (200..300).contains(&status) || status == 407 => {
            return Err(transport_error(
                &backoff_key,
                format!("eks: non-JSON answer (HTTP {status})"),
            ));
        }
        Err(_) => Value::Null,
    };
    if (200..300).contains(&status) {
        return Ok(v);
    }
    let code = headers
        .get("x-amzn-errortype")
        .and_then(|h| h.to_str().ok())
        .and_then(|s| s.split(':').next())
        .unwrap_or_default();
    let msg = v
        .get("message")
        .or_else(|| v.get("Message"))
        .and_then(Value::as_str)
        .unwrap_or(text.as_ref());
    Err(api_error(status, code, msg, op))
}

pub async fn eks_list_clusters(t: &Target, max_results: Option<u32>) -> Result<Value> {
    eks_list_clusters_paged(t, max_results, None).await
}

pub async fn eks_list_clusters_paged(
    t: &Target,
    max_results: Option<u32>,
    next_token: Option<&str>,
) -> Result<Value> {
    let mut query = Vec::new();
    if let Some(m) = max_results {
        query.push(("maxResults".into(), m.clamp(1, 100).to_string()));
    }
    if let Some(tok) = next_token.filter(|s| !s.is_empty()) {
        query.push(("nextToken".into(), tok.to_string()));
    }
    let mut v = eks_get(t, "/clusters", &query, "ListClusters").await?;
    if let Some(next) = v
        .get("nextToken")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
    {
        v["nextToken"] = Value::String(format!("{TOKEN_PREFIX}{next}"));
    }
    Ok(v)
}

pub async fn eks_describe_cluster(t: &Target, name: &str) -> Result<Value> {
    let path = format!("/clusters/{}", form_enc(name));
    let mut v = eks_get(t, &path, &[], "DescribeCluster").await?;
    if let Some(c) = v.get_mut("cluster").and_then(Value::as_object_mut) {
        normalize_epoch_field(c, "createdAt");
    }
    Ok(v)
}

pub async fn eks_list_nodegroups(t: &Target, cluster: &str) -> Result<Value> {
    let path = format!("/clusters/{}/node-groups", form_enc(cluster));
    eks_get(t, &path, &[], "ListNodegroups").await
}

pub async fn eks_describe_nodegroup(t: &Target, cluster: &str, nodegroup: &str) -> Result<Value> {
    let path = format!(
        "/clusters/{}/node-groups/{}",
        form_enc(cluster),
        form_enc(nodegroup)
    );
    let mut v = eks_get(t, &path, &[], "DescribeNodegroup").await?;
    if let Some(ng) = v.get_mut("nodegroup").and_then(Value::as_object_mut) {
        normalize_epoch_field(ng, "createdAt");
        normalize_epoch_field(ng, "modifiedAt");
    }
    Ok(v)
}

// ---------------------------------------------------------------------------
// S3 (REST XML)
// ---------------------------------------------------------------------------

/// Execute an S3 bucket request, reusing any learned bucket region and
/// automatically retrying once against the `x-amz-bucket-region` header when
/// the bucket lives in another region.
#[allow(clippy::too_many_arguments)]
async fn s3_bucket_request(
    t: &Target,
    bucket: &str,
    method: &str,
    key: &str,
    query: &[(String, String)],
    extra_headers: &[(String, String)],
    max_bytes: usize,
) -> Result<(u16, reqwest::header::HeaderMap, Vec<u8>, String)> {
    let learned = cached_bucket_region(t, bucket);
    let initial_region = learned.as_deref().unwrap_or(t.region.as_str());
    let sign_override = (initial_region != t.region).then_some(initial_region);
    let (host, prefix) = s3_bucket_endpoint(t, bucket, initial_region);
    let path = encode_s3_key(&prefix, key);
    let (status, headers, bytes, backoff_key) = signed_request(
        t,
        "s3",
        method,
        host,
        &path,
        query,
        extra_headers,
        Vec::new(),
        sign_override,
        true,
        max_bytes,
    )
    .await?;
    if matches!(status, 301 | 400) {
        if let Some(bucket_region) = headers
            .get("x-amz-bucket-region")
            .and_then(|v| v.to_str().ok())
            .map(str::trim)
            .filter(|r| !r.is_empty() && *r != initial_region && valid_region(r))
        {
            remember_bucket_region(t, bucket, bucket_region);
            let (host2, prefix2) = s3_bucket_endpoint(t, bucket, bucket_region);
            let path2 = encode_s3_key(&prefix2, key);
            return signed_request(
                t,
                "s3",
                method,
                host2,
                &path2,
                query,
                extra_headers,
                Vec::new(),
                Some(bucket_region),
                true,
                max_bytes,
            )
            .await;
        }
    }
    Ok((status, headers, bytes, backoff_key))
}

pub async fn s3_list_buckets(t: &Target, max_buckets: Option<u32>) -> Result<Value> {
    s3_list_buckets_paged(t, max_buckets, None).await
}

pub async fn s3_list_buckets_paged(
    t: &Target,
    max_buckets: Option<u32>,
    continuation_token: Option<&str>,
) -> Result<Value> {
    let host = host_for("s3", &t.region);
    let mut query = Vec::new();
    if let Some(m) = max_buckets {
        query.push(("max-buckets".into(), m.clamp(1, 10_000).to_string()));
    }
    if let Some(tok) = continuation_token.filter(|s| !s.is_empty()) {
        query.push(("continuation-token".into(), tok.to_string()));
    }
    let (status, _headers, bytes, backoff_key) = signed_request(
        t,
        "s3",
        "GET",
        host,
        "/",
        &query,
        &[],
        Vec::new(),
        None,
        true,
        MAX_NATIVE_RESPONSE_BYTES,
    )
    .await?;
    let text = String::from_utf8_lossy(&bytes);
    let doc = roxmltree::Document::parse(&text)
        .map_err(|e| transport_error(&backoff_key, format!("s3: unreadable XML ({e})")))?;
    if !(200..300).contains(&status) {
        let (code, msg) = parse_xml_error(&text);
        return Err(api_error(status, &code, &msg, "ListBuckets"));
    }
    let root = doc.root_element();
    let mut buckets = Vec::new();
    if let Some(bs) = child(root, "Buckets") {
        for b in bs.children().filter(|c| c.has_tag_name("Bucket")) {
            let mut o = serde_json::Map::new();
            if let Some(n) = text_of(b, "Name") {
                o.insert("Name".into(), Value::String(n));
            }
            if let Some(d) = text_of(b, "CreationDate") {
                o.insert("CreationDate".into(), Value::String(d));
            }
            if let Some(r) = text_of(b, "BucketRegion") {
                o.insert("BucketRegion".into(), Value::String(r));
            }
            buckets.push(Value::Object(o));
        }
    }
    let mut out = json!({ "Buckets": buckets });
    if let Some(tok) = text_of(root, "ContinuationToken").filter(|s| !s.is_empty()) {
        out["NextToken"] = Value::String(format!("{TOKEN_PREFIX}{tok}"));
    }
    Ok(out)
}

pub async fn s3_list_objects_v2(
    t: &Target,
    bucket: &str,
    prefix: &str,
    max_keys: u32,
    continuation_token: Option<&str>,
) -> Result<Value> {
    let mut query = vec![
        ("list-type".into(), "2".into()),
        ("delimiter".into(), "/".into()),
        ("max-keys".into(), max_keys.to_string()),
    ];
    if !prefix.is_empty() {
        query.push(("prefix".into(), prefix.to_string()));
    }
    if let Some(tok) = continuation_token {
        query.push(("continuation-token".into(), tok.to_string()));
    }
    let (status, _headers, bytes, backoff_key) =
        s3_bucket_request(t, bucket, "GET", "", &query, &[], MAX_NATIVE_RESPONSE_BYTES).await?;
    let text = String::from_utf8_lossy(&bytes);
    let doc = roxmltree::Document::parse(&text)
        .map_err(|e| transport_error(&backoff_key, format!("s3: unreadable XML ({e})")))?;
    if !(200..300).contains(&status) {
        let (code, msg) = parse_xml_error(&text);
        return Err(api_error(status, &code, &msg, "ListObjectsV2"));
    }
    let root = doc.root_element();
    let prefixes: Vec<Value> = root
        .children()
        .filter(|c| c.has_tag_name("CommonPrefixes"))
        .filter_map(|cp| text_of(cp, "Prefix").map(|p| json!({ "Prefix": p })))
        .collect();
    let contents: Vec<Value> = root
        .children()
        .filter(|c| c.has_tag_name("Contents"))
        .map(|o| {
            let mut map = serde_json::Map::new();
            if let Some(k) = text_of(o, "Key") {
                map.insert("Key".into(), Value::String(k));
            }
            if let Some(sz) = text_of(o, "Size").and_then(|s| s.parse::<u64>().ok()) {
                map.insert("Size".into(), json!(sz));
            }
            if let Some(lm) = text_of(o, "LastModified") {
                map.insert("LastModified".into(), Value::String(lm));
            }
            if let Some(sc) = text_of(o, "StorageClass") {
                map.insert("StorageClass".into(), Value::String(sc));
            }
            if let Some(et) = text_of(o, "ETag") {
                map.insert("ETag".into(), Value::String(et));
            }
            Value::Object(map)
        })
        .collect();
    let is_truncated = text_of(root, "IsTruncated")
        .map(|s| s.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    let mut out = json!({
        "CommonPrefixes": prefixes,
        "Contents": contents,
        "IsTruncated": is_truncated,
    });
    if let Some(tok) = text_of(root, "NextContinuationToken").filter(|s| !s.is_empty()) {
        out["NextToken"] = Value::String(format!("{TOKEN_PREFIX}{tok}"));
    }
    Ok(out)
}

pub async fn s3_head_object(t: &Target, bucket: &str, key: &str) -> Result<Value> {
    let (status, headers, _bytes, _backoff_key) =
        s3_bucket_request(t, bucket, "HEAD", key, &[], &[], 0).await?;
    if status == 404 {
        return Err(api_error(404, "404", "Not Found", "HeadObject"));
    }
    if status == 403 {
        return Err(api_error(403, "403", "Forbidden", "HeadObject"));
    }
    if !(200..300).contains(&status) {
        return Err(api_error(
            status,
            &status.to_string(),
            "HEAD failed",
            "HeadObject",
        ));
    }
    let h = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    let mut metadata = serde_json::Map::new();
    for (k, v) in &headers {
        if let Some(mk) = k.as_str().strip_prefix("x-amz-meta-") {
            if let Ok(mv) = v.to_str() {
                metadata.insert(mk.to_string(), Value::String(mv.to_string()));
            }
        }
    }
    let mut out = serde_json::Map::new();
    if let Some(len) = h("content-length").and_then(|s| s.parse::<u64>().ok()) {
        out.insert("ContentLength".into(), json!(len));
    }
    if let Some(ct) = h("content-type") {
        out.insert("ContentType".into(), Value::String(ct));
    }
    if let Some(lm) = h("last-modified") {
        out.insert("LastModified".into(), Value::String(lm));
    }
    if let Some(et) = h("etag") {
        out.insert("ETag".into(), Value::String(et));
    }
    if let Some(sc) = h("x-amz-storage-class") {
        out.insert("StorageClass".into(), Value::String(sc));
    }
    out.insert("Metadata".into(), Value::Object(metadata));
    Ok(Value::Object(out))
}

/// Native ranged `GetObject` streamed directly into memory (eliminates temp
/// file create/write/read/unlink in `s3::preview`).
pub async fn s3_get_object_range(
    t: &Target,
    bucket: &str,
    key: &str,
    max_bytes: u64,
) -> Result<(Vec<u8>, Option<String>, Option<u64>, Option<String>)> {
    let extra = vec![("range".into(), format!("bytes=0-{}", max_bytes - 1))];
    // Allow small extra headroom for error XML bodies on non-2xx responses.
    let cap = (max_bytes as usize)
        .saturating_add(64 * 1024)
        .min(MAX_NATIVE_RESPONSE_BYTES);
    let (status, headers, mut bytes, _backoff_key) =
        s3_bucket_request(t, bucket, "GET", key, &[], &extra, cap).await?;
    if status == 416 {
        return Err(api_error(
            416,
            "InvalidRange",
            "The requested range is not satisfiable",
            "GetObject",
        ));
    }
    if !(200..300).contains(&status) {
        let text = String::from_utf8_lossy(&bytes);
        let (code, msg) = parse_xml_error(&text);
        return Err(api_error(status, &code, &msg, "GetObject"));
    }
    bytes.truncate(max_bytes as usize);
    let h = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    let content_type = h("content-type");
    let content_length = h("content-length").and_then(|s| s.parse::<u64>().ok());
    let content_range = h("content-range");
    Ok((bytes, content_type, content_length, content_range))
}

// ---------------------------------------------------------------------------
// SQS (AWS JSON 1.0)
// ---------------------------------------------------------------------------

async fn sqs_call(
    t: &Target,
    region_override: Option<&str>,
    op: &str,
    input: &Value,
) -> Result<Value> {
    let region = region_override.unwrap_or(t.region.as_str());
    let host = host_for("sqs", region);
    let body = serde_json::to_vec(input)?;
    let extra = vec![
        ("content-type".into(), "application/x-amz-json-1.0".into()),
        ("x-amz-target".into(), format!("AmazonSQS.{op}")),
    ];
    let (status, _headers, bytes, backoff_key) = signed_request(
        t,
        "sqs",
        "POST",
        host,
        "/",
        &[],
        &extra,
        body,
        region_override,
        false,
        MAX_NATIVE_RESPONSE_BYTES,
    )
    .await?;
    let text = String::from_utf8_lossy(&bytes);
    let v: Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(_) if (200..300).contains(&status) || status == 407 => {
            return Err(transport_error(
                &backoff_key,
                format!("sqs: non-JSON answer (HTTP {status})"),
            ));
        }
        Err(_) => Value::Null,
    };
    if (200..300).contains(&status) {
        return Ok(v);
    }
    let code = v.get("__type").and_then(Value::as_str).unwrap_or_default();
    let msg = v
        .get("message")
        .or_else(|| v.get("Message"))
        .and_then(Value::as_str)
        .unwrap_or(text.as_ref());
    Err(api_error(status, code, msg, op))
}

/// Extract region from an SQS queue URL (`https://sqs.<region>.amazonaws.com/...`).
fn sqs_region_from_url(url: &str) -> Option<&str> {
    let rest = url
        .strip_prefix("https://sqs.")
        .or_else(|| url.strip_prefix("http://sqs."))?;
    let region = rest.split('.').next()?;
    valid_region(region).then_some(region)
}

pub async fn sqs_list_queues(
    t: &Target,
    prefix: Option<&str>,
    max_results: Option<u32>,
) -> Result<Value> {
    let mut input = serde_json::Map::new();
    if let Some(p) = prefix.filter(|s| !s.is_empty()) {
        input.insert("QueueNamePrefix".into(), Value::String(p.to_string()));
    }
    if let Some(m) = max_results {
        input.insert("MaxResults".into(), json!(m));
    }
    sqs_call(t, None, "ListQueues", &Value::Object(input)).await
}

pub async fn sqs_get_queue_attributes(t: &Target, queue_url: &str) -> Result<Value> {
    let region_override = sqs_region_from_url(queue_url).filter(|r| *r != t.region);
    let input = json!({
        "QueueUrl": queue_url,
        "AttributeNames": ["All"],
    });
    sqs_call(t, region_override, "GetQueueAttributes", &input).await
}

pub async fn sqs_receive_message(t: &Target, queue_url: &str, max: u8) -> Result<Value> {
    let region_override = sqs_region_from_url(queue_url).filter(|r| *r != t.region);
    let input = json!({
        "QueueUrl": queue_url,
        "MaxNumberOfMessages": max.clamp(1, 10),
        "VisibilityTimeout": 0,
        "WaitTimeSeconds": 1,
        "MessageSystemAttributeNames": ["All"],
        "MessageAttributeNames": ["All"],
    });
    sqs_call(t, region_override, "ReceiveMessage", &input).await
}

// ---------------------------------------------------------------------------
// RDS (Query XML)
// ---------------------------------------------------------------------------

fn rds_instance_json(n: roxmltree::Node) -> Value {
    let mut o = serde_json::Map::new();
    let mut put = |k: &str, v: Option<String>| {
        if let Some(v) = v {
            o.insert(k.into(), Value::String(v));
        }
    };
    put("DBInstanceIdentifier", text_of(n, "DBInstanceIdentifier"));
    put("Engine", text_of(n, "Engine"));
    put("EngineVersion", text_of(n, "EngineVersion"));
    put("DBInstanceClass", text_of(n, "DBInstanceClass"));
    put("DBInstanceStatus", text_of(n, "DBInstanceStatus"));
    put("AvailabilityZone", text_of(n, "AvailabilityZone"));
    put("StorageType", text_of(n, "StorageType"));
    put("DBName", text_of(n, "DBName"));
    put("MasterUsername", text_of(n, "MasterUsername"));
    put("InstanceCreateTime", text_of(n, "InstanceCreateTime"));
    if let Some(ma) = text_of(n, "MultiAZ") {
        o.insert(
            "MultiAZ".into(),
            Value::Bool(ma.eq_ignore_ascii_case("true")),
        );
    }
    if let Some(pa) = text_of(n, "PubliclyAccessible") {
        o.insert(
            "PubliclyAccessible".into(),
            Value::Bool(pa.eq_ignore_ascii_case("true")),
        );
    }
    if let Some(sz) = text_of(n, "AllocatedStorage").and_then(|s| s.parse::<u64>().ok()) {
        o.insert("AllocatedStorage".into(), json!(sz));
    }
    if let Some(ep) = child(n, "Endpoint") {
        let mut e = serde_json::Map::new();
        if let Some(a) = text_of(ep, "Address") {
            e.insert("Address".into(), Value::String(a));
        }
        if let Some(p) = text_of(ep, "Port").and_then(|s| s.parse::<u64>().ok()) {
            e.insert("Port".into(), json!(p));
        }
        if let Some(z) = text_of(ep, "HostedZoneId") {
            e.insert("HostedZoneId".into(), Value::String(z));
        }
        o.insert("Endpoint".into(), Value::Object(e));
    }
    if let Some(tags) = child(n, "TagList") {
        let arr: Vec<Value> = tags
            .children()
            .filter(|c| c.has_tag_name("Tag"))
            .filter_map(|t| {
                Some(json!({
                    "Key": text_of(t, "Key")?,
                    "Value": text_of(t, "Value").unwrap_or_default(),
                }))
            })
            .collect();
        o.insert("TagList".into(), Value::Array(arr));
    }
    Value::Object(o)
}

pub async fn rds_describe_db_instances(
    t: &Target,
    id: Option<&str>,
    max_records: Option<u32>,
) -> Result<Value> {
    let max_pages = if max_records.is_some() || id.is_some() {
        1
    } else {
        10
    };
    let mut instances = Vec::new();
    let mut marker: Option<String> = None;
    for _ in 0..max_pages {
        let mut form: Vec<(String, String)> = vec![
            ("Action".into(), "DescribeDBInstances".into()),
            ("Version".into(), "2014-10-31".into()),
        ];
        if let Some(id) = id {
            form.push(("DBInstanceIdentifier".into(), id.to_string()));
        }
        if let Some(m) = max_records {
            form.push(("MaxRecords".into(), m.clamp(20, 100).to_string()));
        }
        if let Some(mk) = &marker {
            form.push(("Marker".into(), mk.clone()));
        }
        let body = form
            .iter()
            .map(|(k, v)| format!("{}={}", form_enc(k), form_enc(v)))
            .collect::<Vec<_>>()
            .join("&");
        let (status, text, url) = post(
            t,
            "rds",
            "application/x-www-form-urlencoded; charset=utf-8",
            None,
            body.into_bytes(),
        )
        .await?;
        let doc = roxmltree::Document::parse(&text)
            .map_err(|e| transport_error(&url, format!("rds: unreadable XML ({e})")))?;
        if !(200..300).contains(&status) {
            let (code, msg) = parse_xml_error(&text);
            return Err(api_error(status, &code, &msg, "DescribeDBInstances"));
        }
        let res = child(doc.root_element(), "DescribeDBInstancesResult")
            .unwrap_or_else(|| doc.root_element());
        if let Some(list) = child(res, "DBInstances") {
            for inst in list.children().filter(|c| c.has_tag_name("DBInstance")) {
                instances.push(rds_instance_json(inst));
            }
        }
        marker = text_of(res, "Marker").filter(|s| !s.is_empty());
        if marker.is_none() {
            break;
        }
    }
    Ok(json!({ "DBInstances": instances }))
}

// ---------------------------------------------------------------------------
// STS (Query XML) + EC2 permission probe
// ---------------------------------------------------------------------------

pub async fn sts_get_caller_identity(t: &Target) -> Result<Value> {
    let body = b"Action=GetCallerIdentity&Version=2011-06-15".to_vec();
    let (status, text, url) = post(
        t,
        "sts",
        "application/x-www-form-urlencoded; charset=utf-8",
        None,
        body,
    )
    .await?;
    let doc = roxmltree::Document::parse(&text)
        .map_err(|e| transport_error(&url, format!("sts: unreadable XML ({e})")))?;
    if !(200..300).contains(&status) {
        let (code, msg) = parse_xml_error(&text);
        return Err(api_error(status, &code, &msg, "GetCallerIdentity"));
    }
    let res =
        child(doc.root_element(), "GetCallerIdentityResult").unwrap_or_else(|| doc.root_element());
    Ok(json!({
        "Account": text_of(res, "Account"),
        "Arn": text_of(res, "Arn"),
        "UserId": text_of(res, "UserId"),
    }))
}

/// Single-page EC2 `DescribeInstances` (`MaxResults=5`) for fast permission probes.
pub async fn ec2_probe(t: &Target) -> Result<Value> {
    let body = b"Action=DescribeInstances&Version=2016-11-15&MaxResults=5".to_vec();
    let (status, text, url) = post(
        t,
        "ec2",
        "application/x-www-form-urlencoded; charset=utf-8",
        None,
        body,
    )
    .await?;
    let doc = roxmltree::Document::parse(&text)
        .map_err(|e| transport_error(&url, format!("ec2: unreadable XML ({e})")))?;
    if !(200..300).contains(&status) {
        let (code, msg) = parse_xml_error(&text);
        return Err(api_error(status, &code, &msg, "DescribeInstances"));
    }
    let _ = doc;
    Ok(json!({}))
}
