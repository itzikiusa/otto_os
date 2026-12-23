//! How an agent writes a preset: the examples its tool hands out on request, so
//! that they are not in every session's list of tools.

use otto_core::api::ScriptLang;
use otto_core::{Error, Result};
use serde_json::{json, Value};

/// One script per language that sets a header before the send.
pub(crate) const SCRIPTS: [(ScriptLang, &str); 6] = [
    (
        ScriptLang::Js,
        "pm.request.headers.upsert({key: 'X-Id', value: '42'});",
    ),
    (
        ScriptLang::Python,
        "from otto import pm\npm.request.headers.upsert(\"X-Id\", \"42\")",
    ),
    (ScriptLang::Shell, "pm_header_set X-Id 42"),
    (
        ScriptLang::Go,
        "package main\n\nimport \"otto/pm\"\n\nfunc main() { pm.Request.Headers.Upsert(\"X-Id\", \"42\") }",
    ),
    (
        ScriptLang::Java,
        "public class Script { public static void main(String[] a) { Pm.request.headers.upsert(\"X-Id\", \"42\"); } }",
    ),
    (
        ScriptLang::Rust,
        "mod pm;\nfn main() { pm::request::headers::upsert(\"X-Id\", \"42\"); }",
    ),
];

/// What an agent tells the person whose approval a script needs.
pub(crate) const ASK_TO_APPROVE: &str = "Ask the person: “Open the API page of Otto, send a request that uses this script, read the script Otto shows you and choose Run script.”";

/// A script that signs a token itself, for what the login can't express.
pub(crate) const SIGNS: &str = "pm.request.headers.upsert({key: 'x-internal-token', value: pm.jwt.sign({sub: 'my-service'}, pm.environment.get('JWT_KEY'), {expiresInMinutes: 5, keyEncoding: 'base64'})});";

/// The answer to `?how=`: `script` or `jwt`.
pub(crate) fn how(topic: &str) -> Result<Value> {
    match topic {
        "script" => {
            let examples: serde_json::Map<String, Value> = SCRIPTS
                .iter()
                .filter_map(|(lang, code)| {
                    let name = serde_json::to_value(lang).ok()?;
                    Some((name.as_str()?.to_string(), json!(code)))
                })
                .collect();
            Ok(json!({
                "how": "kind script, data {\"code\": \"...\"}, lang one of the names below (js when left out). Only the standard library of the language. What a script prints is its log; one that fails before the send stops it.",
                "sets_a_header": examples,
                "signs_a_token_js": SIGNS,
                "notes": [
                    "To sign a token, prefer the login: how \"jwt\". Its key can be in the Keychain; a script can't read such a key, only a plain environment variable.",
                    format!("A script in another language than js runs only after a person approves its exact text, and again after every change of it. {ASK_TO_APPROVE}")
                ]
            }))
        }
        "jwt" => Ok(json!({
            "how": "kind auth. A new token is signed for every send and put in a header; no script is needed.",
            "example": {"auth": {
                "type": "jwt", "algorithm": "HS256", "signing_key": "{{JWT_KEY}}",
                "key_encoding": "base64", "subject": "my-service", "expires_in_minutes": 5,
                "claims": "{\"role\":\"internal\"}", "header": "x-internal-token", "prefix": ""
            }},
            "members": {
                "algorithm": "HS256, HS384, HS512, RS256 or ES256. RS256 and ES256 take a private key as PEM.",
                "signing_key": "The name of an environment variable in {{ }}, also of one kept in the Keychain; or empty, and a person enters the key once on the API page.",
                "key_encoding": "text: the key as it is. base64: the base64 TEXT of the key is what signs. base64-decoded: the key is given as base64 and its bytes sign.",
                "subject": "Becomes the claim sub; empty: none.",
                "expires_in_minutes": "Becomes the claim exp.",
                "claims": "Further claims, a JSON object as text, or empty. {{variables}} are filled in.",
                "header": "Where the token goes; empty: Authorization.",
                "prefix": "What stands before the token, such as Bearer; empty: the bare token."
            }
        })),
        other => Err(Error::Invalid(format!(
            "how: \"script\" or \"jwt\", not \"{other}\""
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_language_has_an_example_and_a_wrong_topic_is_named() {
        let script = how("script").unwrap();
        let names: Vec<&String> = script["sets_a_header"]
            .as_object()
            .unwrap()
            .keys()
            .collect();
        assert_eq!(names.len(), 6, "{names:?}");
        for lang in ["js", "python", "shell", "go", "java", "rust"] {
            assert!(names.iter().any(|name| *name == lang), "{lang}");
        }
        let auth = &how("jwt").unwrap()["example"]["auth"];
        for member in how("jwt").unwrap()["members"].as_object().unwrap().keys() {
            assert!(auth.get(member).is_some(), "{member}");
        }
        for code in [SCRIPTS[0].1, SIGNS] {
            let request = crate::scripts::ScriptRequest {
                method: "GET".into(),
                url: "https://api.test/".into(),
                headers: json!([]),
                body: String::new(),
            };
            let vars = [("JWT_KEY".to_string(), "aW52ZW50ZWQ=".to_string())].into();
            let out = crate::scripts::run_pre_request(code, &request, &vars);
            assert_eq!(out.error, None, "{code}");
            assert_eq!(out.request.unwrap().headers.as_array().unwrap().len(), 1);
        }
        assert!(how("go").unwrap_err().to_string().contains("\"go\""));
    }
}
