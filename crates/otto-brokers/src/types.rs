//! Domain + API DTOs for the Message Brokers (Kafka) feature.
//!
//! Wire JSON is snake_case; secrets are NEVER serialized (the cluster row keeps
//! only Keychain refs, exposed as `has_*_password` booleans). Mirrored in
//! `ui/src/lib/api/types.ts`.

use chrono::{DateTime, Utc};
use otto_core::domain::Environment;
use otto_core::id::Id;
use serde::{Deserialize, Deserializer, Serialize};

/// SSH tunnel config (shared with the DB Explorer). When present on a cluster,
/// the brokers service reaches it through a bastion (see `proxy` module).
pub use otto_ssh::SshTunnelConfig;

// ---------------------------------------------------------------------------
// Cluster connection profile
// ---------------------------------------------------------------------------

/// Transport + auth scheme used to reach the cluster (maps to librdkafka
/// `security.protocol`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecurityProtocol {
    #[default]
    Plaintext,
    Ssl,
    SaslPlaintext,
    SaslSsl,
}

impl SecurityProtocol {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "plaintext" => Some(Self::Plaintext),
            "ssl" => Some(Self::Ssl),
            "sasl_plaintext" => Some(Self::SaslPlaintext),
            "sasl_ssl" => Some(Self::SaslSsl),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Plaintext => "plaintext",
            Self::Ssl => "ssl",
            Self::SaslPlaintext => "sasl_plaintext",
            Self::SaslSsl => "sasl_ssl",
        }
    }

    /// The value librdkafka expects for `security.protocol`.
    pub fn librdkafka(&self) -> &'static str {
        match self {
            Self::Plaintext => "PLAINTEXT",
            Self::Ssl => "SSL",
            Self::SaslPlaintext => "SASL_PLAINTEXT",
            Self::SaslSsl => "SASL_SSL",
        }
    }

    pub fn uses_sasl(&self) -> bool {
        matches!(self, Self::SaslPlaintext | Self::SaslSsl)
    }

    pub fn uses_tls(&self) -> bool {
        matches!(self, Self::Ssl | Self::SaslSsl)
    }
}

/// SASL mechanism (only username/password mechanisms — no Kerberos in v1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SaslMechanism {
    #[default]
    Plain,
    // Explicit renames: serde's snake_case would emit `scram_sha256` (no
    // underscore before digits), but the DB strings, manual parse/as_str, and
    // the TS types all use `scram_sha_256`/`scram_sha_512`. Keep them aligned so
    // the JSON extractor accepts what the UI sends (else 422 on SCRAM).
    #[serde(rename = "scram_sha_256")]
    ScramSha256,
    #[serde(rename = "scram_sha_512")]
    ScramSha512,
}

impl SaslMechanism {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "plain" => Some(Self::Plain),
            "scram_sha_256" => Some(Self::ScramSha256),
            "scram_sha_512" => Some(Self::ScramSha512),
            _ => None,
        }
    }

    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Plain => "plain",
            Self::ScramSha256 => "scram_sha_256",
            Self::ScramSha512 => "scram_sha_512",
        }
    }

    /// The value librdkafka expects for `sasl.mechanism`.
    pub fn librdkafka(&self) -> &'static str {
        match self {
            Self::Plain => "PLAIN",
            Self::ScramSha256 => "SCRAM-SHA-256",
            Self::ScramSha512 => "SCRAM-SHA-512",
        }
    }
}

/// A saved Kafka cluster profile. Secrets live only in the Keychain
/// (`broker-{id}` / `broker-sr-{id}`); this never carries them.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BrokerCluster {
    pub id: Id,
    /// None = global profile (root-managed), visible to all workspaces.
    pub workspace_id: Option<Id>,
    pub name: String,
    /// Comma-separated `host:port` list.
    pub bootstrap_servers: String,
    pub security_protocol: SecurityProtocol,
    pub sasl_mechanism: Option<SaslMechanism>,
    pub sasl_username: Option<String>,
    /// True when a SASL password is stored in the Keychain.
    pub has_sasl_password: bool,
    /// Skip TLS certificate verification (self-signed brokers).
    #[serde(default)]
    pub tls_skip_verify: bool,
    pub schema_registry_url: Option<String>,
    pub schema_registry_username: Option<String>,
    pub has_sr_password: bool,
    /// Optional Prometheus exposition endpoint for broker CPU/RAM metrics.
    pub metrics_url: Option<String>,
    /// Optional UI accent color (e.g. `#ff5f57`).
    pub color: Option<String>,
    /// Optional SSH tunnel (bastion) used to reach a private cluster (e.g. MSK).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ssh: Option<SshTunnelConfig>,
    /// Section the cluster is filed under in the sidebar (None = ungrouped).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub section_id: Option<Id>,
    #[serde(default)]
    pub environment: Environment,
    #[serde(default)]
    pub read_only: bool,
    pub created_by: Id,
    pub created_at: DateTime<Utc>,
}

impl BrokerCluster {
    /// Guarded clusters reject produce/delete/alter without an explicit confirm.
    pub fn is_write_guarded(&self) -> bool {
        self.read_only || self.environment.is_production()
    }
}

/// Create/update payload. PATCH semantics: an absent `*_password` keeps the
/// stored secret; absent `environment`/`read_only` preserve the write-guard.
#[derive(Debug, Clone, Deserialize)]
pub struct UpsertClusterReq {
    pub name: String,
    pub bootstrap_servers: String,
    #[serde(default)]
    pub security_protocol: SecurityProtocol,
    #[serde(default)]
    pub sasl_mechanism: Option<SaslMechanism>,
    #[serde(default)]
    pub sasl_username: Option<String>,
    /// Write-only.
    #[serde(default)]
    pub sasl_password: Option<String>,
    #[serde(default)]
    pub tls_skip_verify: Option<bool>,
    #[serde(default)]
    pub schema_registry_url: Option<String>,
    #[serde(default)]
    pub schema_registry_username: Option<String>,
    /// Write-only.
    #[serde(default)]
    pub schema_registry_password: Option<String>,
    #[serde(default)]
    pub metrics_url: Option<String>,
    #[serde(default)]
    pub color: Option<String>,
    /// SSH tunnel. Double-option so the handler can tell apart: absent = keep
    /// the stored tunnel; explicit `null` = clear it; object = set it.
    #[serde(default, deserialize_with = "double_option")]
    pub ssh: Option<Option<SshTunnelConfig>>,
    /// Section assignment, same PATCH semantics: absent = keep; `null` =
    /// ungroup; id = file under that section.
    #[serde(default, deserialize_with = "double_option")]
    pub section_id: Option<Option<Id>>,
    #[serde(default)]
    pub environment: Option<Environment>,
    #[serde(default)]
    pub read_only: Option<bool>,
}

/// Deserialize so a present-but-null field becomes `Some(None)` while an absent
/// field stays `None` — the PATCH "keep vs clear" distinction.
fn double_option<'de, T, D>(deserializer: D) -> std::result::Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Ok(Some(Option::deserialize(deserializer)?))
}

#[derive(Debug, Clone, Serialize)]
pub struct TestClusterResp {
    pub ok: bool,
    pub latency_ms: u64,
    pub message: String,
    pub broker_count: usize,
}

// ---------------------------------------------------------------------------
// Cluster overview
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct ClusterOverview {
    pub cluster_id: Option<String>,
    pub controller_id: i32,
    pub brokers: Vec<BrokerNode>,
    pub topic_count: usize,
    pub internal_topic_count: usize,
    pub partition_count: usize,
    pub consumer_group_count: usize,
    /// Number of partitions with ISR count < replica count (under-replicated).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub under_replicated_partitions: Option<usize>,
    /// Leadership-imbalance ratio: std-dev of leader counts / mean leader count
    /// (0.0 = perfectly balanced, higher = more skewed). None when < 2 brokers.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub leadership_imbalance: Option<f64>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BrokerNode {
    pub id: i32,
    pub host: String,
    pub port: i32,
    pub rack: Option<String>,
    pub is_controller: bool,
    /// Number of partitions this broker leads.
    pub partition_leaders: usize,
}

// ---------------------------------------------------------------------------
// Topics
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct TopicSummary {
    pub name: String,
    pub partitions: usize,
    pub replication_factor: usize,
    /// Sum of (high − low) watermarks across partitions.
    pub message_count: i64,
    pub cleanup_policy: Option<String>,
    pub internal: bool,
}

/// Lazily-loaded per-topic stats for the topics table (the list itself is a
/// single metadata pass; these are fetched per topic in the background).
#[derive(Debug, Clone, Serialize)]
pub struct TopicStats {
    pub message_count: i64,
    pub cleanup_policy: Option<String>,
    /// Approximate production rate (messages/second) for this topic, derived
    /// from the high-watermark delta between two consecutive `topics/stats`
    /// calls. `None` on the first call (no prior sample) or on a count error.
    pub msg_per_sec: Option<f64>,
}

/// Request body for the batch stats endpoint `POST /topics/stats`.
/// Returns a map of topic name → stats, fetching counts in parallel using
/// the shared `WATERMARK_WORKERS` pool (avoids N×1 HTTP round-trips from the UI).
#[derive(Debug, Clone, Deserialize)]
pub struct BatchStatsReq {
    pub names: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TopicDetail {
    pub name: String,
    pub internal: bool,
    pub partitions: Vec<PartitionInfo>,
    pub configs: Vec<TopicConfigEntry>,
    pub message_count: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct PartitionInfo {
    pub id: i32,
    pub leader: i32,
    pub replicas: Vec<i32>,
    pub isr: Vec<i32>,
    pub low: i64,
    pub high: i64,
    pub message_count: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct TopicConfigEntry {
    pub name: String,
    pub value: Option<String>,
    pub source: String,
    pub is_default: bool,
    pub is_sensitive: bool,
    pub is_read_only: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct CreateTopicReq {
    pub name: String,
    #[serde(default = "one")]
    pub partitions: i32,
    #[serde(default = "one")]
    pub replication_factor: i32,
    #[serde(default)]
    pub configs: Vec<ConfigKv>,
    /// Explicit confirm for guarded (prod / read-only) clusters.
    #[serde(default)]
    pub confirm: bool,
}

impl GroupResetReq {
    /// Reject a request whose mode needs a value it does not carry. A
    /// `timestamp` reset without `timestamp_ms` used to resolve as
    /// `offsets_for_times(0)` and silently rewind the group to EARLIEST, so
    /// the server refuses it (HTTP 400) before touching the cluster.
    pub fn validate(&self) -> otto_core::Result<()> {
        if let OffsetResetMode::Timestamp = self.mode {
            match self.timestamp_ms {
                None => {
                    return Err(otto_core::Error::Invalid(
                        "timestamp mode needs timestamp_ms (epoch milliseconds)".into(),
                    ))
                }
                Some(ts) if ts < 0 => {
                    return Err(otto_core::Error::Invalid(
                        "timestamp_ms must not be negative".into(),
                    ))
                }
                Some(_) => {}
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct AlterConfigsReq {
    pub configs: Vec<ConfigKv>,
    /// Explicit confirm for guarded (prod / read-only) clusters.
    #[serde(default)]
    pub confirm: bool,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ConfigKv {
    pub name: String,
    pub value: String,
}

fn one() -> i32 {
    1
}

// ---------------------------------------------------------------------------
// Messages: consume / produce
// ---------------------------------------------------------------------------

/// How to interpret a message value when decoding for display.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ValueFormat {
    /// JSON → string → schemaless protobuf → hex, in that order. Confluent-framed
    /// Avro is decoded automatically when a schema registry is configured.
    #[default]
    Auto,
    Json,
    Utf8,
    Hex,
    Base64,
    Protobuf,
    Avro,
}

/// Where to start reading from.
#[derive(Debug, Clone, Copy, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "type")]
pub enum StartPosition {
    /// Oldest available messages, forward.
    Beginning,
    /// The most recent `limit` messages (default).
    #[default]
    Latest,
    /// From an explicit offset (requires a single `partition`).
    Offset { offset: i64 },
    /// First message at or after the given epoch-millis timestamp.
    Timestamp { timestamp_ms: i64 },
}

#[derive(Debug, Clone, Deserialize)]
pub struct ConsumeReq {
    /// None = every partition.
    #[serde(default)]
    pub partition: Option<i32>,
    #[serde(default)]
    pub start: StartPosition,
    #[serde(default = "default_limit")]
    pub limit: usize,
    #[serde(default)]
    pub max_wait_ms: Option<u64>,
    /// Case-insensitive substring filter on the raw key bytes (applied
    /// server-side during consume so the limit quota counts only matches).
    #[serde(default)]
    pub key_filter: Option<String>,
    /// Case-insensitive substring filter on the decoded value. Applied in the
    /// scan like `key_filter` (each value decoded per `decode`), so the limit
    /// counts only matches.
    #[serde(default)]
    pub value_filter: Option<String>,
    /// When a key or value filter is set and `find_from_beginning` is true the consume
    /// path scans from the earliest available offset (ignoring `start`) so the
    /// key filter can find old messages. Without this the caller still controls
    /// `start`; set it to `beginning` explicitly for the same effect.
    #[serde(default)]
    pub find_from_beginning: bool,
    #[serde(default)]
    pub decode: ValueFormat,
    /// When `true`, the service runs every message key, value, and header value
    /// through `otto_core::redact` server-side before returning — raw data never
    /// leaves unmasked when this flag is set. The response carries `masked: true`
    /// when masking was applied.
    #[serde(default)]
    pub mask: Option<bool>,
}

fn default_limit() -> usize {
    50
}

/// One partition's explicit start offset for a multi-partition peek.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub struct PartitionStart {
    pub partition: i32,
    pub offset: i64,
}

/// Viewer-only consume options that ride the HTTP body next to [`ConsumeReq`]
/// (kept out of `ConsumeReq` so in-process callers — replay, workflows, MCP —
/// are unchanged).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ConsumeOpts {
    /// List mode: cap each value's text at 2 KiB and drop `raw_base64` for
    /// payloads bigger than that (`DecodedPayload::truncated`). Default false.
    #[serde(default)]
    pub preview: bool,
    /// Live tail: consume ONLY these partitions, each from its own offset, in
    /// one request (replaces one request per partition). Overrides `start` /
    /// `partition`.
    #[serde(default)]
    pub start_offsets: Option<Vec<PartitionStart>>,
    /// Hydrate exact `(partition, offset)` records (e.g. for exporting displayed
    /// messages without range drift). Overrides `start`, `partition`, and
    /// `start_offsets`.
    #[serde(default)]
    pub exact_offsets: Option<Vec<PartitionStart>>,
}

/// The `/consume` request body: a [`ConsumeReq`] plus [`ConsumeOpts`].
#[derive(Debug, Clone, Deserialize)]
pub struct ConsumeHttpReq {
    #[serde(flatten)]
    pub req: ConsumeReq,
    #[serde(flatten)]
    pub opts: ConsumeOpts,
}

#[derive(Debug, Clone, Serialize)]
pub struct ConsumeResp {
    pub messages: Vec<KafkaMessage>,
    pub partitions: Vec<PartitionRange>,
    /// True when the limit/timeout was hit before draining the range.
    pub truncated: bool,
    /// Set when message payloads were run through `otto_core::redact` server-side
    /// (because `ConsumeReq::mask` was `true`). The UI surfaces this as a badge.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub masked: bool,
    /// With a `key_filter` / `value_filter`: raw messages read to find the
    /// returned matches (non-matches are scanned past). Absent unfiltered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scanned: Option<usize>,
    /// The filtered scan stopped at its raw-message cap (50,000) before the
    /// range ended — more matches may exist further on. Omitted when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub scan_capped: bool,
    /// Continuation cursors `(partition, next_offset)` when a scan stopped
    /// before exhausting the partition ranges (byte/scan budget, limit, or timeout).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_offsets: Option<Vec<PartitionStart>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PartitionRange {
    pub partition: i32,
    pub low: i64,
    pub high: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct KafkaMessage {
    pub partition: i32,
    pub offset: i64,
    pub timestamp_ms: Option<i64>,
    pub key: Option<DecodedPayload>,
    pub value: Option<DecodedPayload>,
    pub headers: Vec<MessageHeader>,
    pub size_bytes: usize,
}

/// A best-effort human rendering of a key/value plus the raw bytes (base64) so
/// the UI can re-render as hex/base64 on demand.
#[derive(Debug, Clone, Serialize)]
pub struct DecodedPayload {
    /// `json` | `string` | `hex` | `base64` | `protobuf` | `avro` | `null`.
    pub format: String,
    pub text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub schema_id: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub raw_base64: Option<String>,
    /// Set on a list-mode preview (`preview: true` peek) whose text was cut to
    /// 2 KiB (and `raw_base64` dropped); the UI fetches the full message when
    /// it's opened.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
    /// One-line notice when the payload is shown undecoded (a JSON Schema /
    /// Protobuf registry schema — only Avro is decoded).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessageHeader {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct ProduceReq {
    #[serde(default)]
    pub partition: Option<i32>,
    #[serde(default)]
    pub key: Option<String>,
    pub value: String,
    #[serde(default)]
    pub headers: Vec<MessageHeader>,
    /// Interpret `key` as base64-encoded bytes.
    #[serde(default)]
    pub key_base64: bool,
    /// Interpret `value` as base64-encoded bytes.
    #[serde(default)]
    pub value_base64: bool,
    /// Explicit confirm for guarded (prod / read-only) clusters.
    #[serde(default)]
    pub confirm: bool,
    /// Hand the record to the brokers at most once: librdkafka does not repeat
    /// a produce request whose answer was lost. For callers that report such a
    /// send as unknown (the API client's messages); never read from a request.
    #[serde(skip)]
    pub single_attempt: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ProduceResp {
    pub partition: i32,
    pub offset: i64,
}

// ---------------------------------------------------------------------------
// Consumer groups
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct GroupSummary {
    pub group_id: String,
    pub state: String,
    pub protocol_type: String,
    pub members: usize,
    /// Total lag across the group's committed partitions (bounded, cached —
    /// see `group_lag_cache`). `None` = not known: no committed offsets, an
    /// unreadable watermark, not a consumer group, or still computing. Never
    /// a guessed 0.
    pub total_lag: Option<i64>,
    /// The lag is still being computed in the background; re-fetch shortly.
    pub lag_pending: bool,
}

/// Group catalog response with generation + lag sequence for delta polling.
#[derive(Debug, Clone, Serialize)]
pub struct GroupCatalogResp {
    pub generation: u64,
    pub seq: u64,
    pub lag_pending: bool,
    pub groups: Vec<GroupSummary>,
}

/// One group's updated lag since a prior `seq`.
#[derive(Debug, Clone, Serialize)]
pub struct GroupLagDelta {
    pub group_id: String,
    pub total_lag: Option<i64>,
    pub lag_pending: bool,
}

/// Incremental lag updates since `since` for a cached group catalog generation.
#[derive(Debug, Clone, Serialize)]
pub struct GroupLagDeltasResp {
    pub generation: u64,
    pub seq: u64,
    pub lag_pending: bool,
    /// True when the cached catalog for the requested generation is gone and
    /// the caller should re-fetch the full catalog.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub resync: bool,
    pub deltas: Vec<GroupLagDelta>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GroupDetail {
    pub group_id: String,
    pub state: String,
    pub protocol_type: String,
    pub protocol: String,
    pub members: Vec<GroupMember>,
    pub offsets: Vec<GroupOffset>,
    pub total_lag: i64,
}

#[derive(Debug, Clone, Serialize)]
pub struct GroupMember {
    pub member_id: String,
    pub client_id: String,
    pub host: String,
    pub assignments: Vec<TopicPartition>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TopicPartition {
    pub topic: String,
    pub partition: i32,
}

#[derive(Debug, Clone, Serialize)]
pub struct GroupOffset {
    pub topic: String,
    pub partition: i32,
    pub current_offset: i64,
    pub high_watermark: i64,
    pub lag: i64,
}

// ---------------------------------------------------------------------------
// Group offset reset
// ---------------------------------------------------------------------------

/// How to interpret the target position when resetting group offsets.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "mode")]
pub enum OffsetResetMode {
    /// Reset to the earliest available offset (beginning) for each partition.
    Earliest,
    /// Reset to the latest offset (end) for each partition.
    Latest,
    /// Reset to an explicit absolute offset (requires `offset` field).
    Offset { offset: i64 },
    /// Reset to the first offset at or after `timestamp_ms`.
    Timestamp,
}

/// Request body for `POST /brokers/clusters/{id}/groups/{group}/reset`.
#[derive(Debug, Clone, Deserialize)]
pub struct GroupResetReq {
    #[serde(flatten)]
    pub mode: OffsetResetMode,
    /// Required when `mode = "timestamp"`.
    #[serde(default)]
    pub timestamp_ms: Option<i64>,
    /// Scope to a single topic (all its partitions committed by this group).
    /// None = all topics the group has offsets for.
    #[serde(default)]
    pub topic: Option<String>,
    /// Explicit confirm for guarded (prod / read-only) clusters.
    #[serde(default)]
    pub confirm: bool,
}

// ---------------------------------------------------------------------------
// Metrics
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct ClusterMetrics {
    /// Sampled throughput series (oldest → newest).
    pub throughput: Vec<ThroughputPoint>,
    /// `null` until two watermark sweeps exist (the first is a baseline) —
    /// "measuring", never a measured 0.
    pub messages_per_sec: Option<f64>,
    /// `null` until the first sweep lands.
    pub total_messages: Option<i64>,
    pub brokers: Vec<BrokerResourceMetrics>,
    pub prometheus_available: bool,
    pub sampled_at: DateTime<Utc>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ThroughputPoint {
    pub ts_ms: i64,
    pub total_messages: i64,
    pub messages_per_sec: f64,
}

#[derive(Debug, Clone, Serialize)]
pub struct BrokerResourceMetrics {
    /// Prometheus `instance`/`node`/shard label, or `broker`.
    pub instance: String,
    pub cpu_percent: Option<f64>,
    pub memory_used_bytes: Option<f64>,
    pub memory_total_bytes: Option<f64>,
    /// A handful of additional notable gauges for display.
    pub extra: Vec<NamedMetric>,
}

#[derive(Debug, Clone, Serialize)]
pub struct NamedMetric {
    pub name: String,
    pub value: f64,
}

// ---------------------------------------------------------------------------
// Schema registry
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub struct SchemaSubject {
    pub subject: String,
    pub version: i32,
    pub id: i32,
    pub schema_type: String,
    pub schema: String,
}

/// Paginated schema subject summaries (used when `offset` or `limit` is passed).
#[derive(Debug, Clone, Serialize)]
pub struct SchemaSubjectsPage {
    pub items: Vec<SchemaSubject>,
    pub total: usize,
    pub offset: usize,
    pub limit: usize,
}

/// One identifier in a subject's version history; bodies are loaded on demand.
#[derive(Debug, Clone, Serialize)]
pub struct SchemaVersion {
    pub version: i32,
}

/// Full detail for a specific schema version, including the raw schema text.
#[derive(Debug, Clone, Serialize)]
pub struct SchemaVersionDetail {
    pub subject: String,
    pub version: i32,
    pub id: i32,
    pub schema_type: String,
    pub schema: String,
}

/// Request body to check compatibility of a new schema against an existing subject.
#[derive(Debug, Clone, Deserialize)]
pub struct CompatCheckReq {
    /// The candidate schema document (JSON string).
    pub schema: String,
    /// Optional schema type override (default: AVRO).
    #[serde(default)]
    pub schema_type: Option<String>,
}

/// Response from a compatibility check.
#[derive(Debug, Clone, Serialize)]
pub struct CompatCheckResp {
    pub compatible: bool,
    pub messages: Vec<String>,
}

// ---------------------------------------------------------------------------
// DLQ / Replay
// ---------------------------------------------------------------------------

/// How to select messages from the source topic for replay.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "snake_case", tag = "type")]
pub enum ReplaySelector {
    /// Re-read the last `count` messages from the source topic.
    Latest { count: usize },
    /// Re-read from absolute offset `from` to `to` (inclusive) on a single partition.
    OffsetRange { partition: i32, from: i64, to: i64 },
    /// Re-read messages at or after the given epoch-ms timestamp.
    Timestamp { timestamp_ms: i64, limit: usize },
}

/// Optional per-message key/value transform applied before producing to the target.
#[derive(Debug, Clone, Deserialize)]
pub struct ReplayTransform {
    /// When set, overwrite the message key with this literal (UTF-8).
    #[serde(default)]
    pub set_key: Option<String>,
    /// When set, add/overwrite a header with this name and value.
    #[serde(default)]
    pub add_header: Option<(String, String)>,
}

/// Request body for `POST /brokers/clusters/{id}/replay`.
#[derive(Debug, Clone, Deserialize)]
pub struct ReplayReq {
    pub source_topic: String,
    pub target_topic: String,
    pub selector: ReplaySelector,
    /// Optional transform applied to every replayed message.
    #[serde(default)]
    pub transform: Option<ReplayTransform>,
    /// Explicit confirm for guarded (prod / read-only) clusters.
    #[serde(default)]
    pub confirm: bool,
}

/// Evidence row for one replayed message.
#[derive(Debug, Clone, Serialize)]
pub struct ReplayEvidence {
    pub partition: i32,
    pub offset: i64,
    pub key_preview: Option<String>,
    pub target_partition: i32,
    pub target_offset: i64,
}

/// Response from a replay run.
#[derive(Debug, Clone, Serialize)]
pub struct ReplayResp {
    pub replay_id: String,
    pub source_topic: String,
    pub target_topic: String,
    pub count: usize,
    pub evidence: Vec<ReplayEvidence>,
    /// A stopped or incompletely audited replay; acknowledged writes remain in evidence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// False when the evidence could not be saved; callers must keep the returned evidence.
    pub evidence_saved: bool,
}

// ---------------------------------------------------------------------------
// Offset-reset dry-run
// ---------------------------------------------------------------------------

/// Per-partition preview of what an offset reset would do (dry-run mode).
#[derive(Debug, Clone, Serialize)]
pub struct DryRunPartition {
    pub topic: String,
    pub partition: i32,
    pub current_offset: i64,
    pub target_offset: i64,
    pub lag_delta: i64,
}

/// Response from `POST /groups/{group}/reset?dry_run=true` — shows what
/// would change without committing anything.
#[derive(Debug, Clone, Serialize)]
pub struct DryRunResp {
    /// Set when a committed reset would be refused (the group still has
    /// live members): `consumer group <g> is <state>; stop its consumers first`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    pub group: String,
    pub partitions: Vec<DryRunPartition>,
    pub total_lag_before: i64,
    pub total_lag_after: i64,
}

/// One partition a failed offset-reset commit did not apply (audit detail).
#[derive(Debug, Clone, Serialize)]
pub struct PartitionError {
    pub topic: String,
    pub partition: i32,
    pub error: String,
}

// ---------------------------------------------------------------------------
// Lag alerts
// ---------------------------------------------------------------------------

/// A configured lag alert for a topic/group pair on a cluster.
#[derive(Debug, Clone, Serialize)]
pub struct LagAlert {
    pub id: String,
    pub cluster_id: String,
    pub topic: String,
    pub group_name: String,
    pub threshold: i64,
    pub enabled: bool,
    pub created_at: chrono::DateTime<chrono::Utc>,
    /// When the most-recently-evaluated lag exceeded the threshold, the breach
    /// delta is surfaced here (None = no current breach or not yet evaluated).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub breach_lag: Option<i64>,
    /// The group's summed lag on the topic as evaluated for THIS response
    /// (`GET …/lag-alerts` describes each alerted group). Absent when the
    /// alert is disabled or the group could not be described in time.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub current_lag: Option<i64>,
}

/// Request body to create a new lag alert.
#[derive(Debug, Clone, Deserialize)]
pub struct NewLagAlertReq {
    pub topic: String,
    pub group_name: String,
    /// Lag count that triggers a breach notice.
    pub threshold: i64,
}

#[cfg(test)]
mod tests {
    #[test]
    fn group_reset_timestamp_mode_requires_timestamp_ms() {
        let parse =
            |v: serde_json::Value| -> super::GroupResetReq { serde_json::from_value(v).unwrap() };
        // Missing (or misspelled) timestamp_ms is a 400, never a rewind to 0.
        let missing = parse(serde_json::json!({"mode": "timestamp", "ts": 5}));
        let err = missing.validate().unwrap_err();
        assert!(matches!(err, otto_core::Error::Invalid(ref m) if m.contains("timestamp_ms")));
        let neg = parse(serde_json::json!({"mode": "timestamp", "timestamp_ms": -1}));
        assert!(neg.validate().is_err());
        let ok =
            parse(serde_json::json!({"mode": "timestamp", "timestamp_ms": 1_700_000_000_000i64}));
        assert!(ok.validate().is_ok());
        // Other modes do not need it.
        assert!(parse(serde_json::json!({"mode": "earliest"}))
            .validate()
            .is_ok());
    }

    #[test]
    fn explicit_reset_offset_uses_the_documented_object_shape() {
        let request: super::GroupResetReq = serde_json::from_value(serde_json::json!({
            "mode": "offset", "offset": 42, "confirm": true
        }))
        .expect("the UI's explicit-offset request must deserialize");
        assert_eq!(
            serde_json::to_value(&request.mode).unwrap(),
            serde_json::json!({"mode": "offset", "offset": 42})
        );
    }
    use super::*;

    #[test]
    fn security_protocol_roundtrip() {
        for p in [
            SecurityProtocol::Plaintext,
            SecurityProtocol::Ssl,
            SecurityProtocol::SaslPlaintext,
            SecurityProtocol::SaslSsl,
        ] {
            assert_eq!(SecurityProtocol::parse(p.as_str()), Some(p));
        }
        assert_eq!(SecurityProtocol::SaslSsl.librdkafka(), "SASL_SSL");
        assert!(SecurityProtocol::SaslSsl.uses_sasl());
        assert!(SecurityProtocol::SaslSsl.uses_tls());
    }

    #[test]
    fn sasl_mechanism_roundtrip() {
        for m in [
            SaslMechanism::Plain,
            SaslMechanism::ScramSha256,
            SaslMechanism::ScramSha512,
        ] {
            assert_eq!(SaslMechanism::parse(m.as_str()), Some(m));
        }
        assert_eq!(SaslMechanism::ScramSha256.librdkafka(), "SCRAM-SHA-256");
    }

    #[test]
    fn sasl_mechanism_serde_matches_db_strings() {
        // serde JSON repr must equal the as_str()/DB/TS strings (regression: the
        // default snake_case would emit `scram_sha512`, breaking the 9096 path).
        for m in [
            SaslMechanism::Plain,
            SaslMechanism::ScramSha256,
            SaslMechanism::ScramSha512,
        ] {
            let json = serde_json::to_string(&m).unwrap();
            assert_eq!(json, format!("\"{}\"", m.as_str()));
            let back: SaslMechanism = serde_json::from_str(&json).unwrap();
            assert_eq!(back, m);
        }
        // Exactly what the UI sends.
        let m: SaslMechanism = serde_json::from_str("\"scram_sha_512\"").unwrap();
        assert_eq!(m, SaslMechanism::ScramSha512);
    }

    #[test]
    fn upsert_ssh_three_state() {
        let base = r#""name":"c","bootstrap_servers":"b:9092""#;
        // Absent → keep (None).
        let req: UpsertClusterReq = serde_json::from_str(&format!("{{{base}}}")).unwrap();
        assert!(req.ssh.is_none());
        // Explicit null → clear (Some(None)).
        let req: UpsertClusterReq =
            serde_json::from_str(&format!("{{{base},\"ssh\":null}}")).unwrap();
        assert_eq!(req.ssh, Some(None));
        // Object → set (Some(Some(..))).
        let req: UpsertClusterReq = serde_json::from_str(&format!(
            "{{{base},\"ssh\":{{\"host\":\"bastion\",\"user\":\"ec2-user\"}}}}"
        ))
        .unwrap();
        let cfg = req.ssh.unwrap().unwrap();
        assert_eq!(cfg.host, "bastion");
        assert_eq!(cfg.port, 22);
        assert_eq!(cfg.user, "ec2-user");
    }

    #[test]
    fn consume_req_defaults() {
        let req: ConsumeReq = serde_json::from_str("{}").unwrap();
        assert_eq!(req.limit, 50);
        assert_eq!(req.decode, ValueFormat::Auto);
        assert_eq!(req.start, StartPosition::Latest);
        assert!(req.partition.is_none());
    }

    #[test]
    fn start_position_tagged() {
        let s: StartPosition = serde_json::from_str(r#"{"type":"offset","offset":42}"#).unwrap();
        assert_eq!(s, StartPosition::Offset { offset: 42 });
        let s: StartPosition = serde_json::from_str(r#"{"type":"beginning"}"#).unwrap();
        assert_eq!(s, StartPosition::Beginning);
    }
}
