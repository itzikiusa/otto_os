//! Authoring helpers the editor needs from a controller: the Declarative
//! linter and the step catalogue (GDSL).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::client::{JResult, JenkinsClient, JenkinsError};

/// One linter error, with its position when Jenkins gave one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LintError {
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub line: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub column: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LintResult {
    pub ok: bool,
    pub errors: Vec<LintError>,
}

/// `… @ line 4, column 9.` → (4, 9).
fn position(msg: &str) -> (Option<u32>, Option<u32>) {
    let Some(i) = msg.rfind("@ line ") else {
        return (None, None);
    };
    let rest = &msg[i + "@ line ".len()..];
    let mut parts = rest.split(", column ");
    let line = parts.next().and_then(|l| l.trim().parse().ok());
    let column = parts
        .next()
        .and_then(|c| c.trim_end_matches('.').trim().parse().ok());
    (line, column)
}

fn parse_lint(v: &Value) -> JResult<LintResult> {
    let data = v
        .get("data")
        .ok_or_else(|| JenkinsError::Upstream("The linter answered without a result.".into()))?;
    let ok = data.get("result").and_then(Value::as_str) == Some("success");
    let mut errors = Vec::new();
    for e in data
        .get("errors")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        // `error` is an array of messages, or one string (Scripted input).
        let msgs: Vec<String> = match e.get("error") {
            Some(Value::Array(a)) => a
                .iter()
                .filter_map(|m| m.as_str().map(str::to_string))
                .collect(),
            Some(Value::String(s)) => vec![s.clone()],
            _ => Vec::new(),
        };
        for message in msgs {
            let (line, column) = position(&message);
            errors.push(LintError {
                message,
                line,
                column,
            });
        }
    }
    Ok(LintResult { ok, errors })
}

/// Validate a Declarative Jenkinsfile on the controller
/// (`POST pipeline-model-converter/validateJenkinsfile`, Overall/Read).
/// Declarative only: a Scripted file fails with "did not contain the
/// 'pipeline' step".
pub async fn lint(c: &JenkinsClient, jenkinsfile: &str) -> JResult<LintResult> {
    let reply = c
        .post_form(
            "pipeline-model-converter/validateJenkinsfile",
            &[("jenkinsfile".into(), jenkinsfile.into())],
        )
        .await?;
    let v: Value = serde_json::from_slice(&reply.body).map_err(|e| {
        JenkinsError::Upstream(format!("The linter answered with unexpected JSON ({e})."))
    })?;
    parse_lint(&v)
}

/// The controller's step catalogue as IntelliJ GDSL (`pipeline-syntax/gdsl`,
/// per controller: it lists the steps its plugins provide).
pub async fn gdsl(c: &JenkinsClient) -> JResult<String> {
    Ok(c.get("pipeline-syntax/gdsl").await?.text())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lint_errors_parse_both_shapes_with_positions() {
        let v: Value = serde_json::from_str(
            r#"{"status":"ok","data":{"result":"failure","errors":[{"error":["Unknown stage section 'step'. @ line 4, column 9.","Expected one of 'steps' @ line 4, column 9."]}]}}"#,
        )
        .unwrap();
        let r = parse_lint(&v).unwrap();
        assert!(!r.ok);
        assert_eq!(r.errors.len(), 2);
        assert_eq!((r.errors[0].line, r.errors[0].column), (Some(4), Some(9)));
        let v: Value = serde_json::from_str(
            r#"{"status":"ok","data":{"result":"failure","errors":[{"error":"Jenkinsfile content 'node {}' did not contain the 'pipeline' step"}]}}"#,
        )
        .unwrap();
        let r = parse_lint(&v).unwrap();
        assert_eq!(r.errors[0].line, None);
        let ok: Value =
            serde_json::from_str(r#"{"status":"ok","data":{"result":"success"}}"#).unwrap();
        assert!(parse_lint(&ok).unwrap().ok);
    }
}
