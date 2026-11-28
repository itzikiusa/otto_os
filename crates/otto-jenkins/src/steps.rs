//! The controller's step catalogue for agents (`otto.jenkins_steps`): its
//! GDSL (`pipeline-syntax/gdsl`, settled live on the harness: one
//! `method(name: …, params: […] | namedParams: [parameter(…), …], doc: …)`
//! line per signature, the steps that need an agent after
//! `//Steps that require a node context`, and a `property(name: …)` per
//! global variable) parsed into steps with their signatures.
//!
//! Fetched at most every [`CACHE_TTL`] per controller (design §6: the
//! catalogue is not refetched per call).

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::client::{JResult, JenkinsClient};
use crate::pipeline;

/// How long a parsed catalogue is reused (design §6: ≤ every 6 h).
pub const CACHE_TTL: Duration = Duration::from_secs(6 * 3600);

/// One step (or global variable) and every signature the controller lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Step {
    pub name: String,
    /// `step`, or `variable` for a global such as `env` / `params`.
    pub kind: &'static str,
    /// The one-line title Jenkins gives it ("Shell Script").
    #[serde(skip_serializing_if = "String::is_empty")]
    pub doc: String,
    /// Runs only inside `node` / an `agent` (a workspace is needed).
    pub requires_node: bool,
    /// `sh(script: String)`, `sh(script: String, label: String, …)`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub signatures: Vec<String>,
}

/// The quoted value after `key: '` on a GDSL line.
fn quoted<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let start = line.find(&format!("{key}: '"))? + key.len() + 3;
    let len = line[start..].find('\'')?;
    Some(&line[start..start + len])
}

/// `java.lang.String` → `String`, `'Closure'` → `Closure`.
fn short_type(t: &str) -> &str {
    let t = t.trim().trim_matches('\'');
    t.rsplit('.').next().unwrap_or(t)
}

/// The parameters of one `method(…)` line as `name: Type`.
fn params_of(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    // Positional: `params: [script:'java.lang.String', body:'Closure']`.
    if let Some(i) = line.find("params: [") {
        let rest = &line[i + "params: [".len()..];
        let list = &rest[..rest.find(']').unwrap_or(rest.len())];
        // `params: [:]` is a step without arguments.
        for (name, ty) in list.split(',').filter_map(|p| p.split_once(':')) {
            if !name.trim().is_empty() {
                out.push(format!("{}: {}", name.trim(), short_type(ty)));
            }
        }
    }
    // Named: `parameter(name: 'label', type: 'java.lang.String')`.
    for part in line.split("parameter(").skip(1) {
        if let (Some(name), Some(ty)) = (quoted(part, "name"), quoted(part, "type")) {
            out.push(format!("{name}: {}", short_type(ty)));
        }
    }
    out
}

/// Parse a controller's GDSL into its steps, sorted by name.
pub fn parse_gdsl(gdsl: &str) -> Vec<Step> {
    let mut by_name: HashMap<String, Step> = HashMap::new();
    let mut node = false;
    for line in gdsl.lines().map(str::trim) {
        if line.starts_with("//Steps that require a node context") {
            node = true;
        }
        let (kind, rest) = if let Some(r) = line.strip_prefix("method(") {
            ("step", r)
        } else if let Some(r) = line.strip_prefix("property(") {
            ("variable", r)
        } else {
            continue;
        };
        let Some(name) = quoted(rest, "name") else {
            continue;
        };
        let step = by_name.entry(name.to_string()).or_insert_with(|| Step {
            name: name.to_string(),
            kind,
            doc: String::new(),
            requires_node: node,
            signatures: Vec::new(),
        });
        if step.doc.is_empty() {
            step.doc = quoted(rest, "doc").unwrap_or_default().to_string();
        }
        if kind == "step" {
            let sig = format!("{name}({})", params_of(rest).join(", "));
            if !step.signatures.contains(&sig) {
                step.signatures.push(sig);
            }
        }
    }
    let mut steps: Vec<Step> = by_name.into_values().collect();
    steps.sort_by(|a, b| a.name.cmp(&b.name));
    steps
}

type Cache = Mutex<HashMap<String, (Instant, Arc<Vec<Step>>)>>;
static CACHE: LazyLock<Cache> = LazyLock::new(Default::default);

/// The parsed catalogue of the controller at `key` (its id and URL), from
/// the cache when younger than [`CACHE_TTL`].
pub async fn catalogue(c: &JenkinsClient, key: &str) -> JResult<Arc<Vec<Step>>> {
    if let Some((at, steps)) = CACHE.lock().unwrap().get(key) {
        if at.elapsed() < CACHE_TTL {
            return Ok(steps.clone());
        }
    }
    let steps = Arc::new(parse_gdsl(&pipeline::gdsl(c).await?));
    CACHE
        .lock()
        .unwrap()
        .insert(key.to_string(), (Instant::now(), steps.clone()));
    Ok(steps)
}

/// The steps matching `q` (case-insensitive, in the name or the title):
/// exact name first, then name matches, then title matches; every step when
/// `q` is empty. At most `limit`, plus how many matched in all.
pub fn search(steps: &[Step], q: &str, limit: usize) -> (Vec<Step>, usize) {
    let q = q.trim().to_lowercase();
    let rank = |s: &Step| {
        let name = s.name.to_lowercase();
        if q.is_empty() || name == q {
            Some(0)
        } else if name.contains(&q) {
            Some(1)
        } else if s.doc.to_lowercase().contains(&q) {
            Some(2)
        } else {
            None
        }
    };
    let mut hits: Vec<(u8, &Step)> = steps
        .iter()
        .filter_map(|s| rank(s).map(|r| (r, s)))
        .collect();
    hits.sort_by_key(|(r, _)| *r);
    let total = hits.len();
    (
        hits.into_iter()
            .take(limit)
            .map(|(_, s)| s.clone())
            .collect(),
        total,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Lines copied from the harness controller's GDSL (2.580.3).
    const GDSL: &str = r#"
//The global script scope
def ctx = context(scope: scriptScope())
contributor(ctx) {
method(name: 'echo', type: 'Object', params: [message:'java.lang.String'], doc: 'Print Message')
method(name: 'timeout', type: 'Object', params: [time:int, body:'Closure'], doc: 'Enforce time limit')
method(name: 'timeout', type: 'Object', params: [body:Closure], namedParams: [parameter(name: 'time', type: 'int'), parameter(name: 'activity', type: 'boolean'), parameter(name: 'unit', type: 'java.util.concurrent.TimeUnit'), ], doc: 'Enforce time limit')
method(name: 'isUnix', type: 'Object', params: [:], doc: 'Checks if running on a Unix-like node')
property(name: 'env', type: 'org.jenkinsci.plugins.workflow.cps.EnvActionImpl.Binder')
}
//Steps that require a node context
def nodeCtx = context(scope: closureScope())
contributor(nodeCtx) {
    def call = enclosingCall('node')
    if (call) {
method(name: 'sh', type: 'Object', params: [script:'java.lang.String'], doc: 'Shell Script')
method(name: 'sh', type: 'Object', namedParams: [parameter(name: 'script', type: 'java.lang.String'), parameter(name: 'label', type: 'java.lang.String'), parameter(name: 'returnStdout', type: 'boolean'), ], doc: 'Shell Script')
    }
}
"#;

    #[test]
    fn gdsl_parses_into_steps_with_signatures_and_node_scope() {
        let steps = parse_gdsl(GDSL);
        let names: Vec<&str> = steps.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["echo", "env", "isUnix", "sh", "timeout"]);
        let timeout = &steps[4];
        assert_eq!(timeout.doc, "Enforce time limit");
        assert!(!timeout.requires_node);
        assert_eq!(
            timeout.signatures,
            [
                "timeout(time: int, body: Closure)",
                "timeout(body: Closure, time: int, activity: boolean, unit: TimeUnit)"
            ]
        );
        let sh = &steps[3];
        assert!(sh.requires_node);
        assert_eq!(
            sh.signatures,
            [
                "sh(script: String)",
                "sh(script: String, label: String, returnStdout: boolean)"
            ]
        );
        assert_eq!(steps[2].signatures, ["isUnix()"]);
        assert_eq!((steps[1].kind, steps[1].signatures.len()), ("variable", 0));
    }

    #[test]
    fn search_ranks_exact_then_name_then_title() {
        let steps = parse_gdsl(GDSL);
        let (hits, total) = search(&steps, "SH", 10);
        assert_eq!(hits[0].name, "sh");
        assert_eq!(total, 1);
        let (hits, total) = search(&steps, "time", 10);
        assert_eq!(
            hits.iter().map(|s| s.name.as_str()).collect::<Vec<_>>(),
            ["timeout"]
        );
        assert_eq!(total, 1);
        let (hits, _) = search(&steps, "message", 10);
        assert_eq!(hits[0].name, "echo", "the title matches");
        let (hits, total) = search(&steps, "", 2);
        assert_eq!((hits.len(), total), (2, 5));
    }
}
