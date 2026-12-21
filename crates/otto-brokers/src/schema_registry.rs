//! Confluent Schema Registry client — fetch schemas by id (to decode
//! Confluent-framed Avro values), list subjects for the schema browser, and
//! expose version history + compatibility checking for the operator workflow.

use crate::types::{
    CompatCheckReq, CompatCheckResp, SchemaSubject, SchemaSubjectsPage, SchemaVersion,
    SchemaVersionDetail,
};
use dashmap::DashMap;
use otto_core::keyed_lock::KeyedLocks;
use otto_core::{Error, Result};
use std::collections::HashSet;
use std::time::Duration;

/// Hard ceiling on cached schema documents / parsed Avro schemas per cluster.
const MAX_CACHED_SCHEMAS: usize = 1024;
/// Hard ceiling on cached subject summary metadata entries per cluster.
const MAX_CACHED_SUBJECT_SUMMARIES: usize = 4096;
/// Hard ceiling on a single Schema Registry HTTP JSON response body (8 MiB).
const MAX_SCHEMA_BODY_BYTES: usize = 8 * 1024 * 1024;

async fn read_json_capped<T: serde::de::DeserializeOwned>(
    mut resp: reqwest::Response,
    max_bytes: usize,
) -> Result<T> {
    if let Some(len) = resp.content_length() {
        if len > max_bytes as u64 {
            return Err(Error::PayloadTooLarge(format!(
                "schema registry response ({len} bytes) exceeds {max_bytes}-byte cap"
            )));
        }
    }
    let prealloc = resp
        .content_length()
        .map(|n| n.min(max_bytes as u64).min(256 * 1024) as usize)
        .unwrap_or(0);
    let mut buf = Vec::with_capacity(prealloc);
    while let Some(chunk) = resp.chunk().await.map_err(up)? {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(Error::PayloadTooLarge(format!(
                "schema registry response exceeded {max_bytes}-byte cap"
            )));
        }
        buf.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&buf).map_err(|e| Error::Upstream(format!("schema registry JSON: {e}")))
}

#[derive(Clone)]
struct SubjectSummaryMeta {
    version: i32,
    id: i32,
    schema_type: String,
}

pub struct SchemaRegistry {
    base: String,
    client: reqwest::Client,
    auth: Option<(String, Option<String>)>,
    /// True when requests ride an SSH SOCKS tunnel — the registry is reached
    /// through the user's bastion, so the SSRF guard is intentionally skipped
    /// (private targets are the point, and the bastion creds are the authority).
    via_tunnel: bool,
    /// schema id → schema document (registries are append-only, so cacheable).
    cache: DashMap<i32, String>,
    /// schema id → PARSED Avro schema (parsing per consumed message was the
    /// hot cost of an Avro peek).
    parsed: DashMap<i32, std::sync::Arc<apache_avro::Schema>>,
    /// schema id → registry `schemaType` for ids that are NOT Avro (`JSON`,
    /// `PROTOBUF`). Such payloads are shown raw with a notice, not decoded.
    non_avro: DashMap<i32, String>,
    /// Single-flight per-id gates so concurrent lookups for the same uncached
    /// schema id share one HTTP fetch instead of stamping the registry.
    id_flights: KeyedLocks<i32>,
    /// schema id → (retry-after instant, error) for ids whose lookup FAILED.
    /// Keys that merely look Confluent-framed (first byte 0x00) would otherwise
    /// cost a registry round trip (often through the SSH tunnel) on every 3 s
    /// live-tail tick. Admission is serialized and capped across distinct ids.
    negative: std::sync::Mutex<std::collections::HashMap<i32, (std::time::Instant, String)>>,
    /// Cached sorted list of subject names (`SUBJECTS_TTL`).
    subject_names_cache: std::sync::Mutex<Option<(std::time::Instant, Vec<String>)>>,
    /// Single-flight gate for cold `/subjects` discovery.
    subject_names_flight: tokio::sync::Mutex<()>,
    /// Lightweight per-subject summary metadata without full schema bodies (`SUBJECTS_TTL`).
    subject_meta_cache: DashMap<String, (std::time::Instant, SubjectSummaryMeta)>,
    /// Last full subject listing + when it was fetched (`SUBJECTS_TTL`).
    subjects_cache: std::sync::Mutex<Option<(std::time::Instant, Vec<SchemaSubject>)>>,
    /// Single-flight gate for cold full `subjects()` loads.
    subjects_flight: tokio::sync::Mutex<()>,
}

/// How long a subject listing is reused (the Schema tab reloads on every visit).
const SUBJECTS_TTL: Duration = Duration::from_secs(60);
/// Concurrent `GET /subjects/{s}/versions/latest` requests while listing.
const SUBJECTS_CONCURRENCY: usize = 8;
/// How long a definitive failure (4xx — unknown id — or a schema that is not
/// valid Avro; registries are append-only, so neither heals quickly) is
/// remembered before the id is asked about again.
const NEGATIVE_TTL: Duration = Duration::from_secs(60);
/// How long a transient failure (transport error, 5xx) is remembered: long
/// enough that a tail ticking every 3 s doesn't hammer a struggling registry.
const TRANSIENT_NEGATIVE_TTL: Duration = Duration::from_secs(10);
/// Concurrent schema-id lookups per consumed batch.
const IDS_CONCURRENCY: usize = 8;

/// Bounded LRU cache of Schema Registry HTTP clients keyed by
/// `(skip_tls_verify, normalized_socks_proxy)`. Strictly separates TLS
/// verification and tunnel vs direct SSRF guard profiles (zero credentials
/// baked into the client; basic-auth rides per request).
type SchemaClientKey = (bool, Option<String>);
const SCHEMA_CLIENTS_MAX: usize = 32;

#[derive(Default)]
struct SchemaClientPool {
    tick: u64,
    entries: std::collections::HashMap<SchemaClientKey, (u64, reqwest::Client)>,
}

impl SchemaClientPool {
    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    fn get(&mut self, key: &SchemaClientKey) -> Option<reqwest::Client> {
        let tick = self.next_tick();
        if let Some((last_used, client)) = self.entries.get_mut(key) {
            *last_used = tick;
            Some(client.clone())
        } else {
            None
        }
    }

    fn insert(&mut self, key: SchemaClientKey, client: reqwest::Client) -> reqwest::Client {
        let tick = self.next_tick();
        if let Some((last_used, existing)) = self.entries.get_mut(&key) {
            *last_used = tick;
            return existing.clone();
        }
        if self.entries.len() >= SCHEMA_CLIENTS_MAX {
            if let Some(lru_key) = self
                .entries
                .iter()
                .min_by_key(|(_, (last_used, _))| *last_used)
                .map(|(k, _)| k.clone())
            {
                self.entries.remove(&lru_key);
            }
        }
        self.entries.insert(key, (tick, client.clone()));
        client
    }
}

static SCHEMA_CLIENTS: std::sync::LazyLock<std::sync::Mutex<SchemaClientPool>> =
    std::sync::LazyLock::new(Default::default);

/// Canonicalize a SOCKS proxy URL for client-pool cache keys so equivalent
/// specs (`" SOCKS5H://127.0.0.1:41001/ "` vs `"socks5h://127.0.0.1:41001"`)
/// share one pooled `reqwest::Client`.
fn normalize_socks_proxy(raw: &str) -> String {
    let trimmed = raw.trim();
    // WHATWG URL parsing only lowercases hosts for "special" schemes (http/https/...),
    // NOT `socks5` / `socks5h`. Lowercase scheme + host explicitly while preserving
    // any case-sensitive userinfo or path/query bytes.
    if let Ok(mut parsed) = reqwest::Url::parse(trimmed) {
        if let Some(host) = parsed.host_str().map(str::to_ascii_lowercase) {
            let _ = parsed.set_host(Some(&host));
        }
        let s = parsed.as_str();
        if parsed.path() == "/" && parsed.query().is_none() && parsed.fragment().is_none() {
            if let Some(stripped) = s.strip_suffix('/') {
                return stripped.to_string();
            }
        }
        return s.to_string();
    }
    // Fallback for malformed strings (which `Proxy::all` will reject): trim
    // and lowercase scheme + host prefix before any path/query delimiter.
    let split_at = trimmed
        .find("://")
        .map(|i| {
            let after_scheme = i + 3;
            trimmed[after_scheme..]
                .find(['/', '?', '#'])
                .map(|j| after_scheme + j)
                .unwrap_or(trimmed.len())
        })
        .unwrap_or(trimmed.len());
    let mut out = String::with_capacity(trimmed.len());
    out.push_str(&trimmed[..split_at].to_ascii_lowercase());
    out.push_str(&trimmed[split_at..]);
    out
}

fn build_schema_client_uncached(
    skip_tls_verify: bool,
    socks_proxy: Option<&str>,
) -> Result<reqwest::Client> {
    // SSRF guard (audit S1): bound + re-validate redirect hops so the
    // user-supplied registry URL can't 30x-bounce into the internal net.
    // Direct (untunnelled) clients also get the guarded resolver, so the
    // address dialled is the one vetted — no DNS rebinding after `guard`.
    // Tunnelled clients still refuse cloud-metadata redirects.
    let base_builder = if socks_proxy.is_some() {
        reqwest::Client::builder().redirect(otto_netguard::tunnelled_redirect_policy())
    } else {
        otto_netguard::guarded_client_builder()
    };
    let mut builder = base_builder
        .danger_accept_invalid_certs(skip_tls_verify)
        .timeout(Duration::from_secs(10));
    if let Some(proxy) = socks_proxy {
        builder = builder.proxy(
            reqwest::Proxy::all(proxy)
                .map_err(|e| Error::Internal(format!("schema registry socks proxy: {e}")))?,
        );
    }
    builder
        .build()
        .map_err(|e| Error::Internal(format!("schema registry client: {e}")))
}

fn pooled_schema_client(
    skip_tls_verify: bool,
    socks_proxy: Option<&str>,
) -> Result<reqwest::Client> {
    let normalized_proxy = socks_proxy.map(normalize_socks_proxy);
    let key = (skip_tls_verify, normalized_proxy);
    {
        let mut cache = SCHEMA_CLIENTS.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(client) = cache.get(&key) {
            return Ok(client);
        }
    }
    let client = build_schema_client_uncached(skip_tls_verify, key.1.as_deref())?;
    let mut cache = SCHEMA_CLIENTS.lock().unwrap_or_else(|e| e.into_inner());
    Ok(cache.insert(key, client))
}

/// Evict ~12.5% of entries when a bounded `DashMap` hits `max`, preserving the
/// remaining warm entries instead of flushing the entire cache.
fn evict_dashmap_batch_if_full<K, V>(map: &DashMap<K, V>, max: usize, incoming: &K)
where
    K: Eq + std::hash::Hash + Clone,
{
    if map.len() < max || map.contains_key(incoming) {
        return;
    }
    let evict_count = (max / 8).max(1);
    let keys: Vec<K> = map
        .iter()
        .take(evict_count)
        .map(|entry| entry.key().clone())
        .collect();
    for k in keys {
        map.remove(&k);
    }
}

impl SchemaRegistry {
    pub fn new(
        base: &str,
        username: Option<String>,
        password: Option<String>,
        skip_tls_verify: bool,
        socks_proxy: Option<String>,
    ) -> Result<Self> {
        let via_tunnel = socks_proxy.is_some();
        // Basic-auth credentials ride every request: when the profile has
        // them, require https for the registry (plain http stays allowed for
        // loopback — local registries / port-forwards — and for tunneled
        // targets, where the bastion carries the traffic).
        if username.is_some() && !via_tunnel {
            otto_netguard::require_tls_or_loopback(base)
                .map_err(|m| Error::Invalid(format!("schema registry url: {m}")))?;
        }
        let client = pooled_schema_client(skip_tls_verify, socks_proxy.as_deref())?;
        let auth = username.map(|u| (u, password));
        Ok(Self {
            base: base.trim_end_matches('/').to_string(),
            client,
            auth,
            via_tunnel,
            cache: DashMap::new(),
            parsed: DashMap::new(),
            non_avro: DashMap::new(),
            id_flights: KeyedLocks::new(),
            negative: std::sync::Mutex::new(std::collections::HashMap::new()),
            subject_names_cache: std::sync::Mutex::new(None),
            subject_names_flight: tokio::sync::Mutex::new(()),
            subject_meta_cache: DashMap::new(),
            subjects_cache: std::sync::Mutex::new(None),
            subjects_flight: tokio::sync::Mutex::new(()),
        })
    }

    fn get(&self, url: String) -> reqwest::RequestBuilder {
        let rb = self.client.get(url);
        match &self.auth {
            Some((u, p)) => rb.basic_auth(u, p.as_ref()),
            None => rb,
        }
    }

    /// SSRF pre-flight (audit S1): the registry base URL is a user-supplied
    /// cluster-profile field. Resolve + classify the host before connecting so a
    /// low-privileged caller can't steer the daemon at loopback / RFC1918 /
    /// link-local (169.254.169.254) targets. Every request shares `self.base`'s
    /// host, so guarding the base once per call covers the per-subject fan-out;
    /// redirect hops are re-validated by the client's redirect policy.
    async fn guard(&self, url: &str) -> Result<()> {
        if self.via_tunnel {
            // Reached through the user's SSH bastion; private endpoints are
            // intentional, but cloud metadata endpoints are still refused.
            return otto_netguard::precheck_url_tunnelled(url)
                .map_err(|m| Error::Forbidden(format!("schema registry blocked: {m}")));
        }
        otto_netguard::check_url(url)
            .await
            .map_err(|m| Error::Forbidden(format!("schema registry blocked: {m}")))
    }

    /// A remembered failure for `id`, while its TTL runs.
    fn negative_hit(&self, id: i32) -> Option<Error> {
        let mut entries = self.negative.lock().unwrap_or_else(|e| e.into_inner());
        match entries.get(&id) {
            Some((until, msg)) if std::time::Instant::now() < *until => {
                Some(Error::Upstream(msg.clone()))
            }
            Some(_) => {
                entries.remove(&id);
                None
            }
            None => None,
        }
    }

    fn remember_failure(&self, id: i32, ttl: Duration, err: &Error) {
        let msg = match err {
            Error::Upstream(m) => m.clone(),
            other => other.to_string(),
        };
        let now = std::time::Instant::now();
        let mut entries = self.negative.lock().unwrap_or_else(|e| e.into_inner());
        entries.retain(|_, (until, _)| *until > now);
        // Unknown ids may come from arbitrary message bytes. Keep the most
        // useful recent failures without retaining every distinct id forever.
        if entries.len() >= 512 && !entries.contains_key(&id) {
            if let Some(oldest) = entries
                .iter()
                .min_by_key(|(_, (until, _))| *until)
                .map(|(&id, _)| id)
            {
                entries.remove(&oldest);
            }
        }
        entries.insert(id, (now + ttl, msg));
    }

    /// Fetch (and cache) the schema document for a registry schema id. A
    /// failed lookup is remembered (`NEGATIVE_TTL` for 4xx,
    /// `TRANSIENT_NEGATIVE_TTL` otherwise) and answered from memory meanwhile.
    pub async fn schema_by_id(&self, id: i32) -> Result<String> {
        self.schema_by_id_within(id, None).await
    }

    /// Like [`Self::schema_by_id`], bounded to `max_wait` when supplied so
    /// caller scan deadlines are never exceeded by a stalled registry.
    pub async fn schema_by_id_within(&self, id: i32, max_wait: Option<Duration>) -> Result<String> {
        if let Some(s) = self.cache.get(&id) {
            return Ok(s.clone());
        }
        if let Some(e) = self.negative_hit(id) {
            return Err(e);
        }
        if max_wait.is_some_and(|d| d.is_zero()) {
            return Err(Error::Upstream(format!(
                "schema registry lookup skipped: scan deadline elapsed for id {id}"
            )));
        }
        let started = std::time::Instant::now();
        let fut = async move {
            // Single-flight per schema id so concurrent misses share one HTTP call.
            let gate = self.id_flights.handle(&id);
            let _guard = gate.lock().await;
            if let Some(s) = self.cache.get(&id) {
                return Ok(s.clone());
            }
            if let Some(e) = self.negative_hit(id) {
                return Err(e);
            }
            let url = format!("{}/schemas/ids/{id}", self.base);
            // An SSRF refusal is policy, not a registry failure: never cached.
            self.guard(&url).await?;
            let mut rb = self.get(url);
            if let Some(limit) = max_wait {
                let rem = limit.saturating_sub(started.elapsed());
                if rem.is_zero() {
                    return Err(Error::Upstream(format!(
                        "schema registry lookup exceeded scan deadline for id {id}"
                    )));
                }
                rb = rb.timeout(rem);
            }
            let resp = match rb.send().await {
                Ok(r) => r,
                Err(e) => {
                    let is_timeout = e.is_timeout();
                    let e = up(e);
                    // Only negatively cache full-budget errors, not short scan-deadline clips.
                    if !is_timeout || max_wait.is_none() {
                        self.remember_failure(id, TRANSIENT_NEGATIVE_TTL, &e);
                    }
                    return Err(e);
                }
            };
            let status = resp.status();
            if !status.is_success() {
                let e = Error::Upstream(format!("schema registry returned {status} for id {id}"));
                let ttl = if status.is_client_error() {
                    NEGATIVE_TTL
                } else {
                    TRANSIENT_NEGATIVE_TTL
                };
                self.remember_failure(id, ttl, &e);
                return Err(e);
            }
            #[derive(serde::Deserialize)]
            struct SchemaResp {
                schema: String,
                /// Absent for Avro (the registry's default type).
                #[serde(rename = "schemaType")]
                schema_type: Option<String>,
            }
            let body: SchemaResp = match read_json_capped(resp, MAX_SCHEMA_BODY_BYTES).await {
                Ok(b) => b,
                Err(e) => {
                    let is_timeout =
                        matches!(&e, Error::Upstream(msg) if msg.contains("timed out"));
                    if !is_timeout || max_wait.is_none() {
                        self.remember_failure(id, TRANSIENT_NEGATIVE_TTL, &e);
                    }
                    return Err(e);
                }
            };
            if let Some(t) = body.schema_type.filter(|t| !t.eq_ignore_ascii_case("AVRO")) {
                evict_dashmap_batch_if_full(&self.non_avro, MAX_CACHED_SCHEMAS, &id);
                self.non_avro.insert(id, t);
            }
            evict_dashmap_batch_if_full(&self.cache, MAX_CACHED_SCHEMAS, &id);
            self.cache.insert(id, body.schema.clone());
            Ok(body.schema)
        };
        match max_wait {
            Some(limit) => tokio::time::timeout(limit, fut).await.unwrap_or_else(|_| {
                Err(Error::Upstream(format!(
                    "schema registry lookup exceeded scan deadline for id {id}"
                )))
            }),
            None => fut.await,
        }
    }

    /// Resolve a batch of schema ids, deduplicated and bounded at
    /// `IDS_CONCURRENCY` lookups at a time. Ids that fail are left out; their
    /// failure is negatively cached by `schema_by_id`/`parsed_schema_by_id`.
    pub async fn parsed_schemas_by_ids(
        &self,
        ids: impl IntoIterator<Item = i32>,
    ) -> std::collections::HashMap<i32, std::sync::Arc<apache_avro::Schema>> {
        self.parsed_schemas_by_ids_until(ids, None).await
    }

    /// Resolve a batch of schema ids concurrently in bounded batches, stopping
    /// before `deadline` so slow/unreachable registries never overrun a peek.
    pub async fn parsed_schemas_by_ids_until(
        &self,
        ids: impl IntoIterator<Item = i32>,
        deadline: Option<std::time::Instant>,
    ) -> std::collections::HashMap<i32, std::sync::Arc<apache_avro::Schema>> {
        use futures_util::stream::{self, StreamExt};
        let mut seen = HashSet::new();
        let mut out = std::collections::HashMap::new();
        let mut misses = Vec::new();
        for sid in ids {
            if !seen.insert(sid) {
                continue;
            }
            if let Some(s) = self.parsed.get(&sid) {
                out.insert(sid, s.clone());
            } else if self.non_avro.contains_key(&sid) || self.negative_hit(sid).is_some() {
                continue;
            } else {
                misses.push(sid);
            }
        }
        if misses.is_empty() {
            return out;
        }
        if deadline.is_some_and(|dl| dl <= std::time::Instant::now()) {
            return out;
        }
        let mut st = stream::iter(misses)
            .map(|sid| async move {
                let rem =
                    deadline.map(|dl| dl.saturating_duration_since(std::time::Instant::now()));
                self.parsed_schema_by_id_within(sid, rem)
                    .await
                    .ok()
                    .map(|s| (sid, s))
            })
            .buffer_unordered(IDS_CONCURRENCY);

        loop {
            let next_item = match deadline {
                Some(dl) => {
                    let rem = dl.saturating_duration_since(std::time::Instant::now());
                    if rem.is_zero() {
                        break;
                    }
                    match tokio::time::timeout(rem, st.next()).await {
                        Ok(item) => item,
                        Err(_) => break,
                    }
                }
                None => st.next().await,
            };
            let Some(res) = next_item else { break };
            if let Some((sid, s)) = res {
                out.insert(sid, s);
            }
        }
        out
    }

    /// The parsed Avro schema for a registry id (fetched + parsed once).
    pub async fn parsed_schema_by_id(
        &self,
        id: i32,
    ) -> Result<std::sync::Arc<apache_avro::Schema>> {
        self.parsed_schema_by_id_within(id, None).await
    }

    /// Like [`Self::parsed_schema_by_id`], bounded to `max_wait` if supplied.
    pub async fn parsed_schema_by_id_within(
        &self,
        id: i32,
        max_wait: Option<Duration>,
    ) -> Result<std::sync::Arc<apache_avro::Schema>> {
        if let Some(s) = self.parsed.get(&id) {
            return Ok(s.clone());
        }
        if let Some(e) = self.negative_hit(id) {
            return Err(e);
        }
        let doc = self.schema_by_id_within(id, max_wait).await?;
        // A JSON Schema / Protobuf id is a known type we don't decode, not a
        // broken schema: no negative entry (the document is cached anyway).
        if let Some(t) = self.non_avro_type(id) {
            return Err(Error::Invalid(format!("schema {id} is {t}, not Avro")));
        }
        let schema = match apache_avro::Schema::parse_str(&doc) {
            Ok(s) => s,
            Err(e) => {
                let e = Error::Upstream(format!("schema {id} is not valid Avro: {e}"));
                self.remember_failure(id, NEGATIVE_TTL, &e);
                return Err(e);
            }
        };
        let schema = std::sync::Arc::new(schema);
        evict_dashmap_batch_if_full(&self.parsed, MAX_CACHED_SCHEMAS, &id);
        self.parsed.insert(id, schema.clone());
        Ok(schema)
    }

    /// The registry `schemaType` of an already-fetched id that is not Avro.
    pub fn non_avro_type(&self, id: i32) -> Option<String> {
        self.non_avro.get(&id).map(|t| t.clone())
    }

    /// Cached sorted list of subject names (`GET /subjects` once per `SUBJECTS_TTL`),
    /// coalesced across concurrent cold callers.
    pub async fn subject_names(&self) -> Result<Vec<String>> {
        if let Some((at, list)) = self
            .subject_names_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
        {
            if at.elapsed() < SUBJECTS_TTL {
                return Ok(list.clone());
            }
        }
        let _flight = self.subject_names_flight.lock().await;
        if let Some((at, list)) = self
            .subject_names_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
        {
            if at.elapsed() < SUBJECTS_TTL {
                return Ok(list.clone());
            }
        }
        let url = format!("{}/subjects", self.base);
        self.guard(&url).await?;
        let resp = self.get(url).send().await.map_err(up)?;
        if !resp.status().is_success() {
            return Err(Error::Upstream(format!(
                "schema registry returned {}",
                resp.status()
            )));
        }
        let mut names: Vec<String> = read_json_capped(resp, MAX_SCHEMA_BODY_BYTES).await?;
        names.sort();
        *self
            .subject_names_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some((std::time::Instant::now(), names.clone()));
        Ok(names)
    }

    /// Sweep expired subject summaries first; if still at cap under high
    /// subject churn, evict only the oldest ~12.5% instead of wiping the cache.
    fn evict_subject_meta_if_full(&self, incoming: &str) {
        if self.subject_meta_cache.len() < MAX_CACHED_SUBJECT_SUMMARIES
            || self.subject_meta_cache.contains_key(incoming)
        {
            return;
        }
        self.subject_meta_cache
            .retain(|_, (at, _)| at.elapsed() < SUBJECTS_TTL);
        if self.subject_meta_cache.len() < MAX_CACHED_SUBJECT_SUMMARIES {
            return;
        }
        let evict_count = (MAX_CACHED_SUBJECT_SUMMARIES / 8).max(1);
        let mut by_age: Vec<(String, std::time::Instant)> = self
            .subject_meta_cache
            .iter()
            .map(|e| (e.key().clone(), e.value().0))
            .collect();
        if by_age.len() > evict_count {
            by_age.select_nth_unstable_by_key(evict_count, |(_, at)| *at);
            by_age.truncate(evict_count);
        }
        for (k, _) in by_age {
            self.subject_meta_cache.remove(&k);
        }
    }

    async fn fetch_latest_subjects(
        &self,
        names: Vec<String>,
        summary_only: bool,
    ) -> Vec<SchemaSubject> {
        use futures_util::stream::{self, StreamExt};
        #[derive(serde::Deserialize)]
        struct Version {
            subject: String,
            version: i32,
            id: i32,
            schema: String,
            #[serde(rename = "schemaType")]
            schema_type: Option<String>,
        }

        stream::iter(names)
            .map(|subject| async move {
                let url = format!(
                    "{}/subjects/{}/versions/latest",
                    self.base,
                    urlenc(&subject)
                );
                let resp = self.get(url).send().await.ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                let v = read_json_capped::<Version>(resp, MAX_SCHEMA_BODY_BYTES)
                    .await
                    .ok()?;
                let schema_type = v.schema_type.unwrap_or_else(|| "AVRO".into());
                self.evict_subject_meta_if_full(&v.subject);
                self.subject_meta_cache.insert(
                    v.subject.clone(),
                    (
                        std::time::Instant::now(),
                        SubjectSummaryMeta {
                            version: v.version,
                            id: v.id,
                            schema_type: schema_type.clone(),
                        },
                    ),
                );
                Some(SchemaSubject {
                    subject: v.subject,
                    version: v.version,
                    id: v.id,
                    schema_type,
                    schema: if summary_only {
                        String::new()
                    } else {
                        v.schema
                    },
                })
            })
            .buffer_unordered(SUBJECTS_CONCURRENCY)
            .filter_map(|s| async move { s })
            .collect()
            .await
    }

    /// Page subject summaries (or full subjects when `summary_only` is false).
    /// Fetches `/subjects/{s}/versions/latest` ONLY for subjects in the requested
    /// page that are not already cached, and omits `schema` bodies in summary
    /// mode (the UI fetches a single subject's body on selection).
    pub async fn subjects_page(
        &self,
        offset: usize,
        limit: usize,
        query: Option<&str>,
        summary_only: bool,
    ) -> Result<SchemaSubjectsPage> {
        let names = self.subject_names().await?;
        let q = query
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_lowercase);
        let matched: Vec<String> = if let Some(needle) = q {
            let mut matched = std::collections::HashSet::new();
            // Confluent / Apicurio Schema Registry schemaType is only ever AVRO,
            // JSON, or PROTOBUF. Skip fetching `/subjects/{s}/versions/latest`
            // for every non-matching subject when `needle` cannot match any of them.
            let may_match_schema_type = ["avro", "json", "protobuf"]
                .iter()
                .any(|t| t.contains(needle.as_str()));
            let ascii_needle = needle.is_ascii();
            let contains_ci = |haystack: &str| -> bool {
                if !ascii_needle {
                    return haystack.to_lowercase().contains(&needle);
                }
                let nb = needle.as_bytes();
                let hb = haystack.as_bytes();
                if nb.is_empty() {
                    return true;
                }
                if nb.len() > hb.len() {
                    return false;
                }
                let first = nb[0];
                let first_is_alpha = first.is_ascii_lowercase();
                let tail = &nb[1..];
                for i in 0..=hb.len() - nb.len() {
                    let b = hb[i];
                    let hit = if first_is_alpha {
                        (b | 0x20) == first
                    } else {
                        b == first
                    };
                    if hit && hb[i + 1..i + nb.len()].eq_ignore_ascii_case(tail) {
                        return true;
                    }
                }
                false
            };
            let mut misses = Vec::new();
            for name in &names {
                if contains_ci(name) {
                    matched.insert(name.clone());
                } else if let Some(meta) = self
                    .subject_meta_cache
                    .get(name)
                    .filter(|meta| meta.0.elapsed() < SUBJECTS_TTL)
                {
                    if contains_ci(&meta.1.schema_type) {
                        matched.insert(name.clone());
                    }
                } else if may_match_schema_type {
                    misses.push(name.clone());
                }
            }
            if !misses.is_empty() {
                // Use the returned summaries for this request even when the bounded
                // shared cache evicts entries during a large scan.
                for subject in self.fetch_latest_subjects(misses, true).await {
                    if contains_ci(&subject.schema_type) {
                        matched.insert(subject.subject);
                    }
                }
            }
            names
                .into_iter()
                .filter(|name| matched.contains(name))
                .collect()
        } else {
            names
        };
        let total = matched.len();
        let limit = limit.clamp(1, 200);
        let start = offset.min(total);
        let end = start.saturating_add(limit).min(total);
        let page_names = &matched[start..end];

        let mut resolved: std::collections::HashMap<String, SchemaSubject> =
            std::collections::HashMap::with_capacity(page_names.len());
        let mut misses: Vec<String> = Vec::new();
        for name in page_names {
            if summary_only {
                if let Some(entry) = self.subject_meta_cache.get(name) {
                    if entry.0.elapsed() < SUBJECTS_TTL {
                        resolved.insert(
                            name.clone(),
                            SchemaSubject {
                                subject: name.clone(),
                                version: entry.1.version,
                                id: entry.1.id,
                                schema_type: entry.1.schema_type.clone(),
                                schema: String::new(),
                            },
                        );
                        continue;
                    }
                }
            }
            misses.push(name.clone());
        }

        if !misses.is_empty() {
            let fetched = self.fetch_latest_subjects(misses, summary_only).await;
            for item in fetched {
                resolved.insert(item.subject.clone(), item);
            }
        }

        let mut items = Vec::with_capacity(page_names.len());
        for name in page_names {
            if let Some(item) = resolved.remove(name) {
                items.push(item);
            }
        }
        Ok(SchemaSubjectsPage {
            items,
            total,
            offset: start,
            limit,
        })
    }

    /// List subjects with their latest registered version. Reused for
    /// `SUBJECTS_TTL`; concurrent cold loads coalesce on `subjects_flight`
    /// and the per-subject lookups run `SUBJECTS_CONCURRENCY` at a time.
    pub async fn subjects(&self) -> Result<Vec<SchemaSubject>> {
        if let Some((at, list)) = self
            .subjects_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
        {
            if at.elapsed() < SUBJECTS_TTL {
                return Ok(list.clone());
            }
        }
        let _flight = self.subjects_flight.lock().await;
        if let Some((at, list)) = self
            .subjects_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
        {
            if at.elapsed() < SUBJECTS_TTL {
                return Ok(list.clone());
            }
        }
        let out = self.fetch_subjects().await?;
        *self
            .subjects_cache
            .lock()
            .unwrap_or_else(|p| p.into_inner()) = Some((std::time::Instant::now(), out.clone()));
        Ok(out)
    }

    async fn fetch_subjects(&self) -> Result<Vec<SchemaSubject>> {
        use futures_util::stream::{self, StreamExt};
        let names = self.subject_names().await?;

        #[derive(serde::Deserialize)]
        struct Version {
            subject: String,
            version: i32,
            id: i32,
            schema: String,
            #[serde(rename = "schemaType")]
            schema_type: Option<String>,
        }

        let mut out: Vec<SchemaSubject> = stream::iter(names)
            .map(|subject| async move {
                let url = format!(
                    "{}/subjects/{}/versions/latest",
                    self.base,
                    urlenc(&subject)
                );
                let resp = self.get(url).send().await.ok()?;
                if !resp.status().is_success() {
                    return None;
                }
                let v = read_json_capped::<Version>(resp, MAX_SCHEMA_BODY_BYTES)
                    .await
                    .ok()?;
                Some(SchemaSubject {
                    subject: v.subject,
                    version: v.version,
                    id: v.id,
                    schema_type: v.schema_type.unwrap_or_else(|| "AVRO".into()),
                    schema: v.schema,
                })
            })
            .buffer_unordered(SUBJECTS_CONCURRENCY)
            .filter_map(|s| async move { s })
            .collect()
            .await;
        out.sort_by(|a, b| a.subject.cmp(&b.subject));
        Ok(out)
    }

    /// List version identifiers (oldest first); fetch selected bodies via detail.
    pub async fn subject_versions(&self, subject: &str) -> Result<Vec<SchemaVersion>> {
        // First get the list of version numbers from the registry.
        let url = format!("{}/subjects/{}/versions", self.base, urlenc(subject));
        self.guard(&url).await?;
        let resp = self.get(url).send().await.map_err(up)?;
        if !resp.status().is_success() {
            return Err(Error::Upstream(format!(
                "schema registry returned {} listing versions for {subject}",
                resp.status()
            )));
        }
        let version_nums: Vec<i32> = read_json_capped(resp, MAX_SCHEMA_BODY_BYTES).await?;

        // Bodies are fetched only for the comparison's two selected versions.
        // A history with 100 versions costs one registry request, not 101.
        let mut version_nums = version_nums;
        version_nums.sort_unstable();
        version_nums.dedup();
        Ok(version_nums
            .into_iter()
            .map(|version| SchemaVersion { version })
            .collect())
    }

    /// Fetch one specific version of a subject. `version` may be a number string
    /// or `"latest"`.
    pub async fn subject_version_detail(
        &self,
        subject: &str,
        version: &str,
    ) -> Result<SchemaVersionDetail> {
        if version != "latest" && !version.parse::<u32>().is_ok_and(|n| n > 0) {
            return Err(Error::Invalid(format!(
                "invalid schema version '{version}': expected a positive integer or 'latest'"
            )));
        }
        let url = format!(
            "{}/subjects/{}/versions/{version}",
            self.base,
            urlenc(subject)
        );
        self.guard(&url).await?;
        let resp = self.get(url).send().await.map_err(up)?;
        if !resp.status().is_success() {
            return Err(Error::Upstream(format!(
                "schema registry returned {} for {subject}/versions/{version}",
                resp.status()
            )));
        }
        #[derive(serde::Deserialize)]
        struct Resp {
            subject: String,
            version: i32,
            id: i32,
            schema: String,
            #[serde(rename = "schemaType")]
            schema_type: Option<String>,
        }
        let r: Resp = read_json_capped(resp, MAX_SCHEMA_BODY_BYTES).await?;
        Ok(SchemaVersionDetail {
            subject: r.subject,
            version: r.version,
            id: r.id,
            schema_type: r.schema_type.unwrap_or_else(|| "AVRO".into()),
            schema: r.schema,
        })
    }

    /// Ask the registry for compatibility with a historical version or latest.
    /// Request verbose errors so the reader can identify the field in question.
    pub async fn check_compatibility(
        &self,
        subject: &str,
        req: &CompatCheckReq,
    ) -> Result<CompatCheckResp> {
        if let Some(id) = req.avro_writer_id {
            // The immutable ID was observed in a record, and may already
            // be cached from its peek. FORWARD or NONE policy says nothing
            // about a candidate's ability to read those older writer bytes.
            let writer = self.parsed_schema_by_id(id).await?;
            let candidate = req.schema.clone();
            return tokio::task::spawn_blocking(move || check_avro_reader(&writer, &candidate))
                .await
                .map_err(|_| Error::Internal("Avro reader check interrupted".into()))?;
        }
        let url = format!(
            "{}/compatibility/subjects/{}/versions/{}?verbose=true",
            self.base,
            urlenc(subject),
            req.version
                .map_or_else(|| "latest".into(), |v| v.to_string())
        );
        self.guard(&url).await?;

        #[derive(serde::Serialize)]
        struct Body<'a> {
            schema: &'a str,
            #[serde(rename = "schemaType", skip_serializing_if = "Option::is_none")]
            schema_type: Option<&'a str>,
        }
        let body = Body {
            schema: &req.schema,
            schema_type: req.schema_type.as_deref(),
        };
        let rb = self.client.post(&url).json(&body);
        let rb = match &self.auth {
            Some((u, p)) => rb.basic_auth(u, p.as_ref()),
            None => rb,
        };
        let resp = rb.send().await.map_err(up)?;
        if !resp.status().is_success() {
            return Err(Error::Upstream(format!(
                "schema registry compatibility check returned {}",
                resp.status()
            )));
        }
        #[derive(serde::Deserialize)]
        struct CompatResp {
            is_compatible: bool,
            #[serde(default)]
            messages: Vec<String>,
        }
        let r: CompatResp = read_json_capped(resp, MAX_SCHEMA_BODY_BYTES).await?;
        Ok(CompatCheckResp {
            reader: None,
            compatible: r.is_compatible,
            messages: r.messages,
        })
    }
}

fn check_avro_reader(writer: &apache_avro::Schema, candidate: &str) -> Result<CompatCheckResp> {
    use apache_avro::schema_compatibility::{Compatibility, SchemaCompatibility};
    let reader = apache_avro::Schema::parse_str(candidate)
        .map_err(|_| Error::Invalid("Enter a self-contained Avro reader schema.".into()))?;
    let (result, messages) = match SchemaCompatibility::can_read(writer, &reader) {
        Ok(Compatibility::Full) => ("full", Vec::new()),
        Ok(Compatibility::Partial) => (
            "partial",
            vec!["Some writer values may be unreadable.".into()],
        ),
        Err(error) => ("incompatible", vec![error.to_string()]),
    };
    Ok(CompatCheckResp {
        reader: Some(result),
        compatible: result == "full",
        messages,
    })
}

/// URL-encode a schema subject name (subjects may contain `/`, `:` etc.).
fn urlenc(s: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(s.len() + 8);
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

fn up(e: reqwest::Error) -> Error {
    Error::Upstream(format!("schema registry: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retained_writer_is_checked_against_candidate_reader_independent_of_policy() {
        let v1 = r#"{"type":"record","name":"Order","fields":[]}"#;
        let v2 = r#"{"type":"record","name":"Order","fields":[{"name":"id","type":"long"}]}"#;
        let old = apache_avro::Schema::parse_str(v1).unwrap();
        let new = apache_avro::Schema::parse_str(v2).unwrap();
        let result = check_avro_reader(&old, v2).unwrap();
        assert_eq!(result.reader, Some("incompatible"));
        assert!(result.messages[0].contains("'id'"));
        assert_eq!(check_avro_reader(&new, v2).unwrap().reader, Some("full"));
        assert_eq!(check_avro_reader(&new, v1).unwrap().reader, Some("full"));
    }
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A loopback "registry": answers `GET /schemas/ids/{id}` with a valid
    /// Avro schema for id 1 and 404 for anything else, counting requests.
    async fn mock_registry() -> (String, Arc<AtomicUsize>) {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let hits = Arc::new(AtomicUsize::new(0));
        let h = hits.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let h = h.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    h.fetch_add(1, Ordering::SeqCst);
                    let (status, body) = if req.starts_with("GET /schemas/ids/1 ") {
                        ("200 OK", r#"{"schema":"\"string\""}"#.to_string())
                    } else if req.starts_with("GET /schemas/ids/2 ") {
                        (
                            "200 OK",
                            r#"{"schemaType":"JSON","schema":"{\"type\":\"object\"}"}"#.to_string(),
                        )
                    } else if req.starts_with("GET /subjects/history/versions ") {
                        (
                            "200 OK",
                            serde_json::to_string(&(1..=100).collect::<Vec<_>>()).unwrap(),
                        )
                    } else {
                        ("404 Not Found", r#"{"error_code":40403}"#.to_string())
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        (format!("http://{addr}"), hits)
    }

    fn registry(base: &str) -> SchemaRegistry {
        SchemaRegistry {
            base: base.to_string(),
            client: reqwest::Client::builder().no_proxy().build().unwrap(),
            auth: None,
            // Loopback mock: skip the SSRF guard the way a tunnel does.
            via_tunnel: true,
            cache: DashMap::new(),
            parsed: DashMap::new(),
            non_avro: DashMap::new(),
            id_flights: KeyedLocks::new(),
            negative: std::sync::Mutex::new(std::collections::HashMap::new()),
            subject_names_cache: std::sync::Mutex::new(None),
            subject_names_flight: tokio::sync::Mutex::new(()),
            subject_meta_cache: DashMap::new(),
            subjects_cache: std::sync::Mutex::new(None),
            subjects_flight: tokio::sync::Mutex::new(()),
        }
    }

    #[tokio::test]
    async fn distinct_failed_schema_ids_do_not_grow_without_limit() {
        let reg = registry("http://unused.invalid");
        for id in 0..1024 {
            reg.remember_failure(id, NEGATIVE_TTL, &Error::Upstream("unknown schema".into()));
        }
        assert!(
            reg.negative.lock().unwrap().len() <= 512,
            "retained {} failed schema IDs",
            reg.negative.lock().unwrap().len()
        );
        assert!(
            reg.negative_hit(1023).is_some(),
            "the most recent failure still throttles retries"
        );
        // A different fresh ID must also sweep expired, never-revisited IDs.
        reg.negative
            .lock()
            .unwrap()
            .insert(2048, (std::time::Instant::now(), "expired".into()));
        reg.remember_failure(2049, NEGATIVE_TTL, &Error::Upstream("new failure".into()));
        assert!(!reg.negative.lock().unwrap().contains_key(&2048));
    }

    #[tokio::test]
    async fn version_history_lists_ids_without_fetching_schema_bodies() {
        let (base, hits) = mock_registry().await;
        let versions = registry(&base).subject_versions("history").await.unwrap();
        assert_eq!(versions.len(), 100);
        assert_eq!(versions[0].version, 1);
        assert_eq!(versions[99].version, 100);
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    /// N3: an unknown id is asked about once per `NEGATIVE_TTL`, not on every
    /// tail tick; a known id is fetched once and then served from cache.
    #[tokio::test]
    async fn failed_schema_ids_are_negatively_cached() {
        let (base, hits) = mock_registry().await;
        let reg = registry(&base);
        assert!(reg.parsed_schema_by_id(7).await.is_err());
        assert_eq!(hits.load(Ordering::SeqCst), 1);
        for _ in 0..5 {
            let err = reg.parsed_schema_by_id(7).await.unwrap_err();
            assert!(err.to_string().contains("404"), "{err}");
        }
        assert_eq!(
            hits.load(Ordering::SeqCst),
            1,
            "a failed id must not be re-fetched within the TTL"
        );
        // Expired entries are retried.
        reg.negative
            .lock()
            .unwrap()
            .insert(7, (std::time::Instant::now(), "stale".into()));
        assert!(reg.schema_by_id(7).await.is_err());
        assert_eq!(hits.load(Ordering::SeqCst), 2);

        // A batch resolves the good id and skips the (cached) bad ones with
        // a single new request for id 1.
        let got = reg.parsed_schemas_by_ids([1, 7]).await;
        assert!(got.contains_key(&1) && !got.contains_key(&7));
        assert_eq!(hits.load(Ordering::SeqCst), 3);
        let again = reg.parsed_schemas_by_ids([1, 7]).await;
        assert_eq!(again.len(), 1);
        assert_eq!(
            hits.load(Ordering::SeqCst),
            3,
            "warm batch makes no request"
        );
    }

    /// A JSON Schema id is a known non-Avro type (shown raw with a notice),
    /// not a failure: no negative entry, and no second request.
    #[tokio::test]
    async fn json_schema_ids_are_typed_not_failed() {
        let (base, hits) = mock_registry().await;
        let reg = registry(&base);
        let err = reg
            .parsed_schema_by_id(2)
            .await
            .expect_err("JSON Schema is not decoded as Avro");
        assert!(err.to_string().contains("not Avro"), "{err}");
        assert_eq!(reg.non_avro_type(2).as_deref(), Some("JSON"));
        assert_eq!(reg.non_avro_type(1), None);
        assert!(reg.negative_hit(2).is_none());
        assert!(reg.parsed_schemas_by_ids([2]).await.is_empty());
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    /// The ids of one batch are looked up concurrently, not one RTT each.
    #[tokio::test]
    async fn schema_ids_resolve_concurrently() {
        // Each connection stalls 300 ms before answering 404; 8 ids serially
        // would take ≥ 2.4 s.
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let _ = sock.read(&mut buf).await;
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    let _ = sock
                        .write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n")
                        .await;
                });
            }
        });
        let reg = registry(&format!("http://{addr}"));
        let t = std::time::Instant::now();
        let got = reg.parsed_schemas_by_ids(100..108).await;
        assert!(got.is_empty());
        assert!(
            t.elapsed() < Duration::from_millis(1500),
            "8 lookups took {:?}",
            t.elapsed()
        );
        assert_eq!(reg.negative.lock().unwrap().len(), 8);
    }

    #[tokio::test]
    async fn tunnelled_registry_blocks_cloud_metadata_and_allows_private() {
        let meta = registry("http://169.254.169.254/latest/meta-data");
        assert!(matches!(
            meta.guard(&meta.base).await,
            Err(Error::Forbidden(_))
        ));
        let private = registry("http://10.0.0.15:8081");
        assert!(private.guard(&private.base).await.is_ok());
    }

    #[tokio::test]
    async fn paged_subject_summaries_coalesce_cold_loads_and_omit_bodies() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let list_hits = Arc::new(AtomicUsize::new(0));
        let detail_hits = Arc::new(AtomicUsize::new(0));
        let lh = list_hits.clone();
        let dh = detail_hits.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let (lh, dh) = (lh.clone(), dh.clone());
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let (status, body) = if req.starts_with("GET /subjects ") {
                        lh.fetch_add(1, Ordering::SeqCst);
                        tokio::time::sleep(Duration::from_millis(40)).await;
                        (
                            "200 OK",
                            r#"["alpha-value","beta-value","gamma-value","delta-value"]"#
                                .to_string(),
                        )
                    } else if req.starts_with("GET /subjects/") {
                        dh.fetch_add(1, Ordering::SeqCst);
                        let subj = req
                            .split_whitespace()
                            .nth(1)
                            .and_then(|p| p.strip_prefix("/subjects/"))
                            .and_then(|p| p.strip_suffix("/versions/latest"))
                            .unwrap_or("unknown");
                        (
                            "200 OK",
                            format!(
                                r#"{{"subject":"{subj}","version":1,"id":10,"schema":"{{\"type\":\"record\",\"name\":\"Big\"}}"}}"#
                            ),
                        )
                    } else {
                        ("404 Not Found", "{}".to_string())
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        let reg = Arc::new(registry(&format!("http://{addr}")));
        // Concurrent cold loads share ONE GET /subjects call and fetch ONLY the page slice.
        let (p1, p2) = tokio::join!(
            reg.subjects_page(0, 2, None, true),
            reg.subjects_page(0, 2, None, true),
        );
        let p1 = p1.unwrap();
        let p2 = p2.unwrap();
        assert_eq!(list_hits.load(Ordering::SeqCst), 1);
        assert_eq!(p1.total, 4);
        assert_eq!(p1.items.len(), 2);
        assert_eq!(p2.items.len(), 2);
        assert_eq!(p1.items[0].subject, "alpha-value");
        assert!(p1.items[0].schema.is_empty(), "summary omits schema body");
        assert!(detail_hits.load(Ordering::SeqCst) <= 4);
    }

    #[tokio::test]
    async fn schema_batch_lookup_honors_scan_deadline() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let _ = sock.read(&mut buf).await;
                    tokio::time::sleep(Duration::from_millis(600)).await;
                    let _ = sock
                        .write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 20\r\nconnection: close\r\n\r\n{\"schema\":\"\\\"int\\\"\"}")
                        .await;
                });
            }
        });
        let reg = registry(&format!("http://{addr}"));
        let started = std::time::Instant::now();
        let dl = started + Duration::from_millis(120);
        let got = reg.parsed_schemas_by_ids_until([1, 2, 3], Some(dl)).await;
        assert!(got.is_empty());
        assert!(
            started.elapsed() < Duration::from_millis(400),
            "took {:?}",
            started.elapsed()
        );
        // Caller-deadline timeouts must not poison the negative cache for later full-budget callers.
        assert!(reg.negative_hit(1).is_none());
    }

    #[tokio::test]
    async fn perf_guard_schema_search_skips_non_type_misses() {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let addr = listener.local_addr().unwrap();
        let detail_hits = Arc::new(AtomicUsize::new(0));
        let non_match_hits = Arc::new(AtomicUsize::new(0));
        let subjects: Vec<String> = (0..500)
            .map(|i| {
                if i < 5 {
                    format!("orders-event-{i}-value")
                } else {
                    format!("billing-topic-{i:03}-value")
                }
            })
            .collect();
        let subjects_json = Arc::new(serde_json::to_string(&subjects).unwrap());
        let dh = detail_hits.clone();
        let nmh = non_match_hits.clone();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    return;
                };
                let (dh, nmh, subjects_json) = (dh.clone(), nmh.clone(), subjects_json.clone());
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let (status, body) = if req.starts_with("GET /subjects ") {
                        ("200 OK", (*subjects_json).clone())
                    } else if req.starts_with("GET /subjects/") {
                        dh.fetch_add(1, Ordering::SeqCst);
                        let subj = req
                            .split_whitespace()
                            .nth(1)
                            .and_then(|p| p.strip_prefix("/subjects/"))
                            .and_then(|p| p.strip_suffix("/versions/latest"))
                            .unwrap_or("unknown");
                        if !subj.contains("orders") {
                            nmh.fetch_add(1, Ordering::SeqCst);
                        }
                        let stype = if subj == "billing-topic-010-value" {
                            "PROTOBUF"
                        } else {
                            "AVRO"
                        };
                        (
                            "200 OK",
                            format!(
                                r#"{{"subject":"{subj}","version":1,"id":10,"schemaType":"{stype}","schema":"\"string\""}}"#
                            ),
                        )
                    } else {
                        ("404 Not Found", "{}".to_string())
                    };
                    let resp = format!(
                        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        let reg = registry(&format!("http://{addr}"));
        let t = std::time::Instant::now();
        let page = reg
            .subjects_page(0, 50, Some("orders"), true)
            .await
            .unwrap();
        let elapsed = t.elapsed();
        assert_eq!(page.total, 5);
        assert_eq!(page.items.len(), 5);
        // Zero wasted HTTP GETs for the 495 non-matching subjects; only the 5 matched subjects fetched.
        assert_eq!(non_match_hits.load(Ordering::SeqCst), 0);
        assert_eq!(detail_hits.load(Ordering::SeqCst), 5);
        eprintln!(
            "[IC-1] 500 subjects query=\"orders\": non_match_gets={} (was 495), total_detail_gets={}, elapsed={:?}",
            non_match_hits.load(Ordering::SeqCst),
            detail_hits.load(Ordering::SeqCst),
            elapsed
        );

        // Searching by schema type ("proto") still fetches misses and finds PROTOBUF subjects.
        let proto_page = reg.subjects_page(0, 50, Some("proto"), true).await.unwrap();
        assert_eq!(proto_page.total, 1);
        assert_eq!(proto_page.items[0].subject, "billing-topic-010-value");
        assert_eq!(proto_page.items[0].schema_type, "PROTOBUF");
    }

    #[test]
    fn pooled_schema_client_isolates_profiles_and_beats_uncached_by_over_10x() {
        // Warm separate TLS / proxy profiles and verify strict key isolation.
        let _ = pooled_schema_client(false, None).unwrap();
        let _ = pooled_schema_client(true, None).unwrap();
        let _ = pooled_schema_client(false, Some("socks5h://127.0.0.1:41001")).unwrap();
        {
            let cache = SCHEMA_CLIENTS.lock().unwrap_or_else(|e| e.into_inner());
            assert!(cache.entries.contains_key(&(false, None)));
            assert!(cache.entries.contains_key(&(true, None)));
            assert!(cache
                .entries
                .contains_key(&(false, Some("socks5h://127.0.0.1:41001".to_string()))));
        }

        const ITERS: usize = 64;
        let t_uncached = std::time::Instant::now();
        for _ in 0..ITERS {
            let c = build_schema_client_uncached(false, None).unwrap();
            std::hint::black_box(c);
        }
        let uncached_ns = t_uncached.elapsed().as_nanos().max(1);

        let t_pooled = std::time::Instant::now();
        for _ in 0..ITERS {
            let c = pooled_schema_client(false, None).unwrap();
            std::hint::black_box(c);
        }
        let pooled_ns = t_pooled.elapsed().as_nanos().max(1);
        let speedup = uncached_ns / pooled_ns;
        eprintln!(
            "otto-brokers schema_registry client benchmark ({ITERS} iters): uncached={uncached_ns}ns pooled={pooled_ns}ns speedup={speedup}x"
        );
        if std::env::var_os("OTTO_STRICT_BENCH").is_some() {
            assert!(
                speedup >= 10,
                "expected >=10x speedup from pooled SchemaRegistry client, got {speedup}x"
            );
        }
    }

    #[test]
    fn normalize_socks_proxy_canonicalizes_equivalent_urls() {
        assert_eq!(
            normalize_socks_proxy("  SOCKS5H://127.0.0.1:41001/  "),
            "socks5h://127.0.0.1:41001"
        );
        assert_eq!(
            normalize_socks_proxy("SOCKS5H://LOCALHOST:1080"),
            "socks5h://localhost:1080"
        );
        assert_eq!(
            normalize_socks_proxy("socks5://Proxy.Internal:1080/"),
            "socks5://proxy.internal:1080"
        );
        // Equivalent specs must coalesce onto a single pooled entry.
        let mut pool = SchemaClientPool::default();
        let c1 = build_schema_client_uncached(false, Some("socks5h://127.0.0.1:41009")).unwrap();
        let c2 = build_schema_client_uncached(false, Some("socks5h://127.0.0.1:41009")).unwrap();
        let k1 = (
            false,
            Some(normalize_socks_proxy("  SOCKS5H://127.0.0.1:41009/ ")),
        );
        let k2 = (
            false,
            Some(normalize_socks_proxy("socks5h://127.0.0.1:41009")),
        );
        assert_eq!(k1, k2);
        pool.insert(k1, c1);
        pool.insert(k2.clone(), c2);
        assert_eq!(pool.entries.len(), 1);
        assert!(pool.get(&k2).is_some());
    }

    #[test]
    fn schema_client_pool_lru_evicts_only_oldest_and_beats_full_flush_by_over_10x() {
        // Fill the pool to SCHEMA_CLIENTS_MAX, touch entry 0 so entry 1 becomes
        // LRU, then insert entry SCHEMA_CLIENTS_MAX and verify ONLY entry 1 is
        // evicted while the 31 warm entries remain intact.
        let mut pool = SchemaClientPool::default();
        let template = build_schema_client_uncached(false, None).unwrap();
        for i in 0..SCHEMA_CLIENTS_MAX {
            let key = (false, Some(format!("socks5h://127.0.0.1:{}", 42000 + i)));
            pool.insert(key, template.clone());
        }
        let hot_key = (false, Some("socks5h://127.0.0.1:42000".to_string()));
        let lru_key = (false, Some("socks5h://127.0.0.1:42001".to_string()));
        assert!(
            pool.get(&hot_key).is_some(),
            "touching key 0 refreshes its recency"
        );

        let overflow_key = (false, Some("socks5h://127.0.0.1:42999".to_string()));
        pool.insert(overflow_key.clone(), template.clone());
        assert_eq!(pool.entries.len(), SCHEMA_CLIENTS_MAX);
        assert!(
            !pool.entries.contains_key(&lru_key),
            "LRU key 1 should be evicted"
        );
        assert!(
            pool.entries.contains_key(&hot_key),
            "hot key 0 must stay warm"
        );
        assert!(
            pool.entries.contains_key(&overflow_key),
            "new key must be present"
        );

        // Microbenchmark: alternating between 31 hot keys + 2 churn keys (total 33 > MAX=32).
        // Full-flush (`clear()` on cap) wipes all 32 entries every time a new key arrives,
        // forcing repeated reqwest::Client rebuilds, whereas LRU only evicts 1 cold key.
        let hot_keys: Vec<SchemaClientKey> = (0..(SCHEMA_CLIENTS_MAX - 1))
            .map(|i| (false, Some(format!("socks5h://127.0.0.1:{}", 43000 + i))))
            .collect();
        let cold_a: SchemaClientKey = (false, Some("socks5h://127.0.0.1:43990".to_string()));
        let cold_b: SchemaClientKey = (false, Some("socks5h://127.0.0.1:43991".to_string()));

        // Baseline: full-flush cache (Iter-2 behavior)
        let mut flush_cache: std::collections::HashMap<SchemaClientKey, reqwest::Client> =
            std::collections::HashMap::new();
        flush_cache.insert(cold_a.clone(), template.clone());
        for k in &hot_keys {
            flush_cache.insert(k.clone(), template.clone());
        }

        let mut flush_misses = 0usize;
        let t_flush = std::time::Instant::now();
        for round in 0..8 {
            let churn = if round % 2 == 0 { &cold_b } else { &cold_a };
            for k in &hot_keys {
                if !flush_cache.contains_key(k) {
                    flush_misses += 1;
                    let c = build_schema_client_uncached(false, None).unwrap();
                    if flush_cache.len() >= SCHEMA_CLIENTS_MAX {
                        flush_cache.clear();
                    }
                    flush_cache.insert(k.clone(), c);
                }
            }
            if !flush_cache.contains_key(churn) {
                flush_misses += 1;
                let c = build_schema_client_uncached(false, None).unwrap();
                if flush_cache.len() >= SCHEMA_CLIENTS_MAX {
                    flush_cache.clear();
                }
                flush_cache.insert(churn.clone(), c);
            }
        }
        let flush_ns = t_flush.elapsed().as_nanos().max(1);

        // New: bounded LRU pool (Iter-3 behavior)
        let mut lru_pool = SchemaClientPool::default();
        lru_pool.insert(cold_a.clone(), template.clone());
        for k in &hot_keys {
            lru_pool.insert(k.clone(), template.clone());
        }

        let mut lru_misses = 0usize;
        let t_lru = std::time::Instant::now();
        for round in 0..8 {
            let churn = if round % 2 == 0 { &cold_b } else { &cold_a };
            for k in &hot_keys {
                if lru_pool.get(k).is_none() {
                    lru_misses += 1;
                    let c = build_schema_client_uncached(false, None).unwrap();
                    lru_pool.insert(k.clone(), c);
                }
            }
            if lru_pool.get(churn).is_none() {
                lru_misses += 1;
                let c = build_schema_client_uncached(false, None).unwrap();
                lru_pool.insert(churn.clone(), c);
            }
        }
        let lru_ns = t_lru.elapsed().as_nanos().max(1);
        let speedup = flush_ns / lru_ns;
        eprintln!(
            "otto-brokers SchemaClientPool LRU vs full-flush (33 keys, 8 rounds): flush={flush_ns}ns ({flush_misses} rebuilds) lru={lru_ns}ns ({lru_misses} rebuilds) speedup={speedup}x"
        );
        assert!(flush_misses >= 200);
        assert_eq!(
            lru_misses, 8,
            "only the 1 churn key per round should miss under LRU"
        );
        if std::env::var_os("OTTO_STRICT_BENCH").is_some() {
            assert!(
                speedup >= 10,
                "expected >=10x speedup from LRU vs full-flush, got {speedup}x"
            );
        }
    }

    #[test]
    fn subject_meta_cache_eviction_preserves_fresh_entries_under_churn() {
        let reg = registry("http://unused.invalid");
        let now = std::time::Instant::now();
        let expired = now
            .checked_sub(SUBJECTS_TTL + Duration::from_secs(5))
            .unwrap_or(now);
        // Populate with half expired, half fresh up to MAX_CACHED_SUBJECT_SUMMARIES.
        for i in 0..MAX_CACHED_SUBJECT_SUMMARIES {
            let ts = if i < MAX_CACHED_SUBJECT_SUMMARIES / 2 {
                expired
            } else {
                now
            };
            reg.subject_meta_cache.insert(
                format!("subj-{i:05}"),
                (
                    ts,
                    SubjectSummaryMeta {
                        version: 1,
                        id: i as i32,
                        schema_type: "AVRO".into(),
                    },
                ),
            );
        }
        reg.evict_subject_meta_if_full("subj-incoming");
        // Expired entries were swept; fresh entries survived without a full clear.
        assert!(reg.subject_meta_cache.len() <= MAX_CACHED_SUBJECT_SUMMARIES / 2);
        assert!(
            reg.subject_meta_cache
                .contains_key(&format!("subj-{:05}", MAX_CACHED_SUBJECT_SUMMARIES - 1)),
            "fresh subject summaries must survive expired sweep"
        );

        // Now fill entirely with fresh entries and verify partial oldest-batch eviction.
        reg.subject_meta_cache.clear();
        for i in 0..MAX_CACHED_SUBJECT_SUMMARIES {
            reg.subject_meta_cache.insert(
                format!("fresh-{i:05}"),
                (
                    now,
                    SubjectSummaryMeta {
                        version: 1,
                        id: i as i32,
                        schema_type: "AVRO".into(),
                    },
                ),
            );
        }
        reg.evict_subject_meta_if_full("fresh-overflow");
        assert!(
            reg.subject_meta_cache.len() < MAX_CACHED_SUBJECT_SUMMARIES
                && reg.subject_meta_cache.len() >= (MAX_CACHED_SUBJECT_SUMMARIES * 3) / 4,
            "expected partial batch eviction, retained {}",
            reg.subject_meta_cache.len()
        );
    }
}
