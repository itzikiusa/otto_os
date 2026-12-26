//! Session tools without an outward twin. Their implementations depend on
//! the stdio bridge's workspace, native validation and response filtering.
//! Never publish these to an external client. The daemon grants one operation
//! at a time, and the bridge still runs and audits the original native call.
use crate::outward::settings::SETTINGS_TTL;
use otto_core::{auth::AuthContext, Error, Result};
use otto_state::{DbPool, NewAuditEntry, SettingsRepo};
use serde_json::{json, Value};
use std::collections::BTreeSet;

const KEY: &str = "mcp_code_native";
// Explicit membership also makes a newly added native tool fail closed in v2.
// The bridge test checks this list against its actual native catalog.
pub const TOOLS: &[(&str, &str, bool)] = &[
    ("otto_db_schema", "List databases and keyspaces", false),
    ("otto_db_children", "Browse schema nodes", false),
    ("otto_db_object", "Inspect a database object", false),
    ("canvas_list_scenes", "List canvas scenes", false),
    ("canvas_get_scene", "Inspect a canvas scene", false),
    ("canvas_create_scene", "Create a canvas scene", true),
    ("canvas_update_scene", "Change a canvas scene", true),
    ("workbench_list", "List scratch files", false),
    ("workbench_get", "Read a scratch file", false),
    ("workbench_write", "Create or replace a scratch file", true),
    ("otto_search_memory", "Search workspace memories", false),
    ("browser_navigate", "Open a browser tab", true),
    ("browser_page", "Fetch page content", false),
    (
        "browser_publish_status_page",
        "Pin a page to the Status box on Home",
        true,
    ),
    ("browser_query", "Query a page by CSS selector", false),
    (
        "browser_summarize",
        "Run an agent to summarize a page",
        true,
    ),
    ("browser_marks", "List browser annotations", false),
    (
        "browser_login",
        "Sign in with a stored site credential",
        true,
    ),
];

pub fn approval(name: &str) -> Option<(String, &'static str)> {
    TOOLS
        .iter()
        .find(|(key, _, write)| *key == name && *write)
        .map(|(_, description, _)| {
            (
                format!("Code Mode session requests permission to {description}"),
                "sensitive",
            )
        })
}

pub async fn enabled(pool: &DbPool) -> Result<BTreeSet<String>> {
    let stored = SettingsRepo::new(pool.clone())
        .get_cached(KEY, SETTINGS_TTL)
        .await?;
    match stored {
        Some(value) => serde_json::from_value(value)
            .map_err(|_| Error::Invalid("Invalid session tool selection".into())),
        None => Ok(TOOLS.iter().map(|(key, ..)| key.to_string()).collect()),
    }
}

pub async fn status(pool: &DbPool) -> Result<Value> {
    let on = enabled(pool).await?;
    Ok(Value::Array(
        TOOLS
            .iter()
            .map(|(name, description, write)| {
                json!({
                    "name":name,"enabled":on.contains(*name),"description":description,
                    "category":"Code Mode · Session tools","mutating":write,"person_only":write
                })
            })
            .collect(),
    ))
}

pub async fn configure(
    pool: &DbPool,
    auth: &AuthContext,
    names: &[String],
) -> Result<NewAuditEntry> {
    if names.iter().any(|n| !TOOLS.iter().any(|(k, ..)| n == k)) {
        return Err(Error::Invalid("Unknown session tool".into()));
    }
    let before = enabled(pool).await?;
    SettingsRepo::new(pool.clone())
        .put(KEY, &json!(names))
        .await?;
    Ok(NewAuditEntry {
        user_id: Some(auth.effective_user.id.clone()),
        action: "mcp.code_native".into(),
        target: None,
        detail: Some(json!({"from":before,"to":names})),
        ip: None,
    })
}
