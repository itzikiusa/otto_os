//! Cluster metrics: derived throughput (sampled from watermark deltas) and
//! per-broker CPU/RAM scraped from an optional Prometheus exposition endpoint
//! (Redpanda `:9644`, or a JMX exporter in front of Apache Kafka).

use crate::types::{BrokerResourceMetrics, ClusterMetrics, NamedMetric, ThroughputPoint};
use chrono::Utc;
use otto_core::{Error, Result};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::time::Duration;

const MAX_POINTS: usize = 120;
/// Minimum interval between full watermark sweeps. The UI polls every 4 s;
/// sweeps are expensive over a tunnel, so we reuse the last value within this
/// window. The sweep runs on the FIRST call and then every WATERMARK_TTL_MS —
/// stretched to `SWEEP_TTL_FACTOR ×` the last sweep's duration when sweeps are
/// slow (big cluster / tunnel), so the brokers are never swept back-to-back.
const WATERMARK_TTL_MS: i64 = 8_000;
const SWEEP_TTL_FACTOR: i64 = 3;
/// Minimum interval between Prometheus scrapes per cluster. Shared across all
/// concurrent Overview readers so multiple windows don't multiply 8 MiB scrapes.
const PROM_TTL: Duration = Duration::from_millis(3_500);

/// Pre-parsed and pre-aggregated Prometheus sample ready to fold into
/// [`ClusterMetricState`] without parsing inside its mutex.
#[derive(Debug, Default)]
pub struct AggregatedPrometheus {
    instances: BTreeMap<String, ()>,
    cpu_counter: HashMap<String, f64>,
    mem_used: HashMap<String, f64>,
    mem_free: HashMap<String, f64>,
    mem_total: HashMap<String, f64>,
    extra: HashMap<String, Vec<NamedMetric>>,
}

/// Parse curated Prometheus lines and aggregate per broker instance. Runs
/// purely on `&str` with no locks so callers can run it on a blocking worker.
pub fn aggregate_prometheus(text: &str) -> AggregatedPrometheus {
    let samples = parse_prometheus_curated(text);
    let mut agg = AggregatedPrometheus::default();
    for s in &samples {
        let inst = instance_of(s);
        agg.instances.insert(inst.clone(), ());
        if matches_any(&s.name, CPU_COUNTERS) {
            *agg.cpu_counter.entry(inst).or_default() += s.value;
        } else if matches_any(&s.name, MEM_USED) {
            *agg.mem_used.entry(inst).or_default() += s.value;
        } else if matches_any(&s.name, MEM_FREE) {
            *agg.mem_free.entry(inst).or_default() += s.value;
        } else if matches_any(&s.name, MEM_TOTAL) {
            let e = agg.mem_total.entry(inst).or_default();
            *e = e.max(s.value);
        }
    }
    for s in &samples {
        if matches_any(&s.name, EXTRA_GAUGES) {
            let inst = instance_of(s);
            agg.extra.entry(inst).or_default().push(NamedMetric {
                name: s.name.clone(),
                value: s.value,
            });
        }
    }
    agg
}

/// One parsed Prometheus line: `name{labels} value`.
#[derive(Debug, Clone)]
pub struct Sample {
    pub name: String,
    pub labels: BTreeMap<String, String>,
    pub value: f64,
}

/// Counter metric names (seconds) we treat as CPU; we rate them between scrapes.
const CPU_COUNTERS: &[&str] = &[
    "redpanda_cpu_busy_seconds_total",
    "process_cpu_seconds_total",
    "kafka_cpu_seconds_total",
];
/// Gauge metric names treated as "memory used".
const MEM_USED: &[&str] = &[
    "redpanda_memory_allocated_memory",
    "jvm_memory_bytes_used",
    "process_resident_memory_bytes",
];
/// Gauge metric names treated as "memory available" (free).
const MEM_FREE: &[&str] = &["redpanda_memory_available_memory"];
/// Gauge metric names treated as "memory total/limit".
const MEM_TOTAL: &[&str] = &["jvm_memory_bytes_max", "machine_memory_bytes"];

/// Extra display gauges extracted alongside CPU/memory metrics.
const EXTRA_GAUGES: &[&str] = &[
    "redpanda_kafka_partitions",
    "redpanda_storage_disk_free_bytes",
    "redpanda_storage_disk_total_bytes",
    "kafka_server_replicamanager_partitioncount",
    "kafka_producer_compression_rate_avg",
    "kafka_producer_producer_metrics_compression_rate_avg",
];

fn is_curated_metric(name: &str) -> bool {
    matches_any(name, CPU_COUNTERS)
        || matches_any(name, MEM_USED)
        || matches_any(name, MEM_FREE)
        || matches_any(name, MEM_TOTAL)
        || matches_any(name, EXTRA_GAUGES)
}

/// Extract the bare metric name slice before `{` or whitespace without allocating.
fn metric_name_prefix(line: &str) -> &str {
    let end = line
        .find(|c: char| c == '{' || c.is_whitespace())
        .unwrap_or(line.len());
    line[..end].trim()
}

/// Parse a Prometheus text-exposition document into samples (comments skipped).
pub fn parse_prometheus(text: &str) -> Vec<Sample> {
    parse_prometheus_with_filter(text, |_| true)
}

/// Parse only the curated metrics we aggregate — pre-filters by raw metric
/// name BEFORE allocating any `String` or parsing any `{labels}` (cuts >99%
/// of allocations on full Redpanda/Kafka Prometheus scrapes).
fn parse_prometheus_curated(text: &str) -> Vec<Sample> {
    parse_prometheus_with_filter(text, is_curated_metric)
}

fn parse_prometheus_with_filter(text: &str, keep: impl Fn(&str) -> bool) -> Vec<Sample> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if !keep(metric_name_prefix(line)) {
            continue;
        }
        let Some((head, rest)) = split_metric(line) else {
            continue;
        };
        // value is the first whitespace-delimited token of `rest` (ignore an
        // optional trailing timestamp).
        let Some(tok) = rest.split_whitespace().next() else {
            continue;
        };
        let value = match tok.parse::<f64>() {
            Ok(v) if v.is_finite() => v,
            _ => continue,
        };
        let (name, labels) = head;
        out.push(Sample {
            name,
            labels,
            value,
        });
    }
    out
}

/// A metric name plus its parsed labels.
type MetricHead = (String, BTreeMap<String, String>);

/// Find the byte index of the closing `}` of a Prometheus label list,
/// ignoring `}` inside double-quoted label values (handling `\"` / `\\`).
fn find_labels_close(s: &str) -> Option<usize> {
    let mut in_quotes = false;
    let mut escaped = false;
    for (idx, b) in s.bytes().enumerate() {
        if in_quotes {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_quotes = false;
            }
        } else if b == b'"' {
            in_quotes = true;
        } else if b == b'}' {
            return Some(idx);
        }
    }
    None
}

/// Split `name{labels}` (or bare `name`) from the value portion.
/// Returns `((name, labels), value_str)`.
fn split_metric(line: &str) -> Option<(MetricHead, &str)> {
    if let Some(open) = line.find('{') {
        let name = line[..open].trim().to_string();
        let close = find_labels_close(&line[open + 1..])? + open + 1;
        let labels = parse_labels(&line[open + 1..close]);
        let rest = line[close + 1..].trim();
        Some(((name, labels), rest))
    } else {
        let mut it = line.splitn(2, char::is_whitespace);
        let name = it.next()?.to_string();
        let rest = it.next()?.trim();
        Some(((name, BTreeMap::new()), rest))
    }
}

fn parse_labels(s: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    let b = s.as_bytes();
    let mut i = 0usize;
    while i < b.len() {
        while i < b.len() {
            let Some(ch) = s[i..].chars().next() else {
                break;
            };
            if ch.is_whitespace() || ch == ',' {
                i += ch.len_utf8();
            } else {
                break;
            }
        }
        if i >= b.len() {
            break;
        }
        let k_start = i;
        while i < b.len() && b[i] != b'=' && b[i] != b',' {
            i += 1;
        }
        if i >= b.len() || b[i] != b'=' {
            break;
        }
        let key = s[k_start..i].trim();
        i += 1; // '='
        while i < b.len() {
            let Some(ch) = s[i..].chars().next() else {
                break;
            };
            if ch.is_whitespace() {
                i += ch.len_utf8();
            } else {
                break;
            }
        }
        if i >= b.len() || b[i] != b'"' {
            break;
        }
        i += 1; // opening '"'
        let v_start = i;
        let mut unescaped: Option<String> = None;
        while i < b.len() {
            match b[i] {
                b'\\' => {
                    let buf = unescaped.get_or_insert_with(|| String::from(&s[v_start..i]));
                    i += 1;
                    if i >= b.len() {
                        break;
                    }
                    if b[i] == b'n' {
                        buf.push('\n');
                        i += 1;
                    } else if let Some(ch) = s[i..].chars().next() {
                        buf.push(ch);
                        i += ch.len_utf8();
                    } else {
                        break;
                    }
                }
                b'"' => {
                    break;
                }
                _ => {
                    if let Some(buf) = unescaped.as_mut() {
                        let Some(ch) = s[i..].chars().next() else {
                            break;
                        };
                        buf.push(ch);
                        i += ch.len_utf8();
                    } else {
                        i += 1;
                    }
                }
            }
        }
        let val = unescaped.unwrap_or_else(|| s[v_start..i].to_owned());
        if i < b.len() && b[i] == b'"' {
            i += 1;
        }
        if !key.is_empty() {
            map.insert(key.to_owned(), val);
        }
    }
    map
}

fn matches_any(name: &str, set: &[&str]) -> bool {
    set.contains(&name)
}

fn instance_of(s: &Sample) -> String {
    for key in ["instance", "node", "pod", "node_id"] {
        if let Some(v) = s.labels.get(key) {
            return v.clone();
        }
    }
    "broker".to_string()
}

/// Rolling per-cluster metric state. Throughput is sampled on demand (the UI
/// polls `/metrics`); CPU counters are rated between consecutive scrapes. The
/// watermark sweep total is cached for `WATERMARK_TTL_MS` so a 4 s UI poll
/// doesn't issue a full per-partition scan on every request.
#[derive(Default)]
pub struct ClusterMetricState {
    throughput: VecDeque<ThroughputPoint>,
    last_total: Option<(i64, i64)>,
    /// Cached watermark total (ts_ms, total) from the last sweep.
    cached_watermark: Option<(i64, i64)>,
    /// Wall time the last sweep took (drives the adaptive TTL).
    last_sweep_ms: i64,
    /// instance → (ts_ms, summed cpu-seconds counter) from the previous scrape.
    last_cpu: HashMap<String, (i64, f64)>,
    /// topic → (ts_ms, high-watermark message count) from the previous
    /// `topics/stats` call, used to derive a per-topic msg/s production rate.
    topic_watermarks: HashMap<String, (i64, i64)>,
    /// Last Prometheus scrape time and aggregated result (shared across readers).
    last_prom_at: Option<std::time::Instant>,
    cached_prom_brokers: Option<(bool, Vec<BrokerResourceMetrics>)>,
}

impl ClusterMetricState {
    /// Check if a new watermark sweep is due (first call or older than TTL).
    pub fn needs_sweep(&self) -> bool {
        match self.cached_watermark {
            None => true,
            Some((ts, _)) => chrono::Utc::now().timestamp_millis() - ts >= self.next_sweep_ms(),
        }
    }

    /// Adaptive TTL: `max(WATERMARK_TTL_MS, SWEEP_TTL_FACTOR × last sweep)`.
    pub fn sweep_ttl_ms(&self) -> i64 {
        WATERMARK_TTL_MS.max(self.last_sweep_ms.saturating_mul(SWEEP_TTL_FACTOR))
    }

    /// While only the baseline sample exists there is no rate to show, so the
    /// second sweep comes after the base TTL, not `3 ×` a slow first sweep
    /// (the Overview read "measuring" for up to a minute on a tunnelled cluster).
    fn next_sweep_ms(&self) -> i64 {
        if self.throughput.is_empty() {
            WATERMARK_TTL_MS
        } else {
            self.sweep_ttl_ms()
        }
    }

    /// Store a freshly-fetched watermark total and return it.
    pub fn store_watermark(&mut self, total: i64) -> i64 {
        self.cached_watermark = Some((chrono::Utc::now().timestamp_millis(), total));
        total
    }

    /// [`Self::store_watermark`] plus the sweep's wall time (adaptive TTL).
    pub fn store_sweep(&mut self, total: i64, took: Duration) -> i64 {
        self.last_sweep_ms = took.as_millis().min(i64::MAX as u128) as i64;
        self.store_watermark(total)
    }

    /// Return the cached total without fetching.
    pub fn cached_total(&self) -> Option<i64> {
        self.cached_watermark.map(|(_, t)| t)
    }

    /// True if no Prometheus sample has been cached yet or `PROM_TTL` has elapsed.
    pub fn needs_prom_scrape(&self) -> bool {
        match self.last_prom_at {
            None => true,
            Some(at) => at.elapsed() >= PROM_TTL,
        }
    }

    /// True once at least one Prometheus scrape attempt has completed.
    pub fn has_prom_sample(&self) -> bool {
        self.last_prom_at.is_some()
    }

    /// Store a pre-parsed Prometheus sample (parsed outside the mutex).
    pub fn store_prom_sample(&mut self, agg: Option<AggregatedPrometheus>) {
        let now_ms = Utc::now().timestamp_millis();
        self.last_prom_at = Some(std::time::Instant::now());
        self.cached_prom_brokers = Some(match agg {
            Some(a) => (true, self.apply_aggregated_prometheus(now_ms, a)),
            None => (false, Vec::new()),
        });
    }

    /// Assemble the metrics response from the cached watermark sweep AND the
    /// shared cached Prometheus sample (no parsing under the lock).
    pub fn build_cached_shared(&mut self) -> ClusterMetrics {
        let now = Utc::now();
        let (total_messages, rate) = self.cached_throughput();
        let (brokers, prometheus_available) = match &self.cached_prom_brokers {
            Some((avail, b)) => (b.clone(), *avail),
            None => (Vec::new(), false),
        };
        ClusterMetrics {
            throughput: self.throughput.iter().cloned().collect(),
            messages_per_sec: rate,
            total_messages,
            brokers,
            prometheus_available,
            sampled_at: now,
        }
    }

    /// Record the current high-watermark `count` for topic `name` and return its
    /// production rate (msg/s) vs the previous sample, if one exists. Returns
    /// `None` on the first sample (baseline established), on a count error
    /// (`count < 0`), or when called again within 500 ms (too soon to measure —
    /// the baseline is kept). The rate is clamped to ≥ 0 since high watermarks
    /// are monotonic (a decrease means the topic was recreated, not negative
    /// throughput).
    pub fn topic_rate(&mut self, name: &str, count: i64) -> Option<f64> {
        if count < 0 {
            return None;
        }
        let now = chrono::Utc::now().timestamp_millis();
        match self.topic_watermarks.get(name).copied() {
            Some((prev_ts, prev_count)) if now - prev_ts >= 500 => {
                let dt = (now - prev_ts) as f64 / 1000.0;
                let rate = ((count - prev_count).max(0) as f64 / dt).max(0.0);
                self.topic_watermarks.insert(name.to_string(), (now, count));
                Some(rate)
            }
            // Too soon since the last sample — keep the baseline, no rate yet.
            Some(_) => None,
            // First sample for this topic — establish the baseline.
            None => {
                self.topic_watermarks.insert(name.to_string(), (now, count));
                None
            }
        }
    }
}

/// msg/s between two `(ts_ms, total)` samples; `None` without a usable
/// previous sample (none yet, or not older than `cur`). Clamped at 0: totals
/// shrink only when a topic is deleted, which is not negative throughput.
pub fn throughput_rate(prev: Option<(i64, i64)>, cur: (i64, i64)) -> Option<f64> {
    let (prev_ts, prev_total) = prev?;
    if cur.0 <= prev_ts {
        return None;
    }
    let dt = (cur.0 - prev_ts) as f64 / 1000.0;
    Some(((cur.1 - prev_total) as f64 / dt).max(0.0))
}

impl ClusterMetricState {
    /// Record the current cluster-wide message total and return msg/s. The
    /// first sample is only a baseline: no rate (`None`, shown as "measuring"),
    /// and no sparkline point — it used to read as a hard `0/s`.
    fn record_throughput(&mut self, now_ms: i64, total: i64) -> Option<f64> {
        let prev = self.last_total.replace((now_ms, total));
        let rate = throughput_rate(prev, (now_ms, total))?;
        self.throughput.push_back(ThroughputPoint {
            ts_ms: now_ms,
            total_messages: total,
            messages_per_sec: rate,
        });
        while self.throughput.len() > MAX_POINTS {
            self.throughput.pop_front();
        }
        Some(rate)
    }

    fn cached_throughput(&mut self) -> (Option<i64>, Option<f64>) {
        match self.cached_watermark {
            Some((ts, total)) if self.last_total.map(|(t, _)| t) != Some(ts) => {
                (Some(total), self.record_throughput(ts, total))
            }
            Some((_, total)) => (
                Some(total),
                self.throughput.back().map(|p| p.messages_per_sec),
            ),
            // No sweep has landed yet: unknown, never a measured 0.
            None => (None, None),
        }
    }

    /// Assemble the metrics response from the CACHED sweep total. A throughput
    /// point is recorded only when the sweep is new (timestamped at the sweep,
    /// not the request), so polls served from the cache between sweeps don't
    /// append flat `0 msg/s` points to the sparkline.
    pub fn build_cached(&mut self, prometheus: Option<&str>) -> ClusterMetrics {
        let now = Utc::now();
        let now_ms = now.timestamp_millis();
        let (total_messages, rate) = self.cached_throughput();
        self.assemble(now, now_ms, total_messages, rate, prometheus)
    }

    /// Assemble the metrics response, folding in an optional Prometheus scrape.
    pub fn build(&mut self, total_messages: i64, prometheus: Option<&str>) -> ClusterMetrics {
        let now = Utc::now();
        let now_ms = now.timestamp_millis();
        let rate = self.record_throughput(now_ms, total_messages);
        self.assemble(now, now_ms, Some(total_messages), rate, prometheus)
    }

    fn assemble(
        &mut self,
        now: chrono::DateTime<Utc>,
        now_ms: i64,
        total_messages: Option<i64>,
        rate: Option<f64>,
        prometheus: Option<&str>,
    ) -> ClusterMetrics {
        let (brokers, prometheus_available) = match prometheus {
            Some(text) => (self.brokers_from_prometheus(now_ms, text), true),
            None => (Vec::new(), false),
        };

        ClusterMetrics {
            throughput: self.throughput.iter().cloned().collect(),
            messages_per_sec: rate,
            total_messages,
            brokers,
            prometheus_available,
            sampled_at: now,
        }
    }

    fn brokers_from_prometheus(&mut self, now_ms: i64, text: &str) -> Vec<BrokerResourceMetrics> {
        let agg = aggregate_prometheus(text);
        self.apply_aggregated_prometheus(now_ms, agg)
    }

    fn apply_aggregated_prometheus(
        &mut self,
        now_ms: i64,
        mut agg: AggregatedPrometheus,
    ) -> Vec<BrokerResourceMetrics> {
        let mut out = Vec::new();
        for (inst, _) in agg.instances {
            // CPU percent from the counter delta since the last scrape.
            let cpu_percent = agg.cpu_counter.get(&inst).and_then(|&now_val| {
                let prev = self.last_cpu.insert(inst.clone(), (now_ms, now_val));
                match prev {
                    Some((prev_ts, prev_val)) if now_ms > prev_ts => {
                        let dt = (now_ms - prev_ts) as f64 / 1000.0;
                        Some(((now_val - prev_val) / dt * 100.0).clamp(0.0, 100_000.0))
                    }
                    _ => None,
                }
            });
            let used = agg.mem_used.get(&inst).copied();
            let total = agg.mem_total.get(&inst).copied().or_else(|| {
                match (used, agg.mem_free.get(&inst).copied()) {
                    (Some(u), Some(f)) => Some(u + f),
                    _ => None,
                }
            });
            out.push(BrokerResourceMetrics {
                instance: inst.clone(),
                cpu_percent,
                memory_used_bytes: used,
                memory_total_bytes: total,
                extra: agg.extra.remove(&inst).unwrap_or_default(),
            });
        }
        out
    }
}

/// Maximum Prometheus exposition payload buffered in daemon RAM (8 MiB).
const MAX_METRICS_BODY_BYTES: usize = 8 * 1024 * 1024;

/// Scrape a Prometheus exposition endpoint, returning the raw text. When
/// `socks_proxy` is set the request rides an SSH SOCKS tunnel (the metrics
/// endpoint is private, behind the user's bastion).
pub async fn scrape(url: &str, skip_tls_verify: bool, socks_proxy: Option<&str>) -> Result<String> {
    // SSRF guard (audit S1): the metrics URL is a user-supplied cluster-profile
    // field. Resolve + classify the host before connecting, and re-validate every
    // redirect hop, so it can't reach loopback / RFC1918 / link-local
    // (169.254.169.254 cloud-metadata) / CGNAT addresses. When tunnelled,
    // private targets behind the bastion are intentional, but cloud metadata
    // endpoints (169.254.169.254 / fd00:ec2::254) are still refused up front
    // and on redirect hops.
    if socks_proxy.is_some() {
        otto_netguard::precheck_url_tunnelled(url)
            .map_err(|m| Error::Forbidden(format!("metrics endpoint blocked: {m}")))?;
    } else {
        otto_netguard::check_url(url)
            .await
            .map_err(|m| Error::Forbidden(format!("metrics endpoint blocked: {m}")))?;
    }
    let client = scrape_client(skip_tls_verify, socks_proxy)?;
    let resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| Error::Upstream(format!("metrics endpoint: {e}")))?;
    if !resp.status().is_success() {
        return Err(Error::Upstream(format!(
            "metrics endpoint returned {}",
            resp.status()
        )));
    }
    read_capped_body(resp, MAX_METRICS_BODY_BYTES).await
}

async fn read_capped_body(mut resp: reqwest::Response, max_bytes: usize) -> Result<String> {
    if let Some(len) = resp.content_length() {
        if len as usize > max_bytes {
            return Err(Error::Upstream(format!(
                "metrics endpoint response exceeded {max_bytes} bytes"
            )));
        }
    }
    let mut buf = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| Error::Upstream(format!("metrics endpoint: {e}")))?
    {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(Error::Upstream(format!(
                "metrics endpoint response exceeded {max_bytes} bytes"
            )));
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

/// Built scrape clients keyed by `(skip_tls_verify, socks_proxy)`. The Overview
/// polls every 4 s; a fresh `reqwest::Client` per scrape meant a new connection
/// pool (TCP + TLS handshake, through the SOCKS tunnel when there is one) every
/// time. A tunnel's SOCKS URL is unique per cluster, so tunnelled clusters get
/// their own client; direct ones share by TLS policy. The scraped TEXT is not
/// cached: CPU rates are derived from successive counter samples timestamped
/// at request time, so a replayed scrape would read as 0 % CPU.
static SCRAPE_CLIENTS: std::sync::LazyLock<std::sync::Mutex<HashMap<ScrapeKey, reqwest::Client>>> =
    std::sync::LazyLock::new(Default::default);

/// `(skip_tls_verify, socks_proxy)` — everything a scrape client is built from.
type ScrapeKey = (bool, Option<String>);

/// Bound on [`SCRAPE_CLIENTS`]: tunnels come and go (new SOCKS port per
/// reconnect), so drop the lot rather than grow forever.
const SCRAPE_CLIENTS_MAX: usize = 32;

fn scrape_client(skip_tls_verify: bool, socks_proxy: Option<&str>) -> Result<reqwest::Client> {
    let key = (skip_tls_verify, socks_proxy.map(str::to_string));
    if let Some(c) = SCRAPE_CLIENTS
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .get(&key)
    {
        return Ok(c.clone());
    }
    // Direct scrapes also get the guarded resolver (the address dialled is the
    // one vetted above — no DNS rebinding); tunnelled ones resolve at the far
    // end and refuse cloud-metadata redirects via `tunnelled_redirect_policy`.
    let base_builder = if socks_proxy.is_some() {
        reqwest::Client::builder().redirect(otto_netguard::tunnelled_redirect_policy())
    } else {
        otto_netguard::guarded_client_builder()
    };
    let mut builder = base_builder
        .danger_accept_invalid_certs(skip_tls_verify)
        .timeout(Duration::from_secs(8));
    if let Some(proxy) = socks_proxy {
        builder = builder.proxy(
            reqwest::Proxy::all(proxy)
                .map_err(|e| Error::Internal(format!("metrics socks proxy: {e}")))?,
        );
    }
    let client = builder
        .build()
        .map_err(|e| Error::Internal(format!("metrics client: {e}")))?;
    let mut cache = SCRAPE_CLIENTS.lock().unwrap_or_else(|p| p.into_inner());
    if cache.len() >= SCRAPE_CLIENTS_MAX && !cache.contains_key(&key) {
        if let Some(victim) = cache.keys().next().cloned() {
            cache.remove(&victim);
        }
    }
    Ok(cache.entry(key).or_insert(client).clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrape_client_is_reused_per_tls_and_proxy() {
        scrape_client(false, Some("socks5h://127.0.0.1:40001")).unwrap();
        let key = (false, Some("socks5h://127.0.0.1:40001".to_string()));
        let before = SCRAPE_CLIENTS.lock().unwrap().len();
        assert!(SCRAPE_CLIENTS.lock().unwrap().contains_key(&key));
        // Same TLS policy + tunnel → served from the cache, no new entry.
        scrape_client(false, Some("socks5h://127.0.0.1:40001")).unwrap();
        assert!(SCRAPE_CLIENTS.lock().unwrap().len() <= before);
        scrape_client(true, Some("socks5h://127.0.0.1:40002")).unwrap();
        let cache = SCRAPE_CLIENTS.lock().unwrap();
        assert!(cache.contains_key(&(true, Some("socks5h://127.0.0.1:40002".to_string()))));
        assert!(cache.len() <= SCRAPE_CLIENTS_MAX);
    }

    #[test]
    fn parse_basic_exposition() {
        let text = "# HELP x\n# TYPE x counter\n\
                    redpanda_memory_allocated_memory{shard=\"0\"} 1048576\n\
                    redpanda_memory_allocated_memory{shard=\"1\"} 2097152\n\
                    redpanda_memory_available_memory{shard=\"0\"} 1000\n\
                    redpanda_cpu_busy_seconds_total{shard=\"0\"} 5.0\n\
                    redpanda_cpu_busy_seconds_total{shard=\"1\"} 3.0\n";
        let samples = parse_prometheus(text);
        assert_eq!(samples.len(), 5);
        let mem: f64 = samples
            .iter()
            .filter(|s| s.name == "redpanda_memory_allocated_memory")
            .map(|s| s.value)
            .sum();
        assert_eq!(mem, 3_145_728.0);
    }

    #[test]
    fn exporter_batch_compression_survives_the_gauge_filter() {
        for name in [
            "kafka_producer_compression_rate_avg",
            "kafka_producer_producer_metrics_compression_rate_avg",
        ] {
            let text = format!("{name} 0.4\n");
            let metrics = ClusterMetricState::default().build(10, Some(&text));
            let gauge = &metrics.brokers[0].extra[0];
            assert_eq!(gauge.name, name);
            assert_eq!(gauge.value, 0.4);
        }
    }

    #[test]
    fn build_metrics_and_cpu_rate() {
        let mut st = ClusterMetricState::default();
        // First build: no prior scrape → no cpu rate yet, mem summed.
        let text = "redpanda_cpu_busy_seconds_total{shard=\"0\"} 0\n\
                    redpanda_memory_allocated_memory{shard=\"0\"} 1000\n\
                    redpanda_memory_available_memory{shard=\"0\"} 3000\n";
        let m = st.build(0, Some(text));
        assert!(m.prometheus_available);
        assert_eq!(m.brokers.len(), 1);
        assert_eq!(m.brokers[0].memory_used_bytes, Some(1000.0));
        assert_eq!(m.brokers[0].memory_total_bytes, Some(4000.0));
        assert!(m.brokers[0].cpu_percent.is_none());

        // Manually advance the prior-scrape timestamp by 1s and add 0.5 cpu-sec
        // → 50% utilization.
        st.last_cpu
            .insert("broker".into(), (st.last_total.unwrap().0 - 1000, 0.0));
        let text2 = "redpanda_cpu_busy_seconds_total{shard=\"0\"} 0.5\n";
        let m2 = st.build(100, Some(text2));
        assert!(m2.brokers[0].cpu_percent.unwrap() > 49.0);
    }

    #[test]
    fn adaptive_ttl_and_cached_build() {
        let mut st = ClusterMetricState::default();
        assert!(st.needs_sweep());
        assert_eq!(st.sweep_ttl_ms(), WATERMARK_TTL_MS);
        st.store_sweep(1_000, Duration::from_secs(20));
        assert_eq!(st.sweep_ttl_ms(), 60_000);
        assert!(!st.needs_sweep());
        // The first sweep is only a baseline: total known, rate unknown, no
        // sparkline point — and the second sweep is due after the BASE TTL.
        let m = st.build_cached(None);
        assert_eq!(m.total_messages, Some(1_000));
        assert_eq!(m.messages_per_sec, None);
        assert!(m.throughput.is_empty());
        assert_eq!(st.next_sweep_ms(), WATERMARK_TTL_MS);
        // A second sweep 1 s later yields a rate and one point; re-serving the
        // same sweep doesn't append a flat point.
        st.cached_watermark = Some((st.last_total.unwrap().0 + 1000, 1_050));
        let m = st.build_cached(None);
        assert_eq!(m.throughput.len(), 1);
        assert!((m.messages_per_sec.unwrap() - 50.0).abs() < 0.01);
        let m = st.build_cached(None);
        assert_eq!(m.throughput.len(), 1);
        assert!((m.messages_per_sec.unwrap() - 50.0).abs() < 0.01);
        assert_eq!(st.next_sweep_ms(), 60_000);
    }

    #[test]
    fn no_sweep_yet_is_unknown_not_zero() {
        let mut st = ClusterMetricState::default();
        let m = st.build_cached(None);
        assert_eq!((m.total_messages, m.messages_per_sec), (None, None));
        assert!(m.throughput.is_empty());
        assert_eq!(throughput_rate(None, (1_000, 5)), None);
        assert_eq!(throughput_rate(Some((1_000, 5)), (1_000, 9)), None);
        assert_eq!(throughput_rate(Some((0, 10)), (2_000, 4)), Some(0.0));
        assert_eq!(throughput_rate(Some((0, 0)), (2_000, 100)), Some(50.0));
    }

    #[test]
    fn throughput_rate_after_two_builds() {
        let mut st = ClusterMetricState::default();
        let _ = st.build(0, None);
        // Force a 1s gap.
        st.last_total = Some((st.last_total.unwrap().0 - 1000, 0));
        let m = st.build(100, None);
        assert!(!m.prometheus_available);
        let rate = m.messages_per_sec.unwrap();
        assert!(rate > 99.0 && rate < 101.0);
    }

    #[tokio::test]
    async fn tunnelled_scrape_blocks_cloud_metadata() {
        let err = scrape(
            "http://169.254.169.254/latest/meta-data/",
            false,
            Some("socks5h://127.0.0.1:1080"),
        )
        .await
        .unwrap_err();
        assert!(matches!(err, Error::Forbidden(_)), "got {err:?}");
    }

    #[tokio::test]
    async fn read_capped_body_rejects_oversized_response() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut sock, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = sock.read(&mut buf).await;
            let body = "a".repeat(256);
            let resp = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        });
        let resp = reqwest::Client::new()
            .get(format!("http://{addr}/metrics"))
            .send()
            .await
            .unwrap();
        let err = read_capped_body(resp, 64).await.unwrap_err();
        assert!(matches!(err, Error::Upstream(ref m) if m.contains("exceeded 64 bytes")));
    }

    #[test]
    fn prometheus_parser_skips_all_non_finite_and_handles_quoted_braces() {
        let body = "\
broker_metric{instance=\"b1\",desc=\"a{b}c\",quote=\"x\\\",y=\\\"z\"} 12.5\n\
broker_metric{instance=\"b2\"} nan\n\
broker_metric{instance=\"b3\"} inf\n\
broker_metric{instance=\"b4\"} -inf\n\
broker_metric{instance=\"b5\"} 1e500\n";
        let samples = parse_prometheus_with_filter(body, |_| true);
        assert_eq!(samples.len(), 1);
        assert_eq!(samples[0].value, 12.5);
        assert_eq!(samples[0].labels["instance"], "b1");
        assert_eq!(samples[0].labels["desc"], "a{b}c");
        assert_eq!(samples[0].labels["quote"], "x\",y=\"z");
    }

    #[test]
    fn parse_labels_survives_unterminated_escapes_and_multibyte_utf8() {
        let m = parse_labels("k=\"中文🔥\\\",b=\"trailing\\");
        assert_eq!(m.get("k").map(String::as_str), Some("中文🔥\",b="));
        let empty = parse_labels("   ,,,  ");
        assert!(empty.is_empty());
    }
}
