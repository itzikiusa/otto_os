use std::collections::{BTreeMap, HashMap, HashSet};
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::time::{Duration, Instant};

use chrono::{Duration as ChronoDuration, Utc};
use otto_core::{Error, Result};
use reqwest::{redirect::Policy, Client, StatusCode};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::edge::{EdgeAuditInput, EdgeAuditOutput, EdgePostureProvider};
use crate::governor::cancelled;
use crate::report::text;
use crate::{
    Check, EdgeProviderDescriptor, EdgeProviderKind, EngineNote, EngineRun, EngineVersion, Finding,
    FindingRelevance, ScanMetrics, ScanMode, Severity,
};

pub const CLOUDFLARE_API_BASE: &str = "https://api.cloudflare.com/client/v4";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
const IP_BURST_THRESHOLD: usize = 50;
const SENSITIVE_PROBE_THRESHOLD: usize = 5;
const ERROR_STATUS_PROBE_THRESHOLD: usize = 20;
const ERROR_STATUS_DISTINCT_PATHS_MIN: usize = 3;
const WAF_BLOCK_SPIKE_THRESHOLD: usize = 200;
const MAX_IP_BURST_FINDINGS: usize = 10;

const SENSITIVE_PROBE_FRAGMENTS: &[&str] = &[
    "/admin",
    "/.env",
    "/wp-login",
    "/wp-admin",
    "/api/internal",
    "/.git",
    "/phpmyadmin",
    "/xmlrpc.php",
    "/actuator",
    "/cgi-bin",
    "/debug/",
    "/server-status",
];

pub struct CloudflareProvider {
    base_url: String,
}

impl Default for CloudflareProvider {
    fn default() -> Self {
        Self {
            base_url: CLOUDFLARE_API_BASE.to_owned(),
        }
    }
}

impl CloudflareProvider {
    pub fn with_base_url(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_owned(),
        }
    }
}

impl EdgePostureProvider for CloudflareProvider {
    fn kind(&self) -> EdgeProviderKind {
        EdgeProviderKind::Cloudflare
    }

    fn descriptor(&self) -> EdgeProviderDescriptor {
        EdgeProviderDescriptor {
            id: EdgeProviderKind::Cloudflare,
            name: "Cloudflare".into(),
            resource_label: "Zone ID".into(),
            resource_placeholder: "32-character Cloudflare Zone ID".into(),
            account_label: "Account ID (optional)".into(),
            token_label: "Read-Only API Token".into(),
            token_hint: "Grant Zone:Read, DNS:Read, Zone WAF:Read, and optional Analytics:Read. Stored strictly in macOS Keychain.".into(),
            capabilities: vec![
                "TLS & HSTS Posture".into(),
                "Unproxied Origin DNS".into(),
                "WAF & Rate-Limit Rulesets".into(),
                "24h Security Event Anomalies".into(),
            ],
        }
    }

    fn validate_resource_id(&self, raw: &str) -> Result<String> {
        validate_zone_id(raw)
    }

    fn audit<'a>(
        &'a self,
        input: &'a EdgeAuditInput,
        root: &'a Path,
        cancel: &'a CancellationToken,
    ) -> Pin<Box<dyn Future<Output = Result<EdgeAuditOutput>> + Send + 'a>> {
        Box::pin(async move { run_audit_with_base(&self.base_url, input, root, cancel).await })
    }
}

pub fn validate_zone_id(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if !(16..=64).contains(&trimmed.len()) || !trimmed.chars().all(|c| c.is_ascii_alphanumeric()) {
        return Err(Error::Invalid(
            "Cloudflare Zone ID must be 16–64 alphanumeric characters.".into(),
        ));
    }
    Ok(trimmed.to_owned())
}

fn http_client() -> Result<Client> {
    Client::builder()
        .redirect(Policy::none())
        .timeout(REQUEST_TIMEOUT)
        .user_agent("otto-security-edge/1")
        .build()
        .map_err(|_| Error::Internal("could not build Cloudflare HTTP client".into()))
}

const MAX_CF_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

async fn read_json_capped(resp: reqwest::Response) -> std::result::Result<Value, String> {
    let bytes = otto_netguard::read_bytes_capped(resp, MAX_CF_RESPONSE_BYTES).await?;
    serde_json::from_slice(&bytes).map_err(|e| e.to_string())
}

async fn send_cancellable<F>(cancel: &CancellationToken, future: F) -> Result<reqwest::Response>
where
    F: Future<Output = std::result::Result<reqwest::Response, reqwest::Error>>,
{
    tokio::select! {
        biased;
        _ = cancel.cancelled() => Err(cancelled()),
        resp = future => resp.map_err(|_| {
            Error::Upstream("Could not reach the Cloudflare API.".into())
        }),
    }
}

#[allow(clippy::too_many_arguments)]
fn make_finding(
    root_str: &str,
    path: String,
    rule: &str,
    severity: Severity,
    title: String,
    description: String,
    fix: String,
    cwe_ids: Vec<String>,
) -> Finding {
    let identity = format!("cloudflare\0{root_str}\0{path}\0{rule}");
    Finding {
        fingerprint: hex::encode(Sha256::digest(identity.as_bytes())),
        engine: "cloudflare".into(),
        check: Check::Edge,
        severity,
        root: root_str.to_owned(),
        path,
        line: None,
        end_line: None,
        sarif_source: None,
        rule: rule.to_owned(),
        title: text(&title, 240),
        description: text(&description, 900),
        fix: text(&fix, 600),
        cve_ids: Vec::new(),
        cwe_ids,
        package_name: None,
        installed_version: None,
        fixed_version: None,
        references: Vec::new(),
        original_severity: None,
        relevance: Some(FindingRelevance::Applicable),
        mitigation_reason: None,
        reachability: None,
        suppressions: Vec::new(),
    }
}

/// Run the read-only Cloudflare security posture & 24h firewall-event anomaly
/// audit against `base_url` (defaults to `https://api.cloudflare.com/client/v4`).
pub async fn run_audit_with_base(
    base_url: &str,
    input: &EdgeAuditInput,
    root: &Path,
    cancel: &CancellationToken,
) -> Result<EdgeAuditOutput> {
    if cancel.is_cancelled() {
        return Err(cancelled());
    }
    let zone_id = validate_zone_id(&input.resource_id)?;
    let token = input.api_token.trim();
    if token.is_empty() {
        return Err(Error::Invalid(
            "Cloudflare API token is missing. Configure a read-only token first.".into(),
        ));
    }

    let started = Instant::now();
    let client = http_client()?;
    let base = base_url.trim_end_matches('/');
    let root_str = root.to_string_lossy().into_owned();
    let zone_label = if input.label.trim().is_empty() {
        zone_id.clone()
    } else {
        input.label.trim().to_owned()
    };

    let mut findings: Vec<Finding> = Vec::new();
    let mut skipped: Vec<EngineNote> = Vec::new();

    // 1. Read-only Zone Settings (SSL, Min TLS, Always Use HTTPS, HSTS)
    let settings_url = format!("{base}/zones/{zone_id}/settings");
    let resp =
        send_cancellable(cancel, client.get(&settings_url).bearer_auth(token).send()).await?;
    match resp.status() {
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => {
            return Err(Error::Upstream(
                "Cloudflare rejected the API token or it lacks Zone:Read permissions.".into(),
            ));
        }
        StatusCode::NOT_FOUND => {
            return Err(Error::NotFound(
                "Cloudflare zone was not found for this Zone ID.".into(),
            ));
        }
        status if !status.is_success() => {
            return Err(Error::Upstream(format!(
                "Cloudflare zone settings request returned HTTP {}.",
                status.as_u16()
            )));
        }
        _ => {}
    }
    let settings_json: Value = read_json_capped(resp).await.map_err(|_| {
        Error::Upstream("Cloudflare returned unreadable zone settings JSON.".into())
    })?;
    if settings_json["success"].as_bool() == Some(false) {
        return Err(Error::Upstream(
            "Cloudflare zone settings request was unsuccessful.".into(),
        ));
    }
    evaluate_zone_settings(&settings_json, &root_str, &zone_label, &mut findings);

    // 2. Read-only DNS Records (detect grey-cloud unproxied origin exposure)
    let dns_url = format!("{base}/zones/{zone_id}/dns_records?per_page=100");
    match send_cancellable(cancel, client.get(&dns_url).bearer_auth(token).send()).await {
        Ok(resp) if resp.status().is_success() => {
            if let Ok(dns_json) = read_json_capped(resp).await {
                if dns_json["success"].as_bool() != Some(false) {
                    evaluate_dns_records(&dns_json, &root_str, &zone_label, &mut findings);
                }
            }
        }
        Ok(resp)
            if matches!(
                resp.status(),
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
            ) =>
        {
            skipped.push(EngineNote {
                engine: "cloudflare-dns".into(),
                reason: "Token lacks DNS:Read permission; skipped unproxied origin DNS check."
                    .into(),
                failed: false,
            });
        }
        Ok(resp) => {
            skipped.push(EngineNote {
                engine: "cloudflare-dns".into(),
                reason: format!(
                    "Skipped DNS record audit (Cloudflare returned HTTP {}).",
                    resp.status().as_u16()
                ),
                failed: true,
            });
        }
        Err(err) if cancel.is_cancelled() => return Err(err),
        Err(_) => {
            skipped.push(EngineNote {
                engine: "cloudflare-dns".into(),
                reason: "Skipped DNS record audit due to a Cloudflare API request error.".into(),
                failed: true,
            });
        }
    }

    // 3. Read-only WAF & Rate-Limiting Rulesets
    let rulesets_url = format!("{base}/zones/{zone_id}/rulesets");
    match send_cancellable(cancel, client.get(&rulesets_url).bearer_auth(token).send()).await {
        Ok(resp) if resp.status().is_success() => {
            if let Ok(rulesets_json) = read_json_capped(resp).await {
                if rulesets_json["success"].as_bool() != Some(false) {
                    evaluate_rulesets(&rulesets_json, &root_str, &zone_label, &mut findings);
                }
            }
        }
        Ok(resp)
            if matches!(
                resp.status(),
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
            ) =>
        {
            skipped.push(EngineNote {
                engine: "cloudflare-rulesets".into(),
                reason: "Token lacks Zone WAF/Rulesets Read permission; skipped WAF & rate-limit posture check.".into(),
                failed: false,
            });
        }
        Ok(resp) => {
            skipped.push(EngineNote {
                engine: "cloudflare-rulesets".into(),
                reason: format!(
                    "Skipped WAF ruleset audit (Cloudflare returned HTTP {}).",
                    resp.status().as_u16()
                ),
                failed: true,
            });
        }
        Err(err) if cancel.is_cancelled() => return Err(err),
        Err(_) => {
            skipped.push(EngineNote {
                engine: "cloudflare-rulesets".into(),
                reason: "Skipped WAF ruleset audit due to a Cloudflare API request error.".into(),
                failed: true,
            });
        }
    }

    // 4. Read-only 24h Security Events / Firewall Log Anomaly Analysis (GraphQL)
    let since = (Utc::now() - ChronoDuration::hours(24)).to_rfc3339();
    let graphql_url = format!("{base}/graphql");
    let graphql_body = json!({
        "query": "query FirewallEvents($zoneTag: String!, $since: Time!) { viewer { zones(filter: { zoneTag: $zoneTag }) { firewallEventsAdaptive(filter: { datetime_geq: $since }, limit: 1000, orderBy: [datetime_DESC]) { action clientIP clientAsn clientRequestPath edgeResponseStatus ruleId source datetime } } } }",
        "variables": {
            "zoneTag": zone_id,
            "since": since,
        }
    });

    match send_cancellable(
        cancel,
        client
            .post(&graphql_url)
            .bearer_auth(token)
            .json(&graphql_body)
            .send(),
    )
    .await
    {
        Ok(resp) if resp.status().is_success() => {
            match read_json_capped(resp).await {
                Ok(gql) => {
                    let has_errors = gql["errors"]
                        .as_array()
                        .is_some_and(|errs| !errs.is_empty());
                    let events_val = gql
                        .pointer("/data/viewer/zones/0/firewallEventsAdaptive")
                        .and_then(Value::as_array);
                    if has_errors && events_val.is_none() {
                        skipped.push(EngineNote {
                        engine: "cloudflare-analytics".into(),
                        reason: "Skipped 24h security event anomaly analysis (token may lack Analytics:Read permission or zone plan restricts firewallEventsAdaptive).".into(),
                        failed: false,
                    });
                    } else if let Some(events_arr) = events_val {
                        let events: Vec<FirewallEvent> = events_arr
                            .iter()
                            .filter_map(|v| serde_json::from_value(v.clone()).ok())
                            .collect();
                        evaluate_firewall_events(&events, &root_str, &zone_label, &mut findings);
                    } else {
                        skipped.push(EngineNote {
                        engine: "cloudflare-analytics".into(),
                        reason: "Skipped 24h security event anomaly analysis (no firewallEventsAdaptive dataset returned).".into(),
                        failed: false,
                    });
                    }
                }
                Err(_) => {
                    skipped.push(EngineNote {
                    engine: "cloudflare-analytics".into(),
                    reason: "Skipped 24h security event anomaly analysis (unreadable GraphQL response).".into(),
                    failed: false,
                });
                }
            }
        }
        Ok(resp)
            if matches!(
                resp.status(),
                StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
            ) =>
        {
            skipped.push(EngineNote {
                engine: "cloudflare-analytics".into(),
                reason: "Token lacks Analytics:Read permission; skipped 24h security event anomaly analysis.".into(),
                failed: false,
            });
        }
        Ok(resp) => {
            skipped.push(EngineNote {
                engine: "cloudflare-analytics".into(),
                reason: format!(
                    "Skipped 24h security event anomaly analysis (GraphQL returned HTTP {}).",
                    resp.status().as_u16()
                ),
                failed: false,
            });
        }
        Err(err) if cancel.is_cancelled() => return Err(err),
        Err(_) => {
            skipped.push(EngineNote {
                engine: "cloudflare-analytics".into(),
                reason: "Skipped 24h security event anomaly analysis due to an API error.".into(),
                failed: false,
            });
        }
    }

    let now = crate::store::now();
    let run = EngineRun {
        name: "cloudflare".into(),
        version: EngineVersion {
            version: "v4".into(),
            updated_at: now.clone(),
            checked_at: now,
        },
        metrics: ScanMetrics {
            wall_ms: started.elapsed().as_millis() as u64,
            peak_cpu_percent: 0.0,
            peak_rss_bytes: 0,
        },
        mode: ScanMode::Full,
        provenance: None,
    };

    Ok(EdgeAuditOutput {
        run,
        findings,
        skipped,
    })
}

fn evaluate_zone_settings(
    payload: &Value,
    root_str: &str,
    zone_label: &str,
    findings: &mut Vec<Finding>,
) {
    let Some(items) = payload["result"].as_array() else {
        return;
    };
    let mut settings: HashMap<&str, &Value> = HashMap::new();
    for item in items {
        if let (Some(id), Some(val)) = (item["id"].as_str(), item.get("value")) {
            settings.insert(id, val);
        }
    }

    let settings_path = format!("cloudflare://{zone_label}/settings");

    if let Some(ssl_mode) = settings.get("ssl").and_then(|v| v.as_str()) {
        match ssl_mode.to_ascii_lowercase().as_str() {
            "off" => findings.push(make_finding(
                root_str,
                format!("{settings_path}/ssl"),
                "cf.tls.ssl-off",
                Severity::Critical,
                format!("Cloudflare SSL/TLS is disabled (Off) on {zone_label}"),
                "Traffic between visitors and Cloudflare, and between Cloudflare and your origin, is unencrypted (SSL mode: off).".into(),
                "Set Cloudflare SSL/TLS encryption mode to 'Full (strict)' and configure a valid origin TLS certificate.".into(),
                vec!["CWE-319".into()],
            )),
            "flexible" => findings.push(make_finding(
                root_str,
                format!("{settings_path}/ssl"),
                "cf.tls.ssl-flexible",
                Severity::High,
                format!("Cloudflare SSL/TLS mode is Flexible (unencrypted origin) on {zone_label}"),
                "Cloudflare terminates TLS at the edge but connects to your origin server over plaintext HTTP, exposing origin traffic to interception or tampering.".into(),
                "Switch SSL/TLS encryption mode from 'Flexible' to 'Full (strict)' with a trusted or Cloudflare Origin CA certificate.".into(),
                vec!["CWE-319".into()],
            )),
            "full" => findings.push(make_finding(
                root_str,
                format!("{settings_path}/ssl"),
                "cf.tls.ssl-full-not-strict",
                Severity::Medium,
                format!("Cloudflare SSL/TLS mode is Full without strict certificate validation on {zone_label}"),
                "SSL mode 'full' encrypts origin traffic but does not validate the origin TLS certificate, permitting MITM with self-signed or expired certificates.".into(),
                "Upgrade SSL/TLS encryption mode from 'Full' to 'Full (strict)' using a valid CA-signed or Cloudflare Origin CA certificate.".into(),
                vec!["CWE-295".into()],
            )),
            _ => {}
        }
    }

    if let Some(min_tls) = settings.get("min_tls_version").and_then(|v| v.as_str()) {
        if matches!(min_tls.trim(), "1.0" | "1.1") {
            findings.push(make_finding(
                root_str,
                format!("{settings_path}/min_tls_version"),
                "cf.tls.weak-min-version",
                Severity::High,
                format!("Cloudflare minimum TLS version permits deprecated TLS {min_tls} on {zone_label}"),
                format!("Zone {zone_label} accepts deprecated TLS {min_tls} connections, increasing exposure to protocol downgrade attacks."),
                "Raise Minimum TLS Version to 1.2 or 1.3 in Cloudflare SSL/TLS Edge Certificates.".into(),
                vec!["CWE-327".into()],
            ));
        }
    }

    if let Some(always_https) = settings.get("always_use_https").and_then(|v| v.as_str()) {
        if !always_https.eq_ignore_ascii_case("on") {
            findings.push(make_finding(
                root_str,
                format!("{settings_path}/always_use_https"),
                "cf.tls.always-use-https-disabled",
                Severity::Medium,
                format!("Cloudflare Always Use HTTPS is disabled on {zone_label}"),
                "Plaintext HTTP requests are not automatically redirected to HTTPS at the Cloudflare edge.".into(),
                "Enable 'Always Use HTTPS' under SSL/TLS > Edge Certificates.".into(),
                vec!["CWE-319".into()],
            ));
        }
    }

    if let Some(sec_header) = settings.get("security_header") {
        let hsts_enabled = sec_header
            .pointer("/strict_transport_security/enabled")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !hsts_enabled {
            findings.push(make_finding(
                root_str,
                format!("{settings_path}/security_header"),
                "cf.tls.hsts-disabled",
                Severity::Low,
                format!("Cloudflare HSTS is disabled on {zone_label}"),
                "HTTP Strict Transport Security (HSTS) is not enabled at the Cloudflare edge, allowing initial browser requests to downgrade to HTTP.".into(),
                "Enable HSTS under SSL/TLS > Edge Certificates with an appropriate max-age once HTTPS is verified across all subdomains.".into(),
                vec!["CWE-523".into()],
            ));
        }
    }
}

fn evaluate_dns_records(
    payload: &Value,
    root_str: &str,
    zone_label: &str,
    findings: &mut Vec<Finding>,
) {
    let Some(records) = payload["result"].as_array() else {
        return;
    };
    for rec in records {
        let rec_type = rec["type"].as_str().unwrap_or("").to_ascii_uppercase();
        if !matches!(rec_type.as_str(), "A" | "AAAA" | "CNAME") {
            continue;
        }
        let proxied = rec["proxied"].as_bool().unwrap_or(true);
        if proxied {
            continue;
        }
        let name = text(rec["name"].as_str().unwrap_or(zone_label).trim(), 253);
        if name.is_empty() {
            continue;
        }
        findings.push(make_finding(
            root_str,
            format!("cloudflare://{zone_label}/dns/{name}"),
            "cf.dns.unproxied-origin",
            Severity::Medium,
            format!("Unproxied {rec_type} DNS record exposes origin directly: {name}"),
            format!(
                "DNS {rec_type} record '{name}' has Cloudflare proxy disabled (grey-cloud), bypassing Cloudflare WAF, bot mitigation, and DDoS protection."
            ),
            "Enable Cloudflare proxy (orange-cloud) for web-facing A/AAAA/CNAME records, or restrict direct origin access to allowlisted IPs if non-HTTP traffic is required.".into(),
            vec!["CWE-284".into()],
        ));
    }
}

fn evaluate_rulesets(
    payload: &Value,
    root_str: &str,
    zone_label: &str,
    findings: &mut Vec<Finding>,
) {
    let Some(rulesets) = payload["result"].as_array() else {
        return;
    };
    let mut has_managed_waf = false;
    let mut has_rate_limit = false;
    for rs in rulesets {
        match rs["phase"].as_str() {
            Some("http_request_firewall_managed") => has_managed_waf = true,
            Some("http_ratelimit") => has_rate_limit = true,
            _ => {}
        }
    }

    if !has_managed_waf {
        findings.push(make_finding(
            root_str,
            format!("cloudflare://{zone_label}/rulesets/http_request_firewall_managed"),
            "cf.waf.missing-managed-ruleset",
            Severity::Medium,
            format!("No Cloudflare WAF managed ruleset active on {zone_label}"),
            "Zone has no ruleset configured in phase 'http_request_firewall_managed', leaving common web exploits (OWASP Top 10) unfiltered at the edge.".into(),
            "Deploy the Cloudflare Managed Ruleset and OWASP Core Ruleset under Security > WAF > Managed rules.".into(),
            vec!["CWE-693".into()],
        ));
    }

    if !has_rate_limit {
        findings.push(make_finding(
            root_str,
            format!("cloudflare://{zone_label}/rulesets/http_ratelimit"),
            "cf.waf.missing-rate-limit",
            Severity::Low,
            format!("No Cloudflare rate-limiting ruleset active on {zone_label}"),
            "Zone has no ruleset configured in phase 'http_ratelimit', leaving authentication and high-cost endpoints without edge rate limiting.".into(),
            "Configure edge rate-limiting rules under Security > WAF > Rate limiting rules for login, token, and API endpoints.".into(),
            vec!["CWE-770".into()],
        ));
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct FirewallEvent {
    #[serde(default)]
    action: String,
    #[serde(default, rename = "clientIP")]
    client_ip: String,
    #[serde(default)]
    client_asn: Option<Value>,
    #[serde(default)]
    client_request_path: String,
    #[serde(default)]
    edge_response_status: Option<u16>,
    #[serde(default)]
    rule_id: String,
    #[serde(default)]
    source: String,
}

impl FirewallEvent {
    fn asn_label(&self) -> Option<String> {
        match &self.client_asn {
            Some(Value::Number(n)) => n.as_u64().filter(|&v| v > 0).map(|v| format!("AS{v}")),
            Some(Value::String(s)) => {
                let t = s.trim();
                if t.is_empty() || t == "0" {
                    None
                } else if t.to_ascii_uppercase().starts_with("AS") {
                    Some(t.to_ascii_uppercase())
                } else {
                    Some(format!("AS{t}"))
                }
            }
            _ => None,
        }
    }

    fn is_block_or_challenge(&self) -> bool {
        let action = self.action.trim().to_ascii_lowercase();
        if action.is_empty() {
            return false;
        }
        !matches!(action.as_str(), "allow" | "skip" | "log" | "bypass")
    }
}

fn is_sensitive_probe_path(path: &str) -> bool {
    let lower = path.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return false;
    }
    SENSITIVE_PROBE_FRAGMENTS
        .iter()
        .any(|frag| lower.contains(frag))
}

fn format_top_counts(counts: &HashMap<String, usize>, limit: usize) -> String {
    let mut pairs: Vec<(&String, &usize)> = counts.iter().collect();
    pairs.sort_by(|a, b| b.1.cmp(a.1).then_with(|| a.0.cmp(b.0)));
    pairs
        .into_iter()
        .take(limit)
        .map(|(k, v)| format!("{k} ({v})"))
        .collect::<Vec<_>>()
        .join(", ")
}

#[derive(Default)]
struct BurstBucket {
    count: usize,
    asn: Option<String>,
    distinct_ips: HashSet<String>,
    paths: HashMap<String, usize>,
    actions: HashMap<String, usize>,
}

fn evaluate_firewall_events(
    events: &[FirewallEvent],
    root_str: &str,
    zone_label: &str,
    findings: &mut Vec<Finding>,
) {
    if events.is_empty() {
        return;
    }

    let mut total_blocks = 0usize;
    let mut by_ip: HashMap<String, BurstBucket> = HashMap::new();
    let mut top_rules: HashMap<String, usize> = HashMap::new();
    let mut top_blocked_paths: HashMap<String, usize> = HashMap::new();

    let mut sensitive_hits = 0usize;
    let mut error_status_hits = 0usize;
    let mut probed_paths: HashMap<String, usize> = HashMap::new();
    let mut probe_sources: HashMap<String, usize> = HashMap::new();

    for ev in events {
        let path_clean = text(ev.client_request_path.trim(), 160);
        let ip_clean = text(ev.client_ip.trim(), 64);

        if ev.is_block_or_challenge() {
            total_blocks += 1;
            if !ip_clean.is_empty() {
                let entry = by_ip.entry(ip_clean.clone()).or_default();
                entry.count += 1;
                if entry.asn.is_none() {
                    entry.asn = ev.asn_label();
                }
                if !path_clean.is_empty() {
                    *entry.paths.entry(path_clean.clone()).or_insert(0) += 1;
                }
                *entry.actions.entry(text(ev.action.trim(), 48)).or_insert(0) += 1;
            }
            if !path_clean.is_empty() {
                *top_blocked_paths.entry(path_clean.clone()).or_insert(0) += 1;
            }
            let rule_label = if !ev.rule_id.trim().is_empty() {
                format!(
                    "{}:{}",
                    text(ev.source.trim(), 32),
                    text(ev.rule_id.trim(), 64)
                )
            } else if !ev.source.trim().is_empty() {
                text(ev.source.trim(), 48)
            } else {
                "waf".into()
            };
            *top_rules.entry(rule_label).or_insert(0) += 1;
        }

        let sensitive = is_sensitive_probe_path(&path_clean);
        let auth_or_not_found = matches!(ev.edge_response_status, Some(401 | 403 | 404))
            && !path_clean.is_empty()
            && path_clean != "/";
        if sensitive || auth_or_not_found {
            if sensitive {
                sensitive_hits += 1;
            }
            if auth_or_not_found {
                error_status_hits += 1;
            }
            if !path_clean.is_empty() {
                *probed_paths.entry(path_clean.clone()).or_insert(0) += 1;
            }
            if !ip_clean.is_empty() {
                *probe_sources.entry(ip_clean).or_insert(0) += 1;
            }
        }
    }

    // Anomaly 1a: Single source IP burst >= 50 blocks/challenges
    let mut flagged_ips: HashSet<String> = HashSet::new();
    let mut ip_bursts: Vec<(String, &BurstBucket)> = by_ip
        .iter()
        .filter(|(_, b)| b.count >= IP_BURST_THRESHOLD)
        .map(|(ip, b)| (ip.clone(), b))
        .collect();
    ip_bursts.sort_by(|a, b| b.1.count.cmp(&a.1.count).then_with(|| a.0.cmp(&b.0)));

    for (ip, bucket) in ip_bursts.into_iter().take(MAX_IP_BURST_FINDINGS) {
        flagged_ips.insert(ip.clone());
        let asn_suffix = bucket
            .asn
            .as_deref()
            .map(|a| format!(" ({a})"))
            .unwrap_or_default();
        let actions_summary = format_top_counts(&bucket.actions, 3);
        let paths_summary = format_top_counts(&bucket.paths, 4);
        findings.push(make_finding(
            root_str,
            format!("cloudflare://{zone_label}/events/ip/{ip}"),
            "cf.logs.ip-burst",
            Severity::High,
            format!(
                "High-volume WAF block/challenge burst from {ip}{asn_suffix} ({} events in 24h)",
                bucket.count
            ),
            format!(
                "Source IP {ip}{asn_suffix} triggered {} WAF blocks/challenges in the last 24h. Actions: {actions_summary}. Top targeted paths: {paths_summary}.",
                bucket.count
            ),
            "Review whether traffic from this IP/ASN is automated abuse and tighten WAF custom rules, IP access lists, or rate-limiting thresholds.".into(),
            vec!["CWE-770".into()],
        ));
    }

    // Anomaly 1b: Distributed single-ASN burst >= 50 blocks/challenges across non-flagged IPs
    let mut by_asn: BTreeMap<String, BurstBucket> = BTreeMap::new();
    for ev in events {
        if !ev.is_block_or_challenge() {
            continue;
        }
        let ip_clean = text(ev.client_ip.trim(), 64);
        if flagged_ips.contains(&ip_clean) {
            continue;
        }
        let Some(asn) = ev.asn_label() else {
            continue;
        };
        let entry = by_asn.entry(asn).or_default();
        entry.count += 1;
        if !ip_clean.is_empty() {
            entry.distinct_ips.insert(ip_clean);
        }
        let path_clean = text(ev.client_request_path.trim(), 160);
        if !path_clean.is_empty() {
            *entry.paths.entry(path_clean).or_insert(0) += 1;
        }
        *entry.actions.entry(text(ev.action.trim(), 48)).or_insert(0) += 1;
    }
    let mut asn_bursts: Vec<(String, &BurstBucket)> = by_asn
        .iter()
        .filter(|(_, b)| b.count >= IP_BURST_THRESHOLD)
        .map(|(asn, b)| (asn.clone(), b))
        .collect();
    asn_bursts.sort_by(|a, b| b.1.count.cmp(&a.1.count).then_with(|| a.0.cmp(&b.0)));

    for (asn, bucket) in asn_bursts.into_iter().take(5) {
        let actions_summary = format_top_counts(&bucket.actions, 3);
        let paths_summary = format_top_counts(&bucket.paths, 4);
        findings.push(make_finding(
            root_str,
            format!("cloudflare://{zone_label}/events/asn/{asn}"),
            "cf.logs.ip-burst",
            Severity::High,
            format!(
                "Distributed WAF block/challenge burst from {asn} ({} events across {} IPs in 24h)",
                bucket.count,
                bucket.distinct_ips.len()
            ),
            format!(
                "Network {asn} triggered {} WAF blocks/challenges across {} source IPs in the last 24h. Actions: {actions_summary}. Top targeted paths: {paths_summary}.",
                bucket.count,
                bucket.distinct_ips.len()
            ),
            "Inspect traffic patterns for this ASN and consider ASN-scoped managed challenge or rate-limiting rules.".into(),
            vec!["CWE-770".into()],
        ));
    }

    // Anomaly 2: Sensitive path probing or repeated 401/403/404 bursts
    if sensitive_hits >= SENSITIVE_PROBE_THRESHOLD
        || (error_status_hits >= ERROR_STATUS_PROBE_THRESHOLD
            && probed_paths.len() >= ERROR_STATUS_DISTINCT_PATHS_MIN)
    {
        let top_paths = format_top_counts(&probed_paths, 5);
        let top_ips = format_top_counts(&probe_sources, 4);
        let total_probe_events = sensitive_hits.max(error_status_hits);
        findings.push(make_finding(
            root_str,
            format!("cloudflare://{zone_label}/events/probing"),
            "cf.logs.path-probing",
            Severity::Medium,
            format!(
                "Repeated sensitive-path or 401/403/404 probing detected on {zone_label} ({total_probe_events} events in 24h)"
            ),
            format!(
                "Observed {sensitive_hits} sensitive-endpoint hits and {error_status_hits} 401/403/404 security events in the last 24h. Top probed paths: {top_paths}. Top source IPs: {top_ips}."
            ),
            "Verify sensitive paths (/.env, /admin, /api/internal, etc.) are blocked at the edge with WAF custom rules and never exposed publicly.".into(),
            vec!["CWE-200".into()],
        ));
    }

    // Anomaly 3: Overall elevated 24h WAF block spike summary
    if total_blocks >= WAF_BLOCK_SPIKE_THRESHOLD {
        let rules_summary = format_top_counts(&top_rules, 5);
        let paths_summary = format_top_counts(&top_blocked_paths, 5);
        findings.push(make_finding(
            root_str,
            format!("cloudflare://{zone_label}/events/summary"),
            "cf.logs.waf-block-summary",
            Severity::Medium,
            format!("Elevated Cloudflare WAF block volume on {zone_label} ({total_blocks} blocks/challenges in 24h)"),
            format!(
                "Cloudflare mitigated {total_blocks} blocked or challenged requests over the last 24h. Top rules: {rules_summary}. Top targeted endpoints: {paths_summary}."
            ),
            "Review Security > Events in Cloudflare to confirm mitigations are effective and check origin logs for any bypassed traffic.".into(),
            vec!["CWE-693".into()],
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    async fn spawn_mock_cloudflare(
        settings_body: Value,
        dns_body: Value,
        rulesets_body: Value,
        graphql_status: u16,
        graphql_body: Value,
    ) -> (String, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let base = format!("http://{addr}/client/v4");

        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut stream, _)) = listener.accept().await else {
                    break;
                };
                let settings_body = settings_body.clone();
                let dns_body = dns_body.clone();
                let rulesets_body = rulesets_body.clone();
                let graphql_body = graphql_body.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 65536];
                    let Ok(n) = stream.read(&mut buf).await else {
                        return;
                    };
                    let req = String::from_utf8_lossy(&buf[..n]);
                    let first_line = req.lines().next().unwrap_or("");
                    let path = first_line.split_whitespace().nth(1).unwrap_or("/");
                    let (status, body) = if path.ends_with("/settings") {
                        (200, settings_body)
                    } else if path.contains("/dns_records") {
                        (200, dns_body)
                    } else if path.ends_with("/rulesets") {
                        (200, rulesets_body)
                    } else if path.ends_with("/graphql") {
                        (graphql_status, graphql_body)
                    } else {
                        (404, json!({"success": false}))
                    };
                    let payload = serde_json::to_string(&body).unwrap();
                    let response = format!(
                        "HTTP/1.1 {status} OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
                        payload.len()
                    );
                    let _ = stream.write_all(response.as_bytes()).await;
                });
            }
        });
        (base, handle)
    }

    #[test]
    fn zone_id_validation_accepts_hex_and_rejects_invalid_inputs() {
        assert!(validate_zone_id("0123456789abcdef0123456789abcdef").is_ok());
        assert!(validate_zone_id("short").is_err());
        assert!(validate_zone_id("../0123456789abcdef").is_err());
        assert!(validate_zone_id("0123456789abcdef?foo=bar").is_err());
    }

    #[tokio::test]
    async fn audits_posture_dns_rulesets_and_event_anomalies_without_leaking_token() {
        let mut events = Vec::new();
        // 60 blocks from one IP targeting /login and /api/auth
        for i in 0..60 {
            events.push(json!({
                "action": "block",
                "clientIP": "198.51.100.42",
                "clientAsn": 64512,
                "clientRequestPath": if i % 2 == 0 { "/login" } else { "/api/auth" },
                "edgeResponseStatus": 403,
                "ruleId": "rule-brute-force",
                "source": "firewallCustom",
                "datetime": "2026-12-01T10:00:00Z"
            }));
        }
        // 150 more blocks from other IPs so total blocks >= 200 (210 total) + sensitive path probing
        for i in 0..150 {
            events.push(json!({
                "action": "managed_challenge",
                "clientIP": format!("203.0.113.{}", (i % 40) + 1),
                "clientAsn": 64513 + (i % 10),
                "clientRequestPath": match i % 3 {
                    0 => "/.env",
                    1 => "/admin/login",
                    _ => "/wp-login.php",
                },
                "edgeResponseStatus": 403,
                "ruleId": "owasp-probe",
                "source": "firewallManaged",
                "datetime": "2026-12-01T11:00:00Z"
            }));
        }

        let (base, server) = spawn_mock_cloudflare(
            json!({
                "success": true,
                "result": [
                    {"id": "ssl", "value": "flexible"},
                    {"id": "min_tls_version", "value": "1.0"},
                    {"id": "always_use_https", "value": "off"},
                    {"id": "security_header", "value": {"strict_transport_security": {"enabled": false}}}
                ]
            }),
            json!({
                "success": true,
                "result": [
                    {"type": "A", "name": "api.example.com", "proxied": false},
                    {"type": "CNAME", "name": "www.example.com", "proxied": true},
                    {"type": "TXT", "name": "example.com", "proxied": false}
                ]
            }),
            json!({
                "success": true,
                "result": []
            }),
            200,
            json!({
                "data": {
                    "viewer": {
                        "zones": [{
                            "firewallEventsAdaptive": events
                        }]
                    }
                }
            }),
        )
        .await;

        let secret_token = "cf_secret_token_never_leak_987654321";
        let input = EdgeAuditInput {
            resource_id: "0123456789abcdef0123456789abcdef".into(),
            label: "example.com".into(),
            account_id: String::new(),
            extra_json: "{}".into(),
            api_token: secret_token.into(),
        };
        assert!(!format!("{input:?}").contains(secret_token));

        let output = run_audit_with_base(
            &base,
            &input,
            Path::new("/ws/project"),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        server.abort();

        assert_eq!(output.run.name, "cloudflare");
        assert!(output.skipped.is_empty());
        assert!(output.findings.iter().all(|f| f.check == Check::Edge));
        assert!(output.findings.iter().all(|f| f.engine == "cloudflare"));

        let rules: HashSet<&str> = output.findings.iter().map(|f| f.rule.as_str()).collect();
        for expected in [
            "cf.tls.ssl-flexible",
            "cf.tls.weak-min-version",
            "cf.tls.always-use-https-disabled",
            "cf.tls.hsts-disabled",
            "cf.dns.unproxied-origin",
            "cf.waf.missing-managed-ruleset",
            "cf.waf.missing-rate-limit",
            "cf.logs.ip-burst",
            "cf.logs.path-probing",
            "cf.logs.waf-block-summary",
        ] {
            assert!(
                rules.contains(expected),
                "missing rule {expected}; got {rules:?}"
            );
        }

        let dns_finding = output
            .findings
            .iter()
            .find(|f| f.rule == "cf.dns.unproxied-origin")
            .unwrap();
        assert!(dns_finding.title.contains("api.example.com"));
        assert_eq!(dns_finding.cwe_ids, vec!["CWE-284"]);

        let serialized = serde_json::to_string(&output.findings).unwrap();
        assert!(!serialized.contains(secret_token));
    }

    #[tokio::test]
    async fn hardened_zone_produces_zero_findings_and_missing_analytics_degrades_gracefully() {
        let (base, server) = spawn_mock_cloudflare(
            json!({
                "success": true,
                "result": [
                    {"id": "ssl", "value": "strict"},
                    {"id": "min_tls_version", "value": "1.2"},
                    {"id": "always_use_https", "value": "on"},
                    {"id": "security_header", "value": {"strict_transport_security": {"enabled": true}}}
                ]
            }),
            json!({
                "success": true,
                "result": [
                    {"type": "A", "name": "app.example.com", "proxied": true}
                ]
            }),
            json!({
                "success": true,
                "result": [
                    {"phase": "http_request_firewall_managed"},
                    {"phase": "http_ratelimit"}
                ]
            }),
            403,
            json!({"errors": [{"message": "not authorized"}]}),
        )
        .await;

        let input = EdgeAuditInput {
            resource_id: "abcdef0123456789abcdef0123456789".into(),
            label: "app.example.com".into(),
            account_id: String::new(),
            extra_json: "{}".into(),
            api_token: "cf_readonly_token".into(),
        };

        let output = run_audit_with_base(
            &base,
            &input,
            Path::new("/ws/project"),
            &CancellationToken::new(),
        )
        .await
        .unwrap();
        server.abort();

        assert!(output.findings.is_empty());
        assert_eq!(output.skipped.len(), 1);
        assert_eq!(output.skipped[0].engine, "cloudflare-analytics");
        assert!(!output.skipped[0].failed);
    }

    #[tokio::test]
    async fn oversized_cloudflare_response_is_rejected() {
        use tokio::io::AsyncWriteExt;
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut req = [0u8; 512];
                let _ = tokio::io::AsyncReadExt::read(&mut sock, &mut req).await;
                let _ = sock
                    .write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
                    .await;
                let chunk = vec![b' '; 64 * 1024];
                let hdr = format!("{:x}\r\n", chunk.len());
                for _ in 0..((MAX_CF_RESPONSE_BYTES / chunk.len()) + 4) {
                    if sock.write_all(hdr.as_bytes()).await.is_err()
                        || sock.write_all(&chunk).await.is_err()
                        || sock.write_all(b"\r\n").await.is_err()
                    {
                        break;
                    }
                }
                let _ = sock.write_all(b"0\r\n\r\n").await;
            }
        });
        let input = EdgeAuditInput {
            resource_id: "abcdef0123456789abcdef0123456789".into(),
            label: "app.example.com".into(),
            account_id: String::new(),
            extra_json: "{}".into(),
            api_token: "cf_readonly_token".into(),
        };
        let err = match run_audit_with_base(
            &format!("http://{addr}"),
            &input,
            Path::new("/ws/project"),
            &CancellationToken::new(),
        )
        .await
        {
            Ok(_) => panic!("oversized cloudflare response must fail"),
            Err(e) => e,
        };
        assert!(matches!(err, Error::Upstream(_)), "got {err:?}");
        server.abort();
    }
}
