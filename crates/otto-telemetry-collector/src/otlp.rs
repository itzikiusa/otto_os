//! OTLP/HTTP JSON encoding. All content reaches here through typed allowlists.
use std::borrow::Cow;

use crate::{now_nanos, ResourcePoint, SpanRecord};
use serde::Serialize;
use serde_json::{json, Value};

#[derive(Serialize)]
struct OtlpKeyValue<'a> {
    key: &'a str,
    value: OtlpAnyValue<'a>,
}

#[allow(clippy::enum_variant_names)]
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
enum OtlpAnyValue<'a> {
    StringValue(&'a str),
    BoolValue(bool),
    IntValue(String),
    DoubleValue(f64),
}

#[derive(Serialize)]
struct OtlpResource<'a> {
    attributes: [OtlpKeyValue<'a>; 1],
}

fn otlp_resource() -> OtlpResource<'static> {
    OtlpResource {
        attributes: [OtlpKeyValue {
            key: "service.name",
            value: OtlpAnyValue::StringValue("otto"),
        }],
    }
}

fn resource() -> Value {
    json!({"attributes":[{"key":"service.name","value":{"stringValue":"otto"}}]})
}

fn span_attributes<'a>(
    s: &'a SpanRecord,
    extra_key: &'a str,
    extra_val: &'a str,
) -> Vec<OtlpKeyValue<'a>> {
    let mut out = Vec::with_capacity(s.attributes.len() + 2);
    out.push(OtlpKeyValue {
        key: "otto.component",
        value: OtlpAnyValue::StringValue(s.component.as_str()),
    });
    for (k, v) in &s.attributes {
        let value = if let Some(sv) = v.as_str() {
            OtlpAnyValue::StringValue(sv)
        } else if let Some(b) = v.as_bool() {
            OtlpAnyValue::BoolValue(b)
        } else if let Some(i) = v.as_i64() {
            OtlpAnyValue::IntValue(i.to_string())
        } else if let Some(u) = v.as_u64() {
            OtlpAnyValue::IntValue(u.to_string())
        } else {
            OtlpAnyValue::DoubleValue(v.as_f64().unwrap_or(0.0))
        };
        out.push(OtlpKeyValue {
            key: k.as_str(),
            value,
        });
    }
    out.push(OtlpKeyValue {
        key: extra_key,
        value: OtlpAnyValue::StringValue(extra_val),
    });
    out
}

#[cfg(test)]
fn attributes(s: &SpanRecord) -> Vec<Value> {
    let mut out = Vec::with_capacity(s.attributes.len() + 1);
    out.push(json!({"key":"otto.component","value":{"stringValue":s.component}}));
    for (k, v) in &s.attributes {
        let value = if let Some(sv) = v.as_str() {
            json!({"stringValue": sv})
        } else if let Some(b) = v.as_bool() {
            json!({"boolValue": b})
        } else if let Some(i) = v.as_i64() {
            json!({"intValue": i.to_string()})
        } else if let Some(u) = v.as_u64() {
            json!({"intValue": u.to_string()})
        } else {
            json!({"doubleValue": v.as_f64().unwrap_or(0.0)})
        };
        out.push(json!({"key": k, "value": value}));
    }
    out
}

#[derive(Serialize)]
struct OtlpScope<'a> {
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<&'a str>,
}

#[derive(Serialize)]
struct OtlpStatus<'a> {
    code: u8,
    message: &'a str,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OtlpSpan<'a> {
    trace_id: &'a str,
    span_id: &'a str,
    parent_span_id: &'a str,
    name: Cow<'a, str>,
    kind: u8,
    start_time_unix_nano: String,
    end_time_unix_nano: String,
    attributes: Vec<OtlpKeyValue<'a>>,
    status: OtlpStatus<'a>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OtlpScopeSpans<'a> {
    scope: OtlpScope<'a>,
    spans: Vec<OtlpSpan<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OtlpResourceSpans<'a> {
    resource: OtlpResource<'a>,
    scope_spans: [OtlpScopeSpans<'a>; 1],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OtlpTracesPayload<'a> {
    resource_spans: [OtlpResourceSpans<'a>; 1],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OtlpLogRecord<'a> {
    time_unix_nano: String,
    severity_number: u8,
    severity_text: &'a str,
    body: OtlpAnyValue<'a>,
    trace_id: &'a str,
    span_id: &'a str,
    attributes: Vec<OtlpKeyValue<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OtlpScopeLogs<'a> {
    scope: OtlpScope<'a>,
    log_records: Vec<OtlpLogRecord<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OtlpResourceLogs<'a> {
    resource: OtlpResource<'a>,
    scope_logs: [OtlpScopeLogs<'a>; 1],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OtlpLogsPayload<'a> {
    resource_logs: [OtlpResourceLogs<'a>; 1],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OtlpMetricDataPoint<'a> {
    time_unix_nano: String,
    as_double: f64,
    attributes: [OtlpKeyValue<'a>; 1],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OtlpGauge<'a> {
    data_points: Vec<OtlpMetricDataPoint<'a>>,
}

#[derive(Serialize)]
struct OtlpMetric<'a> {
    name: &'a str,
    unit: &'a str,
    gauge: OtlpGauge<'a>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OtlpScopeMetrics<'a> {
    scope: OtlpScope<'a>,
    metrics: Vec<OtlpMetric<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OtlpResourceMetrics<'a> {
    resource: OtlpResource<'a>,
    scope_metrics: [OtlpScopeMetrics<'a>; 1],
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct OtlpMetricsPayload<'a> {
    resource_metrics: [OtlpResourceMetrics<'a>; 1],
}

/// Suffix that files a client-cancelled span under its own operation name
/// (S9-05), so an aborted slow request neither feeds the real operation's
/// latency quantiles nor hides: it shows (and ranks) as its own row.
pub(crate) const CANCELLED_SUFFIX: &str = " [cancelled]";

fn build_traces_payload(spans: &[SpanRecord]) -> OtlpTracesPayload<'_> {
    let encoded_spans = spans
        .iter()
        .map(|s| {
            let name = if s.status == "cancelled" {
                Cow::Owned(format!("{}{CANCELLED_SUFFIX}", s.name))
            } else {
                Cow::Borrowed(s.name.as_str())
            };
            OtlpSpan {
                trace_id: s.trace_id.as_str(),
                span_id: s.span_id.as_str(),
                parent_span_id: s.parent_span_id.as_deref().unwrap_or(""),
                name,
                kind: match s.kind.as_str() {
                    "server" => 2,
                    "client" => 3,
                    "producer" => 4,
                    "consumer" => 5,
                    _ => 1,
                },
                start_time_unix_nano: s.start_unix_nano.to_string(),
                end_time_unix_nano: s
                    .start_unix_nano
                    .saturating_add((s.duration_ms * 1e6) as u64)
                    .to_string(),
                attributes: span_attributes(s, "otto.status", s.status.as_str()),
                status: OtlpStatus {
                    code: if s.status == "error" {
                        2
                    } else if s.status == "ok" {
                        1
                    } else {
                        0
                    },
                    message: if matches!(s.status.as_str(), "ok" | "error") {
                        ""
                    } else {
                        s.status.as_str()
                    },
                },
            }
        })
        .collect();
    OtlpTracesPayload {
        resource_spans: [OtlpResourceSpans {
            resource: otlp_resource(),
            scope_spans: [OtlpScopeSpans {
                scope: OtlpScope {
                    name: "otto.telemetry",
                    version: Some("1"),
                },
                spans: encoded_spans,
            }],
        }],
    }
}

fn build_errors_payload(spans: &[SpanRecord]) -> OtlpLogsPayload<'_> {
    let log_records = spans
        .iter()
        .filter(|s| s.status == "error")
        .map(|s| OtlpLogRecord {
            time_unix_nano: s.start_unix_nano.to_string(),
            severity_number: 17,
            severity_text: "ERROR",
            body: OtlpAnyValue::StringValue("operation.error"),
            trace_id: s.trace_id.as_str(),
            span_id: s.span_id.as_str(),
            attributes: span_attributes(s, "otto.operation", s.name.as_str()),
        })
        .collect();
    OtlpLogsPayload {
        resource_logs: [OtlpResourceLogs {
            resource: otlp_resource(),
            scope_logs: [OtlpScopeLogs {
                scope: OtlpScope {
                    name: "otto.telemetry",
                    version: None,
                },
                log_records,
            }],
        }],
    }
}

fn build_metrics_payload(points: &[ResourcePoint]) -> OtlpMetricsPayload<'_> {
    let mut cpu = Vec::new();
    let mut rss = Vec::new();
    let mut load = Vec::new();
    for point in points {
        let time = u64::try_from(point.timestamp)
            .unwrap_or(0)
            .saturating_mul(1_000_000_000)
            .to_string();
        let dp = |value: f64, t: String| OtlpMetricDataPoint {
            time_unix_nano: t,
            as_double: value,
            attributes: [OtlpKeyValue {
                key: "otto.process",
                value: OtlpAnyValue::StringValue(point.process.as_str()),
            }],
        };
        if let Some(value) = point.cpu_percent {
            cpu.push(dp(value, time.clone()));
        }
        if let Some(value) = point.rss_mb {
            rss.push(dp(value, time.clone()));
        }
        if let Some(value) = point.host_load {
            load.push(dp(value, time));
        }
    }
    let mut metrics = Vec::with_capacity(3);
    for (name, unit, data_points) in [
        ("otto.process.cpu", "%", cpu),
        ("otto.process.rss", "MiBy", rss),
        ("otto.host.load", "1", load),
    ] {
        if !data_points.is_empty() {
            metrics.push(OtlpMetric {
                name,
                unit,
                gauge: OtlpGauge { data_points },
            });
        }
    }
    OtlpMetricsPayload {
        resource_metrics: [OtlpResourceMetrics {
            resource: otlp_resource(),
            scope_metrics: [OtlpScopeMetrics {
                scope: OtlpScope {
                    name: "otto.resources",
                    version: None,
                },
                metrics,
            }],
        }],
    }
}

/// Direct OTLP/HTTP JSON serialization into a pre-sized buffer without
/// building an intermediate `Value` DOM or repeatedly reallocating.
pub(crate) fn traces_bytes(spans: &[SpanRecord]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(spans.len().saturating_mul(384).max(512));
    if serde_json::to_writer(&mut buf, &build_traces_payload(spans)).is_ok() {
        buf
    } else {
        Vec::new()
    }
}

pub(crate) fn errors_bytes(spans: &[SpanRecord]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(spans.len().saturating_mul(320).max(512));
    if serde_json::to_writer(&mut buf, &build_errors_payload(spans)).is_ok() {
        buf
    } else {
        Vec::new()
    }
}

pub(crate) fn metrics_bytes(points: &[ResourcePoint]) -> Vec<u8> {
    let mut buf = Vec::with_capacity(points.len().saturating_mul(192).max(512));
    if serde_json::to_writer(&mut buf, &build_metrics_payload(points)).is_ok() {
        buf
    } else {
        Vec::new()
    }
}

/// OTLP has no "cancelled" code: cancelled and unset both export as code 0
/// (Unset), so the Otto status also rides in `status.message` and the
/// `otto.status` attribute, which the trace drill-down reads back.
#[cfg(test)]
pub(crate) fn traces(spans: &[SpanRecord]) -> Value {
    serde_json::to_value(build_traces_payload(spans)).unwrap_or(Value::Null)
}

#[cfg(test)]
pub(crate) fn errors(spans: &[SpanRecord]) -> Value {
    serde_json::to_value(build_errors_payload(spans)).unwrap_or(Value::Null)
}

#[cfg(test)]
pub(crate) fn metrics(points: &[ResourcePoint]) -> Value {
    serde_json::to_value(build_metrics_payload(points)).unwrap_or(Value::Null)
}
/// Merge individually built OTLP log payloads (`spike` / `profile`) into one
/// `resourceLogs` POST, returning `(body, total_log_records)`.
pub(crate) fn batch_logs(bodies: &[Value]) -> (Value, u64) {
    let mut by_scope: std::collections::BTreeMap<String, Vec<Value>> =
        std::collections::BTreeMap::new();
    let mut count = 0u64;
    for body in bodies {
        let Some(rlogs) = body.get("resourceLogs").and_then(Value::as_array) else {
            continue;
        };
        for rl in rlogs {
            let Some(slogs) = rl.get("scopeLogs").and_then(Value::as_array) else {
                continue;
            };
            for sl in slogs {
                let scope = sl
                    .pointer("/scope/name")
                    .and_then(Value::as_str)
                    .unwrap_or("otto.telemetry")
                    .to_owned();
                if let Some(records) = sl.get("logRecords").and_then(Value::as_array) {
                    count += records.len() as u64;
                    by_scope
                        .entry(scope)
                        .or_default()
                        .extend(records.iter().cloned());
                }
            }
        }
    }
    let scope_logs: Vec<Value> = by_scope
        .into_iter()
        .map(|(name, records)| json!({"scope": {"name": name}, "logRecords": records}))
        .collect();
    (
        json!({"resourceLogs":[{"resource":resource(),"scopeLogs":scope_logs}]}),
        count,
    )
}
pub(crate) fn spike(point: &ResourcePoint) -> Value {
    json!({"resourceLogs":[{"resource":resource(),"scopeLogs":[{"scope":{"name":"otto.resources"},"logRecords":[{"timeUnixNano":now_nanos().to_string(),"severityNumber":13,"severityText":"WARN","body":{"stringValue":"resource.spike"},"attributes":[{"key":"otto.process","value":{"stringValue":point.process}},{"key":"otto.cpu.percent","value":{"doubleValue":point.cpu_percent.unwrap_or_default()}},{"key":"otto.rss.mb","value":{"doubleValue":point.rss_mb.unwrap_or_default()}}]}]}]}]})
}

pub(crate) fn profile(profile: &crate::NativeProfile) -> Value {
    json!({"resourceLogs":[{"resource":resource(),"scopeLogs":[{"scope":{"name":"otto.profiles"},"logRecords":[{"timeUnixNano":now_nanos().to_string(),"severityNumber":9,"severityText":"INFO","body":{"stringValue":"profile.captured"},"attributes":[{"key":"otto.profile.format","value":{"stringValue":profile.format}},{"key":"otto.profile.duration_seconds","value":{"intValue":profile.duration_seconds.to_string()}},{"key":"otto.profile.frame_count","value":{"intValue":profile.frames.len().to_string()}}]}]}]}]})
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    #[test]
    fn attributes_encode_booleans_as_bool_value() {
        let mut attrs = BTreeMap::new();
        attrs.insert("flag_true".to_string(), Value::Bool(true));
        attrs.insert("flag_false".to_string(), Value::Bool(false));
        let span = SpanRecord {
            trace_id: "t1".into(),
            span_id: "s1".into(),
            parent_span_id: None,
            name: "op".into(),
            kind: "internal".into(),
            component: "test".into(),
            start_unix_nano: 1,
            duration_ms: 1.0,
            status: "ok".into(),
            attributes: attrs,
        };
        let encoded = attributes(&span);
        assert!(encoded
            .iter()
            .any(|a| a["key"] == "flag_true" && a["value"] == json!({"boolValue": true})));
        assert!(encoded
            .iter()
            .any(|a| a["key"] == "flag_false" && a["value"] == json!({"boolValue": false})));
    }

    #[test]
    fn metrics_handles_negative_and_overflowing_timestamps_without_panicking() {
        let points = vec![
            ResourcePoint {
                timestamp: -10,
                process: "ottod".into(),
                cpu_percent: Some(1.0),
                rss_mb: None,
                host_load: None,
            },
            ResourcePoint {
                timestamp: i64::MAX,
                process: "ottod".into(),
                cpu_percent: Some(2.0),
                rss_mb: None,
                host_load: None,
            },
        ];
        let payload = metrics(&points);
        let dps = payload["resourceMetrics"][0]["scopeMetrics"][0]["metrics"][0]["gauge"]
            ["dataPoints"]
            .as_array()
            .unwrap();
        assert_eq!(dps[0]["timeUnixNano"], "0");
        assert_eq!(dps[1]["timeUnixNano"], u64::MAX.to_string());
    }
}
