//! The step catalogue as the agents' `otto.jenkins_steps` lists it: the same
//! cached catalogue the Jenkinsfile language server completes from
//! ([`crate::catalog`]: GDSL + the reference and globals pages, so metasteps
//! such as `archiveArtifacts` and `cleanWs` too), flattened to one signature
//! per step. Also the GDSL reader that catalogue uses (settled live on the
//! harness: one `method(name: …, params: […] | namedParams: [parameter(…), …],
//! doc: …)` line per signature, the steps that need an agent after
//! `//Steps that require a node context`, and a `property(name: …)` per global
//! variable).

use std::collections::HashMap;

use serde::Serialize;

use crate::catalog::Catalog;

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

/// The quoted value after `key: '` on a GDSL line (zero-allocation scan).
fn quoted<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    if key.is_empty() {
        return None;
    }
    let mut offset = 0;
    while offset < line.len() {
        let Some(pos) = line[offset..].find(key) else {
            break;
        };
        let after_key = offset + pos + key.len();
        if let Some(rest) = line[after_key..].strip_prefix(": '") {
            let len = rest.find('\'')?;
            return Some(&rest[..len]);
        }
        let step = line[offset + pos..]
            .chars()
            .next()
            .map_or(1, char::len_utf8);
        offset = offset + pos + step;
    }
    None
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

/// The catalogue's steps (`sh(script: String, label: String, …)`, required
/// parameters first, `{ … }` for a block step) and global variables, by name.
pub fn of_catalog(cat: &Catalog) -> Vec<Step> {
    let mut out: Vec<Step> = cat
        .steps
        .iter()
        .map(|s| {
            let mut params: Vec<_> = s.params.iter().collect();
            params.sort_by_key(|p| !p.required);
            let params: Vec<String> = params
                .iter()
                .map(|p| match p.ty.as_str() {
                    "" => p.name.clone(),
                    ty => format!("{}: {ty}", p.name),
                })
                .collect();
            let body = if s.block { " { … }" } else { "" };
            Step {
                name: s.name.clone(),
                kind: "step",
                doc: s.title.clone(),
                requires_node: s.node,
                signatures: vec![format!("{}({}){body}", s.name, params.join(", "))],
            }
        })
        .collect();
    let mut seen: std::collections::HashSet<&str> =
        cat.steps.iter().map(|s| s.name.as_str()).collect();
    for g in cat.globals.iter().filter(|g| g.name != "pipeline") {
        if seen.insert(g.name.as_str()) {
            out.push(Step {
                name: g.name.clone(),
                kind: "variable",
                doc: String::new(),
                requires_node: false,
                signatures: Vec::new(),
            });
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}

/// The steps matching `q` (case-insensitive, in the name or the title):
/// exact name first, then name matches, then title matches; every step when
/// `q` is empty. At most `limit`, plus how many matched in all.
pub fn search(steps: &[Step], q: &str, limit: usize) -> (Vec<Step>, usize) {
    let q = q.trim().to_lowercase();
    let ascii_q = q.is_ascii();
    let rank = |s: &Step| {
        if q.is_empty() {
            return Some(0);
        }
        if ascii_q {
            if s.name.eq_ignore_ascii_case(&q) {
                Some(0)
            } else if crate::reads::contains_ascii_ci(&s.name, &q) {
                Some(1)
            } else if crate::reads::contains_ascii_ci(&s.doc, &q) {
                Some(2)
            } else {
                None
            }
        } else {
            let name = s.name.to_lowercase();
            if name == q {
                Some(0)
            } else if name.contains(&q) {
                Some(1)
            } else if s.doc.to_lowercase().contains(&q) {
                Some(2)
            } else {
                None
            }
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

    /// J13: the agents' list is the editor's catalogue, metasteps included
    /// (the GDSL alone has no archiveArtifacts or cleanWs).
    #[test]
    fn the_agents_steps_are_the_editors_catalogue() {
        let all = of_catalog(crate::catalog::baseline());
        let find = |n: &str| {
            all.iter()
                .find(|s| s.name == n)
                .unwrap_or_else(|| panic!("{n}"))
        };
        assert_eq!(
            find("archiveArtifacts").signatures[0].split(',').next(),
            Some("archiveArtifacts(artifacts: String")
        );
        assert_eq!(find("cleanWs").doc, "Delete workspace when build is done");
        let sh = find("sh");
        assert!(sh.requires_node && sh.doc == "Shell Script", "{sh:?}");
        assert!(
            sh.signatures[0].starts_with("sh(script: String, ")
                && sh.signatures[0].contains("returnStdout: boolean"),
            "{sh:?}"
        );
        assert_eq!(
            find("withCredentials").signatures,
            ["withCredentials(bindings: List) { … }"]
        );
        assert_eq!(
            (find("env").kind, find("currentBuild").kind),
            ("variable", "variable")
        );
        assert!(!all.iter().any(|s| s.name == "pipeline"));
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

    #[test]
    fn quoted_handles_empty_key_and_multibyte_without_panic() {
        assert_eq!(quoted("method(name: 'echo')", ""), None);
        assert_eq!(quoted("🚀: 'val'", ""), None);
        assert_eq!(
            quoted("method(doc: '🚀 привет', name: 'ok')", "name"),
            Some("ok")
        );
    }
}
