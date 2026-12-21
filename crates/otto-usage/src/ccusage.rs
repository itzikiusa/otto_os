//! Opt-in cross-check against [ccusage](https://github.com/ryoppippi/ccusage).
//!
//! Only on explicit request, compare a version-checked, sandboxed local
//! installation with Otto’s usage for the same dates.

mod runner;
pub use runner::run;

use std::collections::BTreeMap;
use std::time::Duration;

use serde_json::Value;

use crate::types::{CcusageDayRow, CcusageDiffRow, DailyModelUsage, TokenTotals};

/// The version check and comparison share one deadline.
pub const TIMEOUT: Duration = Duration::from_secs(120);

/// The ccusage release the parser and its test fixture were taken from
/// (`tests::SAMPLE`). Bump both together, after checking the new output.
pub const VERSION: &str = "20.0.26";

/// One (day, model) cell of ccusage's output.
#[derive(Debug, Clone, PartialEq)]
pub struct TheirCell {
    pub day: String,
    pub model: String,
    pub totals: TokenTotals,
}

/// The ccusage arguments for an inclusive `YYYY-MM-DD` range.
pub fn args(since: &str, until: &str) -> Vec<String> {
    vec![
        "daily".into(),
        "--json".into(),
        "--breakdown".into(),
        "--since".into(),
        since.replace('-', ""),
        "--until".into(),
        until.replace('-', ""),
    ]
}

fn num(v: &Value, keys: &[&str]) -> u64 {
    keys.iter()
        .find_map(|k| v.get(*k))
        .and_then(|x| {
            x.as_u64().or_else(|| {
                x.as_f64()
                    .filter(|f| f.is_finite() && *f >= 0.0 && *f < u64::MAX as f64)
                    .map(|f| f as u64)
            })
        })
        .unwrap_or(0)
}

fn cost(v: &Value) -> f64 {
    ["cost", "totalCost", "costUSD"]
        .iter()
        .find_map(|k| v.get(*k).and_then(Value::as_f64))
        .filter(|c| c.is_finite() && *c >= 0.0)
        .unwrap_or(0.0)
}

fn totals_of(v: &Value) -> TokenTotals {
    let input_tokens = num(v, &["inputTokens", "input_tokens"]);
    let output_tokens = num(v, &["outputTokens", "output_tokens"]);
    let cache_read_tokens = num(v, &["cacheReadTokens", "cache_read_tokens"]);
    let cache_write_tokens = num(v, &["cacheCreationTokens", "cache_creation_tokens"]);
    TokenTotals {
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cache_write_tokens,
        total_tokens: input_tokens + output_tokens + cache_read_tokens + cache_write_tokens,
        cost_usd: cost(v),
    }
}

/// Flatten `ccusage daily --json --breakdown` into (day, model) cells. A day
/// without a model breakdown becomes one `"(unknown)"` cell, so totals still
/// add up. Tolerates the older `date` key and snake_case fields.
pub fn parse_daily(v: &Value) -> Vec<TheirCell> {
    let mut out = Vec::new();
    let Some(days) = v.get("daily").and_then(Value::as_array) else {
        return out;
    };
    for d in days {
        let Some(day) = ["period", "date", "day"]
            .iter()
            .find_map(|k| d.get(*k).and_then(Value::as_str))
        else {
            continue;
        };
        let day = day.get(..10).unwrap_or(day).to_string();
        let breakdowns = d
            .get("modelBreakdowns")
            .or_else(|| d.get("models"))
            .and_then(Value::as_array);
        match breakdowns {
            Some(models) if !models.is_empty() => {
                for m in models {
                    let model = ["modelName", "model", "name"]
                        .iter()
                        .find_map(|k| m.get(*k).and_then(Value::as_str))
                        .unwrap_or("(unknown)")
                        .to_string();
                    out.push(TheirCell {
                        day: day.clone(),
                        model,
                        totals: totals_of(m),
                    });
                }
            }
            _ => out.push(TheirCell {
                day,
                model: "(unknown)".into(),
                totals: totals_of(d),
            }),
        }
    }
    out
}

/// Provider for a model ccusage reports that Otto has no rows for.
fn infer_provider(model: &str) -> String {
    let contains_ci = |needle: &[u8]| {
        model
            .as_bytes()
            .windows(needle.len())
            .any(|w| w.eq_ignore_ascii_case(needle))
    };
    if [
        b"claude".as_slice(),
        b"opus",
        b"sonnet",
        b"haiku",
        b"fable",
        b"mythos",
    ]
    .iter()
    .any(|k| contains_ci(k))
    {
        "claude".into()
    } else {
        // e.g. Hermes' gpt-* models: counted by ccusage, not tracked by Otto.
        "untracked".into()
    }
}

fn totals_from(r: &DailyModelUsage) -> TokenTotals {
    TokenTotals {
        input_tokens: r.input_tokens,
        output_tokens: r.output_tokens,
        cache_read_tokens: r.cache_read_tokens,
        cache_write_tokens: r.cache_write_tokens,
        total_tokens: r.total_tokens,
        cost_usd: r.cost_usd,
    }
}

/// Side-by-side result of [`diff`].
#[derive(Debug, Default)]
pub struct Diff {
    pub rows: Vec<CcusageDiffRow>,
    pub daily: Vec<CcusageDayRow>,
    pub totals_ours: TokenTotals,
    pub totals_theirs: TokenTotals,
}

/// Line Otto's (day, provider, model) rows up against ccusage's cells. Rows
/// are keyed by model (ccusage has no provider); a model only ccusage saw gets
/// an inferred provider. Rows sort by the larger side's total, biggest first.
pub fn diff(ours: &[DailyModelUsage], theirs: &[TheirCell]) -> Diff {
    let mut provider_of: BTreeMap<&str, &str> = BTreeMap::new();
    let mut by_model: BTreeMap<&str, (TokenTotals, TokenTotals)> = BTreeMap::new();
    let mut by_day: BTreeMap<&str, (TokenTotals, TokenTotals)> = BTreeMap::new();
    let mut out = Diff::default();
    for r in ours {
        provider_of
            .entry(r.model.as_str())
            .or_insert(r.provider.as_str());
        let t = totals_from(r);
        by_model.entry(r.model.as_str()).or_default().0.add(&t);
        by_day.entry(r.day.as_str()).or_default().0.add(&t);
        out.totals_ours.add(&t);
    }
    for c in theirs {
        by_model
            .entry(c.model.as_str())
            .or_default()
            .1
            .add(&c.totals);
        by_day.entry(c.day.as_str()).or_default().1.add(&c.totals);
        out.totals_theirs.add(&c.totals);
    }
    out.rows = by_model
        .into_iter()
        .map(|(model, (ours, theirs))| CcusageDiffRow {
            provider: provider_of
                .get(model)
                .map(|p| (*p).to_string())
                .unwrap_or_else(|| infer_provider(model)),
            model: model.to_string(),
            ours,
            theirs,
        })
        .collect();
    out.rows.sort_by(|a, b| {
        let ka = a.ours.total_tokens.max(a.theirs.total_tokens);
        let kb = b.ours.total_tokens.max(b.theirs.total_tokens);
        kb.cmp(&ka).then_with(|| a.model.cmp(&b.model))
    });
    out.daily = by_day
        .into_iter()
        .map(|(day, (ours, theirs))| CcusageDayRow {
            day: day.to_string(),
            ours,
            theirs,
        })
        .collect();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where [`SAMPLE`] came from; [`VERSION`] must match it.
    const SAMPLE_VERSION_NOTE: &str = "ccusage v20.0.26";

    /// Trimmed real output of `ccusage daily --json --breakdown` (v20.0.26).
    const SAMPLE: &str = r#"{"daily":[{"agent":"all","cacheCreationTokens":25245942,
        "cacheReadTokens":581555584,"inputTokens":9758414,"metadata":{"agents":["claude","codex","hermes"]},
        "modelBreakdowns":[{"cacheCreationTokens":25245942,"cacheReadTokens":451398656,"cost":260.93,
        "inputTokens":4628,"modelName":"claude-opus-5-5","outputTokens":1870352},
        {"cacheCreationTokens":0,"cacheReadTokens":130156928,"cost":22.86,"inputTokens":9753786,
        "modelName":"gpt-6.1-sol","outputTokens":589168}],"modelsUsed":["claude-opus-5-5","gpt-6.1-sol"],
        "outputTokens":2459520,"period":"2026-10-02","totalCost":283.79,"totalTokens":619053643},
        {"date":"2026-10-03","inputTokens":10,"outputTokens":20,"cacheReadTokens":0,
        "cacheCreationTokens":0,"totalCost":0.5}],
        "totals":{"inputTokens":9758424}}"#;

    #[test]
    fn args_use_compact_dates() {
        let a = args("2026-09-26", "2026-10-03");
        assert_eq!(a[0], "daily");
        assert!(
            SAMPLE_VERSION_NOTE.contains(VERSION),
            "the fixture's version"
        );
        assert!(a.windows(2).any(|w| w == ["--since", "20260926"]));
        assert!(a.windows(2).any(|w| w == ["--until", "20261003"]));
        assert!(a.contains(&"--breakdown".to_string()));
    }

    #[test]
    fn parse_daily_flattens_model_breakdowns() {
        let cells = parse_daily(&serde_json::from_str(SAMPLE).unwrap());
        assert_eq!(cells.len(), 3);
        assert_eq!(cells[0].day, "2026-10-02");
        assert_eq!(cells[0].model, "claude-opus-5-5");
        assert_eq!(cells[0].totals.output_tokens, 1_870_352);
        assert_eq!(cells[0].totals.cache_write_tokens, 25_245_942);
        assert_eq!(
            cells[0].totals.total_tokens,
            4628 + 1_870_352 + 451_398_656 + 25_245_942
        );
        assert!((cells[0].totals.cost_usd - 260.93).abs() < 1e-9);
        // A day without a breakdown is one "(unknown)" cell (older `date` key).
        assert_eq!(cells[2].model, "(unknown)");
        assert_eq!(cells[2].day, "2026-10-03");
        assert_eq!(cells[2].totals.total_tokens, 30);
        assert!(parse_daily(&serde_json::json!({"nope": 1})).is_empty());
    }

    #[test]
    fn diff_lines_models_up_and_flags_untracked_ones() {
        let theirs = parse_daily(&serde_json::from_str(SAMPLE).unwrap());
        let ours = vec![DailyModelUsage {
            price_bases: vec!["estimated".into()],
            day: "2026-10-02".into(),
            provider: "claude".into(),
            model: "claude-opus-5-5".into(),
            input_tokens: 4628,
            output_tokens: 600_000,
            cache_read_tokens: 451_398_656,
            cache_write_tokens: 25_245_942,
            total_tokens: 4628 + 600_000 + 451_398_656 + 25_245_942,
            cost_usd: 230.0,
        }];
        let d = diff(&ours, &theirs);
        let opus = d
            .rows
            .iter()
            .find(|r| r.model == "claude-opus-5-5")
            .unwrap();
        assert_eq!(opus.provider, "claude");
        assert_eq!(
            opus.theirs.output_tokens - opus.ours.output_tokens,
            1_270_352
        );
        let gpt = d.rows.iter().find(|r| r.model == "gpt-6.1-sol").unwrap();
        assert_eq!(gpt.provider, "untracked");
        assert_eq!(gpt.ours, TokenTotals::default());
        assert_eq!(d.daily.len(), 2);
        assert_eq!(d.daily[0].ours.output_tokens, 600_000);
        assert_eq!(d.totals_theirs.input_tokens, 4628 + 9_753_786 + 10);
        assert_eq!(d.rows[0].model, "claude-opus-5-5", "biggest first");
    }

    #[test]
    fn num_and_cost_reject_out_of_range_and_negative_floats() {
        assert_eq!(
            num(&serde_json::json!({"inputTokens": 42.0}), &["inputTokens"]),
            42
        );
        assert_eq!(
            num(&serde_json::json!({"inputTokens": 1e30}), &["inputTokens"]),
            0
        );
        assert_eq!(
            num(&serde_json::json!({"inputTokens": -5.0}), &["inputTokens"]),
            0
        );
        assert_eq!(cost(&serde_json::json!({"cost": -1.0})), 0.0);
        assert_eq!(cost(&serde_json::json!({"cost": 3.5})), 3.5);
    }
}
