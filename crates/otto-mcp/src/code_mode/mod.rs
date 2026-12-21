//! Two fixed MCP tools. A Host supplies the same caller-specific catalog and
//! dispatcher as v1. The evaluator has no IO primitive other than Host::invoke.
pub mod native;
mod program;
pub mod rest;
mod search;
mod switches;
pub use program::{
    analyze_code, CallRecord, ExecutionAccounting, ExecutionLimits, ExpressionFailureLink,
    IntermediateValueTrace, WorkPrediction,
};
pub use switches::FindTools;

use serde_json::{json, Value};
use std::future::Future;

pub const SEARCH: &str = "otto_search";
pub const EXECUTE: &str = "otto_execute";
pub const TIMEOUT: std::time::Duration = std::time::Duration::from_secs(540);

pub fn specs() -> Vec<Value> {
    let strings = json!({"type":"array","items":{"type":"string"},"maxItems":16});
    vec![
        json!({"name":SEARCH,
            "description":"Find permitted Otto tools and APIs. Give the task in plain language or keywords. Try alternative queries for related steps. Browse with no terms. Follow next_offset. Use names + schemas for exact inputs.",
            "inputSchema":{"type":"object","additionalProperties":false,"properties":{
                "query":{"type":"string"},"queries":strings,"names":strings,"groups":strings,
                "match":{"enum":["auto","all","any","exact"],"type":"string"},
                "schemas":{"type":"boolean"},"offset":{"type":"integer","minimum":0},
                "limit":{"type":"integer","minimum":1,"maximum":50}
            }}
        }),
        json!({"name":EXECUTE,
            "description":r#"Run bounded Rust-like code over JSON. Use exact names from otto_search. let x = call("tool", {"key":1}); let out = []; for r in x.items { if r.ok == true { push(out, r.id); } } return out; Supports .field, [index], ==, !=, len(x), if/else. call returns tool data. No host access. Up to 16 sequential calls, each separately authorized and audited. Set preview:true to predict call/write bounds before executing. Stops on ceiling, error, or pending approval and accounts for partial results. Earlier effects persist, do not replay completed writes."#,
            "inputSchema":{"type":"object","additionalProperties":false,"required":["code"],
                "properties":{
                    "code":{"type":"string","maxLength":16384},
                    "preview":{"type":"boolean"},
                    "strict_bounds":{"type":"boolean"},
                    "max_calls":{"type":"integer","minimum":1,"maximum":16},
                    "max_bytes":{"type":"integer","minimum":256,"maximum":262144},
                    "timeout_ms":{"type":"integer","minimum":50,"maximum":540000}
                }}
        }),
    ]
}

pub trait Host: Sync {
    fn catalog(&self) -> impl Future<Output = Result<Vec<Value>, String>> + Send;
    fn tool_names(
        &self,
    ) -> impl Future<Output = Result<std::collections::HashSet<String>, String>> + Send {
        async {
            Ok(self
                .catalog()
                .await?
                .into_iter()
                .filter_map(|v| v["name"].as_str().map(String::from))
                .collect())
        }
    }
    /// Return data for success, the original denial/pending/error for a stop.
    fn invoke(&self, name: &str, args: Value) -> impl Future<Output = Result<Value, Value>> + Send;
}

/// Only an explicit successful execution can feed another operation.
pub fn unpack(mut envelope: Value) -> Result<Value, Value> {
    if envelope["executed"] == true
        && envelope["is_error"] != true
        && matches!(
            envelope["decision"].as_str(),
            Some("allowed" | "approved" | "auto_approved")
        )
    {
        Ok(envelope["content"].take())
    } else {
        Err(envelope)
    }
}

// Exhaustive fuzzy ranking is CPU work. Keep it off the async executor,
// including on a large gateway catalog. The worker holds the permit through
// completion even if the requesting client disconnects.
async fn discover(
    args: &Value,
    catalog: impl Future<Output = Result<Vec<Value>, String>>,
) -> Result<Value, String> {
    static WORKERS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(4);
    let permit = WORKERS.acquire().await.map_err(|_| "Search unavailable")?;
    let filter = search::parse(args)?;
    let tools = catalog.await?;
    tokio::task::spawn_blocking(move || {
        let _permit = permit;
        search::rank(tools, filter)
    })
    .await
    .map_err(|_| "Search failed".to_owned())
}

pub async fn run(host: &impl Host, name: &str, args: &Value) -> Value {
    let mut completed = Vec::new();
    let mut meta = program::RunOutcomeMeta::default();
    let result = match name {
        SEARCH => discover(args, host.catalog())
            .await
            .map_err(|e| json!({"error":e})),
        EXECUTE => tokio::time::timeout(
            TIMEOUT,
            program::run(host, args, &mut completed, &mut meta),
        )
        .await
        .unwrap_or_else(|_| {
            meta.accounting.ceiling_hit = true;
            meta.accounting.stop_reason = Some(
                "Timeout. An operation may still have taken effect. Check the audit log before retrying."
                    .into(),
            );
            Err(json!({"error":"Timeout. An operation may still have taken effect. Check the audit log before retrying."}))
        }),
        _ => Err(json!({"error":"Code mode exposes only otto_search and otto_execute"})),
    };
    if meta.preview_only {
        if let Ok(data) = result {
            return json!({
                "decision": "preview",
                "executed": false,
                "completed": completed,
                "prediction": meta.prediction,
                "content": data,
            });
        }
    }
    match result {
        Ok(data) => {
            let mut env = json!({
                "decision": "allowed",
                "executed": true,
                "completed": completed,
                "content": data,
            });
            if name == EXECUTE {
                env["prediction"] = json!(meta.prediction);
                env["accounting"] = json!(meta.accounting);
            }
            env
        }
        Err(stop) => {
            let mut env = json!({
                "decision": stop.get("decision").cloned().unwrap_or(json!("error")),
                "executed": !completed.is_empty() || stop["executed"] == true,
                "is_error": true,
                "completed": completed,
                "content": stop,
            });
            if name == EXECUTE {
                env["prediction"] = json!(meta.prediction);
                env["accounting"] = json!(meta.accounting);
            }
            env
        }
    }
}

#[cfg(test)]
mod tests;
