//! OTLP/HTTP JSON encoding. All content reaches here through typed allowlists.
use crate::{now_nanos, ResourcePoint, SpanRecord};
use serde_json::{json, Value};
fn resource() -> Value {
    json!({"attributes":[{"key":"service.name","value":{"stringValue":"otto"}}]})
}
fn attributes(s: &SpanRecord) -> Vec<Value> {
    let mut out = vec![json!({"key":"otto.component","value":{"stringValue":s.component}})];
    out.extend(s.attributes.iter().map(|(k, v)| {
        let value = if let Some(s) = v.as_str() {
            json!({"stringValue": s})
        } else if let Some(i) = v.as_i64() {
            json!({"intValue": i.to_string()})
        } else if let Some(u) = v.as_u64() {
            json!({"intValue": u.to_string()})
        } else {
            json!({"doubleValue": v.as_f64().unwrap_or(0.0)})
        };
        json!({"key": k, "value": value})
    }));
    out
}
/// Suffix that files a client-cancelled span under its own operation name
/// (S9-05), so an aborted slow request neither feeds the real operation's
/// latency quantiles nor hides: it shows (and ranks) as its own row.
pub(crate) const CANCELLED_SUFFIX: &str = " [cancelled]";
/// OTLP has no "cancelled" code: cancelled and unset both export as code 0
/// (Unset), so the Otto status also rides in `status.message` and the
/// `otto.status` attribute, which the trace drill-down reads back.
pub(crate) fn traces(spans: &[SpanRecord]) -> Value {
    json!({"resourceSpans":[{"resource":resource(),"scopeSpans":[{"scope":{"name":"otto.telemetry","version":"1"},"spans":spans.iter().map(|s|{
        let mut attrs=attributes(s);
        attrs.push(json!({"key":"otto.status","value":{"stringValue":s.status}}));
        let name=if s.status=="cancelled"{format!("{}{CANCELLED_SUFFIX}",s.name)}else{s.name.clone()};
        json!({
        "traceId":s.trace_id,"spanId":s.span_id,"parentSpanId":s.parent_span_id.as_deref().unwrap_or(""),"name":name,
        "kind":match s.kind.as_str(){"server"=>2,"client"=>3,"producer"=>4,"consumer"=>5,_=>1},
        "startTimeUnixNano":s.start_unix_nano.to_string(),"endTimeUnixNano":s.start_unix_nano.saturating_add((s.duration_ms*1e6)as u64).to_string(),
        "attributes":attrs,"status":{"code":if s.status=="error"{2}else if s.status=="ok"{1}else{0},"message":if matches!(s.status.as_str(),"ok"|"error"){""}else{s.status.as_str()}}
    })}).collect::<Vec<_>>()}]}]})
}
pub(crate) fn errors(spans: &[SpanRecord]) -> Value {
    let records: Vec<Value> = spans
        .iter()
        .filter(|s| s.status == "error")
        .map(|s| {
            let mut attrs = attributes(s);
            attrs.push(json!({"key":"otto.operation","value":{"stringValue":s.name}}));
            json!({
                "timeUnixNano": s.start_unix_nano.to_string(),
                "severityNumber": 17,
                "severityText": "ERROR",
                "body": {"stringValue": "operation.error"},
                "traceId": s.trace_id,
                "spanId": s.span_id,
                "attributes": attrs
            })
        })
        .collect();
    json!({"resourceLogs":[{"resource":resource(),"scopeLogs":[{"scope":{"name":"otto.telemetry"},"logRecords":records}]}]})
}
pub(crate) fn metrics(points: &[ResourcePoint]) -> Value {
    let mut cpu = Vec::new();
    let mut rss = Vec::new();
    let mut load = Vec::new();
    for point in points {
        let time = ((point.timestamp as u64) * 1_000_000_000).to_string();
        let dp = |value: f64| {
            json!({
                "timeUnixNano": &time,
                "asDouble": value,
                "attributes": [{"key": "otto.process", "value": {"stringValue": point.process}}]
            })
        };
        if let Some(value) = point.cpu_percent {
            cpu.push(dp(value));
        }
        if let Some(value) = point.rss_mb {
            rss.push(dp(value));
        }
        if let Some(value) = point.host_load {
            load.push(dp(value));
        }
    }
    let mut metrics = Vec::with_capacity(3);
    for (name, unit, data_points) in [
        ("otto.process.cpu", "%", cpu),
        ("otto.process.rss", "MiBy", rss),
        ("otto.host.load", "1", load),
    ] {
        if !data_points.is_empty() {
            metrics.push(json!({
                "name": name,
                "unit": unit,
                "gauge": {"dataPoints": data_points}
            }));
        }
    }
    json!({"resourceMetrics":[{"resource":resource(),"scopeMetrics":[{"scope":{"name":"otto.resources"},"metrics":metrics}]}]})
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
