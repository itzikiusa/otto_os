//! Probe body parsers. Every format ends up as a flat list of [`Sample`]s
//! (metric name + labels + f64) plus optional pod-level string labels (JSON
//! `label` mappings — build version, commit…) that the collector attaches to
//! every sample of that pod for the cycle.
//!
//! The prometheus parser is a tolerant line parser (counter / gauge /
//! histogram / summary all look the same on the wire); bad lines are counted
//! in `parse_errors` and skipped, non-finite values are dropped, and the
//! series cap (`SERIES_CAP`, spec "Cardinality guard") stops the parse.

use std::collections::BTreeMap;

use serde_json::Value;

use super::probes::{glob_match, Mapping, Unit};

/// Spec: at most this many distinct series per pod per cycle.
pub const SERIES_CAP: usize = 1500;

#[derive(Debug, Clone, PartialEq)]
pub struct Sample {
    pub metric: String,
    pub labels: BTreeMap<String, String>,
    pub value: f64,
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Parsed {
    pub samples: Vec<Sample>,
    /// Pod-level labels from JSON `label` mappings.
    pub labels: BTreeMap<String, String>,
    pub parse_errors: u32,
    pub capped: bool,
}

fn name_selected(name: &str, include: &[String], exclude: &[String]) -> bool {
    let inc = include.is_empty() || include.iter().any(|g| glob_match(g, name));
    inc && !exclude.iter().any(|g| glob_match(g, name))
}

/// Parse one `{k="v",…}` label block (the slice between the braces).
/// Handles `\"`, `\\` and `\n` escapes; returns `None` on malformed input.
fn parse_labels(s: &str) -> Option<BTreeMap<String, String>> {
    let mut out = BTreeMap::new();
    let b = s.as_bytes();
    let mut i = 0usize;
    loop {
        while i < b.len() && matches!(b[i], b' ' | b',') {
            i += 1;
        }
        if i >= b.len() {
            return Some(out);
        }
        let ks = i;
        while i < b.len() && b[i] != b'=' {
            i += 1;
        }
        if i >= b.len() {
            return None;
        }
        let key = s[ks..i].trim();
        i += 1; // '='
        if i >= b.len() || b[i] != b'"' {
            return None;
        }
        i += 1; // opening '"'
        let vs = i;
        let mut unescaped: Option<String> = None;
        loop {
            if i >= b.len() {
                return None;
            }
            match b[i] {
                b'\\' => {
                    let buf = unescaped.get_or_insert_with(|| String::from(&s[vs..i]));
                    i += 1;
                    if i >= b.len() {
                        return None;
                    }
                    if b[i] == b'n' {
                        buf.push('\n');
                        i += 1;
                    } else {
                        let ch = s[i..].chars().next()?;
                        buf.push(ch);
                        i += ch.len_utf8();
                    }
                }
                b'"' => break,
                _ => {
                    if let Some(buf) = unescaped.as_mut() {
                        let ch = s[i..].chars().next()?;
                        buf.push(ch);
                        i += ch.len_utf8();
                    } else {
                        i += 1;
                    }
                }
            }
        }
        let val = unescaped.unwrap_or_else(|| s[vs..i].to_owned());
        i += 1; // closing '"'
        if key.is_empty() {
            return None;
        }
        out.insert(key.to_owned(), val);
    }
}

/// Parse a prometheus text-format body. `include`/`exclude` are series-name
/// globs (empty include = all); `cap` bounds the number of samples. When a
/// body overflows the cap, histogram `_bucket` series are dropped FIRST —
/// they are the bulk of any exporter with per-path labels, and Go's
/// exporter lists them before `http_requests_total`, so a plain "first N
/// lines" cap silently lost the request counter on every busy service.
pub fn parse_prometheus(text: &str, include: &[String], exclude: &[String], cap: usize) -> Parsed {
    let mut p = parse_prometheus_all(text, include, exclude, cap.saturating_mul(6).max(cap));
    if p.samples.len() > cap {
        p.capped = true;
        // Tiers: plain counters / gauges (`http_requests_total`, `up`,
        // `process_*`) → histogram `_count` / `_sum` → `_bucket`. An API
        // gateway with hundreds of paths has thousands of `_count`/`_sum`
        // lines that would otherwise bury the request counter.
        let tier = |m: &str| -> u8 {
            if m.ends_with("_bucket") {
                2
            } else if m.ends_with("_count") || m.ends_with("_sum") {
                1
            } else {
                0
            }
        };
        let mut all: Vec<Sample> = std::mem::take(&mut p.samples);
        all.sort_by_key(|s| tier(&s.metric)); // stable: file order within a tier
        all.truncate(cap);
        p.samples = all;
    }
    p
}

/// Find the byte index of the closing `}` of a Prometheus label list,
/// ignoring `}` characters inside double-quoted label values (handling `\"`
/// and `\\` escapes).
fn find_labels_close(body: &str) -> Option<usize> {
    let mut in_quotes = false;
    let mut escaped = false;
    for (idx, b) in body.bytes().enumerate() {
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

fn parse_prometheus_all(
    text: &str,
    include: &[String],
    exclude: &[String],
    hard_cap: usize,
) -> Parsed {
    let mut p = Parsed::default();
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if p.samples.len() >= hard_cap {
            p.capped = true;
            break;
        }
        // name[{labels}] value [timestamp]
        let (name, rest) = match line.find(|c: char| c == '{' || c.is_whitespace()) {
            Some(idx) => (&line[..idx], &line[idx..]),
            None => {
                p.parse_errors += 1;
                continue;
            }
        };
        if name.is_empty() {
            p.parse_errors += 1;
            continue;
        }
        let (labels, tail) = if let Some(body) = rest.strip_prefix('{') {
            match find_labels_close(body) {
                Some(end) => match parse_labels(&body[..end]) {
                    Some(l) => (l, &body[end + 1..]),
                    None => {
                        p.parse_errors += 1;
                        continue;
                    }
                },
                None => {
                    p.parse_errors += 1;
                    continue;
                }
            }
        } else {
            (BTreeMap::new(), rest)
        };
        let mut parts = tail.split_whitespace();
        let value = match parts.next().map(parse_prom_float) {
            Some(Some(v)) => v,
            _ => {
                p.parse_errors += 1;
                continue;
            }
        };
        // A trailing timestamp is allowed; anything beyond is malformed.
        if parts.next().is_some() && parts.next().is_some() {
            p.parse_errors += 1;
            continue;
        }
        if !name_selected(name, include, exclude) {
            continue;
        }
        if !value.is_finite() {
            continue;
        }
        p.samples.push(Sample {
            metric: name.to_string(),
            labels,
            value,
        });
    }
    p
}

fn parse_prom_float(s: &str) -> Option<f64> {
    match s {
        "+Inf" | "Inf" => Some(f64::INFINITY),
        "-Inf" => Some(f64::NEG_INFINITY),
        "NaN" | "nan" => Some(f64::NAN),
        _ => s.parse::<f64>().ok(),
    }
}

/// Walk a dotted path (`a.b.0.c`); numeric segments index arrays.
fn json_path<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    let mut cur = v;
    for seg in path.split('.') {
        cur = match cur {
            Value::Object(m) => m.get(seg)?,
            Value::Array(a) => a.get(seg.parse::<usize>().ok()?)?,
            _ => return None,
        };
    }
    Some(cur)
}

/// Apply JSON mappings to a body. A mapping whose path is missing or whose
/// value does not parse under its unit counts as one parse error.
pub fn parse_json(body: &str, mappings: &[Mapping]) -> Parsed {
    parse_json_report(body, mappings, |_| {})
}

pub(super) fn parse_json_report(
    body: &str,
    mappings: &[Mapping],
    mut failed: impl FnMut(&str),
) -> Parsed {
    let mut p = Parsed::default();
    let root: Value = match serde_json::from_str(body) {
        Ok(v) => v,
        Err(_) => {
            p.parse_errors += 1;
            for m in mappings {
                failed(&m.field);
            }
            return p;
        }
    };
    for m in mappings {
        let Some(v) = json_path(&root, &m.field) else {
            failed(&m.field);
            p.parse_errors += 1;
            continue;
        };
        if let Some(label) = &m.label {
            let s = match v {
                Value::String(s) => s.clone(),
                Value::Null => String::new(),
                other => other.to_string(),
            };
            p.labels.insert(label.clone(), s);
        }
        if let Some(metric) = &m.metric {
            match parse_unit(v, &m.unit) {
                Some(value) => p.samples.push(Sample {
                    metric: metric.clone(),
                    labels: BTreeMap::new(),
                    value,
                }),
                None => {
                    failed(&m.field);
                    p.parse_errors += 1;
                }
            }
        }
    }
    p
}

/// Labels the dashboard actually reads. Everything else (`path`, `method`,
/// `service`, `handler`…) is folded away at ingest: an API gateway exports a
/// series per path × method × status, and storing those verbatim was ~1500
/// rows per pod per cycle — 10M rows an hour — which is what made the
/// workloads query take seconds. Sums of monotonic counters stay monotonic,
/// so the `max − min` rate math is unchanged.
pub const KEEP_LABELS: [&str; 4] = ["code", "status", "status_code", "le"];
/// Route-identifying labels, normalised to `path` when `request_labels` is on
/// (Go exporters say `path`/`handler`, Spring says `uri`, others `route`).
pub const PATH_LABELS: [&str; 4] = ["path", "handler", "route", "uri"];

/// Collapse samples onto [`KEEP_LABELS`], summing values that land on the
/// same (metric, labels) key. Order of first appearance is preserved.
pub fn collapse_labels(samples: Vec<Sample>) -> Vec<Sample> {
    collapse_labels_with(samples, false)
}

/// [`collapse_labels`], optionally keeping `path` + `method` on the request
/// counters and latency sum/count series (see
/// [`super::fleet::keeps_request_labels`]) — histogram buckets are always
/// collapsed, they are the bulk of any per-route exporter.
pub fn collapse_labels_with(samples: Vec<Sample>, request_labels: bool) -> Vec<Sample> {
    use std::collections::hash_map::Entry;
    let mut index: std::collections::HashMap<(String, BTreeMap<String, String>), usize> =
        std::collections::HashMap::with_capacity(samples.len().min(256));
    let mut out: Vec<Sample> = Vec::with_capacity(samples.len().min(256));
    for s in samples {
        let keep_req = request_labels && super::fleet::keeps_request_labels(&s.metric);
        let mut kept: BTreeMap<String, String> = BTreeMap::new();
        for (k, v) in s.labels {
            if KEEP_LABELS.contains(&k.as_str()) || (keep_req && k == "method") {
                kept.insert(k, v);
            } else if keep_req && PATH_LABELS.contains(&k.as_str()) {
                // First path-like label wins (an exporter rarely sets two).
                kept.entry("path".to_string()).or_insert(v);
            }
        }
        match index.entry((s.metric, kept)) {
            Entry::Occupied(e) => out[*e.get()].value += s.value,
            Entry::Vacant(e) => {
                let (metric, labels) = e.key();
                let idx = out.len();
                out.push(Sample {
                    metric: metric.clone(),
                    labels: labels.clone(),
                    value: s.value,
                });
                e.insert(idx);
            }
        }
    }
    out
}

/// Health probe: `up` (1 on 2xx) + the raw `http_status`.
pub fn parse_health(status: u16) -> Parsed {
    let up = if (200..300).contains(&status) {
        1.0
    } else {
        0.0
    };
    Parsed {
        samples: vec![
            Sample {
                metric: "up".into(),
                labels: BTreeMap::new(),
                value: up,
            },
            Sample {
                metric: "http_status".into(),
                labels: BTreeMap::new(),
                value: f64::from(status),
            },
        ],
        ..Parsed::default()
    }
}

/// Split `"27 MB"` / `"512Mi"` / `"1.5GiB"` into (number, lowercase suffix).
fn split_num_suffix(s: &str) -> Option<(f64, String)> {
    let t = s.trim();
    let end = t
        .char_indices()
        .find(|(_, c)| !(c.is_ascii_digit() || *c == '.' || *c == '-' || *c == '+'))
        .map(|(i, _)| i)
        .unwrap_or(t.len());
    let num: f64 = t[..end].parse().ok()?;
    Some((num, t[end..].trim().to_ascii_lowercase()))
}

/// Convert a JSON value under a [`Unit`]. Human byte suffixes are treated as
/// binary multiples whether spelled `MB` or `MiB` (the Go runtime prints
/// `"27 MB"` for 27·2²⁰); durations accept `1h2m3s`, `250ms`, bare seconds.
pub fn parse_unit(raw: &Value, unit: &Unit) -> Option<f64> {
    let val = match unit {
        Unit::Number | Unit::Bytes => match raw {
            Value::Number(n) => n.as_f64(),
            Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
            Value::String(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        },
        Unit::Percent => match raw {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => s.trim().trim_end_matches('%').trim().parse::<f64>().ok(),
            _ => None,
        },
        Unit::BytesHuman => match raw {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => {
                let (n, suf) = split_num_suffix(s)?;
                let mult: f64 = match suf.as_str() {
                    "" | "b" => 1.0,
                    "k" | "kb" | "ki" | "kib" => 1024.0,
                    "m" | "mb" | "mi" | "mib" => 1024.0 * 1024.0,
                    "g" | "gb" | "gi" | "gib" => 1024.0 * 1024.0 * 1024.0,
                    "t" | "tb" | "ti" | "tib" => 1024.0 * 1024.0 * 1024.0 * 1024.0,
                    _ => return None,
                };
                Some(n * mult)
            }
            _ => None,
        },
        Unit::DurationHuman => match raw {
            Value::Number(n) => n.as_f64(),
            Value::String(s) => parse_duration_secs(s),
            _ => None,
        },
    };
    val.filter(|v| v.is_finite())
}

fn parse_duration_secs(s: &str) -> Option<f64> {
    let t = s.trim();
    if let Ok(v) = t.parse::<f64>() {
        return Some(v);
    }
    let mut total = 0.0;
    let mut num = String::new();
    let mut unit = String::new();
    let mut any = false;
    let flush = |num: &mut String, unit: &mut String, total: &mut f64| -> Option<()> {
        if num.is_empty() {
            return if unit.is_empty() { Some(()) } else { None };
        }
        let n: f64 = num.parse().ok()?;
        let m = match unit.as_str() {
            "h" => 3600.0,
            "m" => 60.0,
            "s" => 1.0,
            "ms" => 0.001,
            "us" | "µs" => 0.000_001,
            "ns" => 0.000_000_001,
            _ => return None,
        };
        *total += n * m;
        num.clear();
        unit.clear();
        Some(())
    };
    for c in t.chars() {
        if c.is_ascii_digit() || c == '.' {
            if !unit.is_empty() {
                flush(&mut num, &mut unit, &mut total)?;
            }
            num.push(c);
            any = true;
        } else if c.is_alphabetic() || c == 'µ' {
            unit.push(c);
        } else if c.is_whitespace() {
            continue;
        } else {
            return None;
        }
    }
    flush(&mut num, &mut unit, &mut total)?;
    if any {
        Some(total)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn prometheus_counter_gauge_histogram_with_labels_and_escapes() {
        let t = r#"# HELP http_requests_total x
# TYPE http_requests_total counter
http_requests_total{method="GET",path="/a\"b",code="200"} 1027 1395066363000
http_requests_total{method="POST"} 3
http_request_duration_seconds_bucket{le="0.1"} 5
http_request_duration_seconds_bucket{le="+Inf"} 9
http_request_duration_seconds_sum 1.5
http_request_duration_seconds_count 9
go_goroutines 84
bad line here
nan_metric NaN
"#;
        let p = parse_prometheus(t, &["http_*".into()], &[], SERIES_CAP);
        assert_eq!(p.parse_errors, 1);
        assert!(p.samples.iter().all(|s| s.metric.starts_with("http_")));
        let get = p
            .samples
            .iter()
            .find(|s| s.labels.get("method").map(String::as_str) == Some("GET"))
            .unwrap();
        assert_eq!(get.value, 1027.0);
        assert_eq!(get.labels["path"], "/a\"b");
        assert_eq!(get.labels["code"], "200");
        assert!(p
            .samples
            .iter()
            .any(|s| s.metric == "http_request_duration_seconds_bucket"
                && s.labels["le"] == "+Inf"
                && s.value == 9.0));
        let p2 = parse_prometheus(t, &[], &["*_bucket".into()], SERIES_CAP);
        assert!(!p2.samples.iter().any(|s| s.metric.ends_with("_bucket")));
        assert!(!p2.samples.iter().any(|s| s.value.is_nan()), "NaN dropped");
        assert!(p2
            .samples
            .iter()
            .any(|s| s.metric == "go_goroutines" && s.value == 84.0));
        assert!(!p2.capped);
    }

    #[test]
    fn prometheus_cap() {
        let mut t = String::new();
        for i in 0..600 {
            t.push_str(&format!("m{{i=\"{i}\"}} 1\n"));
        }
        let p = parse_prometheus(&t, &[], &[], 500);
        assert_eq!(p.samples.len(), 500);
        assert!(p.capped);
    }

    #[test]
    fn prometheus_cap_drops_buckets_before_counters() {
        // Go exporter order: buckets (many) come before http_requests_total.
        let mut t = String::new();
        for i in 0..40 {
            for le in ["0.1", "0.5", "1", "+Inf"] {
                t.push_str(&format!(
                    "http_request_duration_seconds_bucket{{path=\"/p{i}\",le=\"{le}\"}} 1\n"
                ));
            }
        }
        // …then per-path _count / _sum (an API gateway has hundreds of paths)…
        for i in 0..40 {
            t.push_str(&format!(
                "http_request_duration_seconds_count{{path=\"/p{i}\"}} 9\n"
            ));
            t.push_str(&format!(
                "http_request_duration_seconds_sum{{path=\"/p{i}\"}} 1.5\n"
            ));
        }
        // …and only then the request counter.
        for i in 0..40 {
            t.push_str(&format!(
                "http_requests_total{{path=\"/p{i}\",code=\"200\"}} 5\n"
            ));
        }
        let p = parse_prometheus(&t, &[], &[], 100);
        assert!(p.capped);
        assert_eq!(p.samples.len(), 100);
        assert_eq!(
            p.samples
                .iter()
                .filter(|s| s.metric == "http_requests_total")
                .count(),
            40,
            "tier 0 kept whole"
        );
        assert_eq!(
            p.samples
                .iter()
                .filter(|s| s.metric.ends_with("_count") || s.metric.ends_with("_sum"))
                .count(),
            60,
            "tier 1 fills the rest"
        );
        assert_eq!(
            p.samples
                .iter()
                .filter(|s| s.metric.ends_with("_bucket"))
                .count(),
            0,
            "buckets go first"
        );
    }

    #[test]
    fn prometheus_malformed_labels_counted() {
        let p = parse_prometheus(
            "a{x=\"unterminated} 1\nb{=\"v\"} 2\nc{x=\"v\" 3\n",
            &[],
            &[],
            10,
        );
        assert_eq!(p.samples.len(), 0);
        assert_eq!(p.parse_errors, 3);
    }

    #[test]
    fn json_report_marks_unreadable_fields_and_preserves_valid_samples() {
        let mappings = ["payload.size", "missing", "ok"].map(|name| Mapping {
            field: name.to_owned(),
            metric: Some(name.to_owned()),
            label: None,
            unit: Unit::Number,
        });
        let mut failed = Vec::new();
        let parsed = parse_json_report("{", &mappings, |key| failed.push(key.to_owned()));
        assert_eq!(failed, ["payload.size", "missing", "ok"]);
        assert_eq!(parsed.parse_errors, 1);
        failed.clear();
        let parsed = parse_json_report(r#"{"payload":{"size":"oops"},"ok":0}"#, &mappings, |key| {
            failed.push(key.to_owned())
        });
        assert_eq!(failed, ["payload.size", "missing"]);
        assert_eq!(parsed.parse_errors, 2);
        assert_eq!(parsed.samples.len(), 1);
        assert_eq!(parsed.samples[0].value, 0.0);
    }

    #[test]
    fn json_mappings_units_and_labels() {
        let body = r#"{"build_info":{"version":"5.02.25","commit":"c0c4dce"},"go_routines_num":88,"memory_stats":{"alloc":"12 MB","sys":"27 MB","total_alloc":"10729 MB"},"vcpu":16,"arr":[{"v":7}]}"#;
        let m = |f: &str, metric: Option<&str>, label: Option<&str>, unit: Unit| Mapping {
            field: f.into(),
            metric: metric.map(String::from),
            label: label.map(String::from),
            unit,
        };
        let p = parse_json(
            body,
            &[
                m(
                    "memory_stats.sys",
                    Some("mem_sys_bytes"),
                    None,
                    Unit::BytesHuman,
                ),
                m("go_routines_num", Some("goroutines"), None, Unit::Number),
                m("build_info.version", None, Some("version"), Unit::Number),
                m("arr.0.v", Some("arr_v"), None, Unit::Number),
                m("nope.x", Some("x"), None, Unit::Number),
            ],
        );
        assert_eq!(
            p.samples
                .iter()
                .find(|s| s.metric == "mem_sys_bytes")
                .unwrap()
                .value,
            27.0 * 1024.0 * 1024.0
        );
        assert_eq!(
            p.samples
                .iter()
                .find(|s| s.metric == "goroutines")
                .unwrap()
                .value,
            88.0
        );
        assert_eq!(
            p.samples
                .iter()
                .find(|s| s.metric == "arr_v")
                .unwrap()
                .value,
            7.0
        );
        assert_eq!(p.labels["version"], "5.02.25");
        assert_eq!(p.parse_errors, 1);
        assert_eq!(parse_json("not json", &[]).parse_errors, 1);
    }

    #[test]
    fn units() {
        assert_eq!(
            parse_unit(&json!("1.5 GiB"), &Unit::BytesHuman),
            Some(1.5 * 1073741824.0)
        );
        assert_eq!(
            parse_unit(&json!("512Mi"), &Unit::BytesHuman),
            Some(512.0 * 1048576.0)
        );
        assert_eq!(
            parse_unit(&json!("2GB"), &Unit::BytesHuman),
            Some(2.0 * 1073741824.0)
        );
        assert_eq!(parse_unit(&json!("1024"), &Unit::BytesHuman), Some(1024.0));
        assert_eq!(parse_unit(&json!(4096), &Unit::BytesHuman), Some(4096.0));
        assert_eq!(parse_unit(&json!("3 parsecs"), &Unit::BytesHuman), None);
        assert_eq!(
            parse_unit(&json!("1m30s"), &Unit::DurationHuman),
            Some(90.0)
        );
        assert_eq!(
            parse_unit(&json!("250ms"), &Unit::DurationHuman),
            Some(0.25)
        );
        assert_eq!(parse_unit(&json!("1h"), &Unit::DurationHuman), Some(3600.0));
        assert_eq!(parse_unit(&json!("12"), &Unit::DurationHuman), Some(12.0));
        assert_eq!(parse_unit(&json!("45%"), &Unit::Percent), Some(45.0));
        assert_eq!(parse_unit(&json!(true), &Unit::Number), Some(1.0));
        assert_eq!(parse_unit(&json!("x"), &Unit::Number), None);
        assert_eq!(parse_unit(&json!(null), &Unit::Number), None);
    }

    #[test]
    fn collapse_sums_across_dropped_labels_and_keeps_code_and_le() {
        let mk = |m: &str, l: &[(&str, &str)], v: f64| Sample {
            metric: m.into(),
            labels: l
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            value: v,
        };
        let out = collapse_labels(vec![
            mk(
                "http_requests_total",
                &[("path", "/a"), ("method", "GET"), ("code", "200")],
                5.0,
            ),
            mk(
                "http_requests_total",
                &[("path", "/b"), ("method", "POST"), ("code", "200")],
                7.0,
            ),
            mk(
                "http_requests_total",
                &[("path", "/b"), ("code", "500")],
                1.0,
            ),
            mk(
                "http_request_duration_seconds_bucket",
                &[("path", "/a"), ("le", "0.1")],
                3.0,
            ),
            mk(
                "http_request_duration_seconds_bucket",
                &[("path", "/b"), ("le", "0.1")],
                4.0,
            ),
            mk("up", &[], 1.0),
        ]);
        assert_eq!(out.len(), 4);
        assert_eq!(out[0].labels.len(), 1);
        assert_eq!(out[0].labels["code"], "200");
        assert_eq!(out[0].value, 12.0);
        assert_eq!(out[1].labels["code"], "500");
        assert_eq!(out[2].labels["le"], "0.1");
        assert_eq!(out[2].value, 7.0);
        assert_eq!(out[3].metric, "up");
    }

    #[test]
    fn collapse_keeps_path_and_method_only_when_asked_and_never_on_buckets() {
        let mk = |m: &str, l: &[(&str, &str)], v: f64| Sample {
            metric: m.into(),
            labels: l
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
            value: v,
        };
        let out = collapse_labels_with(
            vec![
                mk(
                    "http_requests_total",
                    &[("path", "/a"), ("method", "GET"), ("code", "200")],
                    5.0,
                ),
                mk(
                    "http_requests_total",
                    &[("path", "/a"), ("method", "GET"), ("code", "200")],
                    2.0,
                ),
                mk(
                    "http_server_requests_seconds_count",
                    &[("uri", "/b"), ("method", "POST"), ("status", "200")],
                    7.0,
                ),
                mk(
                    "http_request_duration_seconds_bucket",
                    &[("path", "/a"), ("le", "0.1")],
                    3.0,
                ),
                mk(
                    "http_request_duration_seconds_bucket",
                    &[("path", "/b"), ("le", "0.1")],
                    4.0,
                ),
                mk("mem_sys_bytes", &[("path", "/x")], 1.0),
            ],
            true,
        );
        assert_eq!(out.len(), 4);
        assert_eq!(out[0].labels["path"], "/a");
        assert_eq!(out[0].labels["method"], "GET");
        assert_eq!(out[0].value, 7.0, "same route sums");
        assert_eq!(out[1].labels["path"], "/b", "uri is normalised to path");
        assert_eq!(out[1].labels["status"], "200");
        assert_eq!(out[2].metric, "http_request_duration_seconds_bucket");
        assert_eq!(out[2].labels.len(), 1, "buckets stay collapsed to le");
        assert_eq!(out[2].value, 7.0);
        assert!(out[3].labels.is_empty(), "gauges never keep a path");
    }

    #[test]
    fn health_probe() {
        let p = parse_health(503);
        assert!(p.samples.iter().any(|s| s.metric == "up" && s.value == 0.0));
        assert!(p
            .samples
            .iter()
            .any(|s| s.metric == "http_status" && s.value == 503.0));
        assert!(parse_health(200)
            .samples
            .iter()
            .any(|s| s.metric == "up" && s.value == 1.0));
    }

    #[test]
    fn prometheus_labels_with_braces_in_quoted_values_parse_cleanly() {
        let body = "http_requests_total{uri=\"/api/v1/users/{id}\",status=\"200\"} 42\n\
                    http_requests_total{msg=\"escaped \\\"}\\\" brace\",status=\"500\"} 3\n";
        let p = parse_prometheus(body, &[], &[], 100);
        assert_eq!(p.parse_errors, 0);
        assert_eq!(p.samples.len(), 2);
        assert_eq!(p.samples[0].labels["uri"], "/api/v1/users/{id}");
        assert_eq!(p.samples[0].value, 42.0);
        assert_eq!(p.samples[1].labels["msg"], "escaped \"}\" brace");
        assert_eq!(p.samples[1].value, 3.0);
    }

    #[test]
    fn parse_unit_rejects_non_finite_values() {
        assert_eq!(
            parse_unit(&Value::String("NaN".into()), &Unit::Number),
            None
        );
        assert_eq!(
            parse_unit(&Value::String("inf%".into()), &Unit::Percent),
            None
        );
        assert_eq!(
            parse_unit(&Value::String("-inf".into()), &Unit::DurationHuman),
            None
        );
        assert_eq!(
            parse_unit(&Value::String("1e308GiB".into()), &Unit::BytesHuman),
            None
        );
        assert_eq!(
            parse_unit(&Value::String("42.5%".into()), &Unit::Percent),
            Some(42.5)
        );
    }

    #[test]
    fn perf_guard_collapse_labels_with_preserves_order_and_sums_duplicates() {
        let mut samples = Vec::new();
        for i in 0..500 {
            let mut labels = BTreeMap::new();
            labels.insert(
                "status".into(),
                if i % 2 == 0 { "200" } else { "500" }.into(),
            );
            labels.insert("instance".into(), format!("pod-{i}")); // dropped label -> collapses!
            samples.push(Sample {
                metric: "http_requests_total".into(),
                labels,
                value: 1.0,
            });
        }
        let collapsed = collapse_labels_with(samples, false);
        assert_eq!(collapsed.len(), 2);
        assert_eq!(collapsed[0].labels["status"], "200");
        assert_eq!(collapsed[0].value, 250.0);
        assert_eq!(collapsed[1].labels["status"], "500");
        assert_eq!(collapsed[1].value, 250.0);
    }
}
