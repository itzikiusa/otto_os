//! What a script asks of Otto, whatever its language: the request, the
//! response, the variables, tests and signing, with the names, answers and
//! errors of `pm` in JavaScript (`scripts.rs`). The libraries in `lib/` only
//! carry the questions here.
//!
//! A question is the number of its texts, the operation and its arguments; an
//! answer is a tag and a text. Every text ends with a NUL. Tags: `s` text, `f`
//! a file with the text, `n` nothing there, `o` done, `e` what is wrong.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use serde_json::{json, Map, Value};

use crate::jwt;
use crate::scripts::{ScriptRequest, ScriptResponse, ScriptTest};

/// A longer answer goes through a file: a shell reads a pipe byte by byte.
const INLINE: usize = 4096;
const MOST_TESTS: usize = 10_000;

/// What the script runs on.
#[derive(Clone, Copy)]
pub enum Phase<'a> {
    Pre(&'a ScriptRequest),
    Post(&'a ScriptResponse),
}

enum Reply {
    Text(String),
    Nothing,
    Done,
}

type Answer = Result<Reply, String>;

pub(super) struct Session<'a> {
    pub request: Option<ScriptRequest>,
    response: Option<&'a ScriptResponse>,
    body: Option<Result<Value, String>>,
    pub vars: BTreeMap<String, String>,
    pub tests: Vec<ScriptTest>,
    /// The variables it read.
    pub read: BTreeSet<String>,
    /// The line of its text and the message.
    pub failed: Option<(Option<u32>, String)>,
    /// The line of the last command that failed (shell).
    pub last_line: Option<u32>,
    /// Where long answers are written; the script only reads there.
    dir: PathBuf,
    files: u32,
    now: fn() -> i64,
    heard: Vec<u8>,
    /// The NULs in `heard`.
    ends: usize,
}

impl<'a> Session<'a> {
    pub fn new(
        phase: Phase<'a>,
        vars: &BTreeMap<String, String>,
        dir: PathBuf,
        now: fn() -> i64,
    ) -> Self {
        let (request, response) = match phase {
            Phase::Pre(request) => (Some(request.clone()), None),
            Phase::Post(response) => (None, Some(response)),
        };
        Self {
            request,
            response,
            body: None,
            vars: vars.clone(),
            tests: Vec::new(),
            read: BTreeSet::new(),
            failed: None,
            last_line: None,
            dir,
            files: 0,
            now,
            heard: Vec::new(),
            ends: 0,
        }
    }

    /// Take in what the script sent; the answers to every whole question.
    pub fn hear(&mut self, bytes: &[u8]) -> Vec<u8> {
        self.heard.extend_from_slice(bytes);
        self.ends += bytes.iter().filter(|b| **b == 0).count();
        let mut out = Vec::new();
        while let Some(question) = self.next_question() {
            let texts: Vec<&str> = question.iter().map(String::as_str).collect();
            let (tag, text) = match self.answer(&texts) {
                Ok(Reply::Text(text)) => self.carry(text),
                Ok(Reply::Nothing) => ('n', String::new()),
                Ok(Reply::Done) => ('o', String::new()),
                Err(wrong) => ('e', wrong.replace('\0', " ")),
            };
            out.extend(format!("{tag}\0{text}\0").into_bytes());
        }
        out
    }

    fn next_question(&mut self) -> Option<Vec<String>> {
        if self.ends == 0 {
            return None;
        }
        let mut parts = self.heard.split(|b| *b == 0);
        let count = parts.next().and_then(|n| std::str::from_utf8(n).ok());
        let count: usize = count.and_then(|n| n.parse().ok()).unwrap_or(0);
        if self.ends <= count {
            return None;
        }
        let texts: Vec<&[u8]> = parts.take(count).collect();
        let head = self.heard.iter().position(|b| *b == 0).unwrap_or(0) + 1;
        let used = head + texts.iter().map(|text| text.len() + 1).sum::<usize>();
        let texts = texts
            .into_iter()
            .map(|text| String::from_utf8_lossy(text).into_owned())
            .collect();
        self.heard.drain(..used);
        self.ends -= count + 1;
        Some(texts)
    }

    fn carry(&mut self, text: String) -> (char, String) {
        if text.len() <= INLINE && !text.contains('\0') {
            return ('s', text);
        }
        self.files += 1;
        let path = self.dir.join(format!("answer-{}", self.files));
        match std::fs::write(&path, text) {
            Ok(()) => ('f', path.to_string_lossy().into_owned()),
            Err(e) => ('e', format!("the answer could not be handed over: {e}")),
        }
    }

    fn answer(&mut self, question: &[&str]) -> Answer {
        match question {
            ["fail", line, message] => {
                let message = message.trim().to_string();
                self.failed.get_or_insert((line.parse().ok(), message));
                Ok(Reply::Done)
            }
            ["line", line] => {
                self.last_line = line.parse().ok();
                Ok(Reply::Done)
            }
            ["var.get", key] => {
                self.read.insert(key.to_string());
                Ok(maybe(self.vars.get(*key).cloned()))
            }
            ["var.has", key] => Ok(maybe(self.vars.contains_key(*key).then(String::new))),
            ["var.set", key, value] => {
                self.vars.insert(key.to_string(), value.to_string());
                Ok(Reply::Done)
            }
            ["var.unset", key] => {
                self.vars.remove(*key);
                Ok(Reply::Done)
            }
            ["var.all"] => {
                self.read.extend(self.vars.keys().cloned());
                Ok(Reply::Text(json!(self.vars).to_string()))
            }
            ["jwt", claims, key, options @ ..] => self.sign(claims, key, options),
            ["hmac", text, key, options @ ..] => hmac(text, key, options),
            ["test", rest @ ..] => self.test(rest),
            [what, rest @ ..] if what.starts_with("request.") => self.on_request(what, rest),
            [what, rest @ ..] if what.starts_with("response.") => self.on_response(what, rest),
            _ => Err("Otto does not know this question.".into()),
        }
    }

    fn on_request(&mut self, what: &str, args: &[&str]) -> Answer {
        let request = self.request.as_mut().ok_or(
            "pm.request is there before the request is sent; this script runs after the response.",
        )?;
        let field = match what {
            "request.method" => &mut request.method,
            "request.url" => &mut request.url,
            "request.body" => &mut request.body,
            _ => return on_headers(&mut request.headers, what, args),
        };
        Ok(match args {
            [] => Reply::Text(field.clone()),
            [value, ..] => {
                *field = value.to_string();
                Reply::Done
            }
        })
    }

    fn on_response(&mut self, what: &str, args: &[&str]) -> Answer {
        let response = self.response.ok_or(
            "pm.response is there after the response; this script runs before the request is sent.",
        )?;
        Ok(match (what, args) {
            ("response.code", []) => Reply::Text(response.code.to_string()),
            ("response.status", []) => Reply::Text(response.status.clone()),
            ("response.time", []) => Reply::Text(response.response_time.to_string()),
            ("response.text", []) => Reply::Text(response.body_text.clone()),
            ("response.headers", []) => Reply::Text(json!(response.headers).to_string()),
            ("response.header", [name]) => {
                maybe(response.headers.get(&name.to_lowercase()).cloned())
            }
            ("response.json", [path]) => {
                let text = &response.body_text;
                let body = self.body.get_or_insert_with(|| {
                    serde_json::from_str(text)
                        .map_err(|e| format!("The body of the response is not JSON: {e}."))
                });
                let body = body.as_ref().map_err(Clone::clone)?;
                maybe(crate::rest::json_path(body, path).map(|value| match value {
                    Value::String(text) => text.clone(),
                    other => other.to_string(),
                }))
            }
            _ => return Err("Otto does not know this question.".into()),
        })
    }

    fn test(&mut self, args: &[&str]) -> Answer {
        if self.response.is_none() {
            return Err("pm.test is for the script after the response.".into());
        }
        if self.tests.len() >= MOST_TESTS {
            return Err(format!("A script has at most {MOST_TESTS} tests."));
        }
        let [name, error @ ..] = args else {
            return Err("pm.test needs a name.".into());
        };
        self.tests.push(ScriptTest {
            name: name.to_string(),
            passed: error.is_empty(),
            error: error.first().map(|text| text.trim().to_string()),
        });
        Ok(Reply::Done)
    }

    fn sign(&self, claims: &str, key: &str, options: &[&str]) -> Answer {
        let Ok(Value::Object(mut claims)) = serde_json::from_str::<Value>(claims) else {
            return Err(
                r#"pm.jwt.sign: the claims are an object, for example { sub: "me" }."#.into(),
            );
        };
        has_key(key, "pm.jwt.sign")?;
        let (mut algorithm, mut encoding, mut minutes) = ("HS256", "text", None);
        for option in options {
            match option.split_once('=') {
                Some(("algorithm", value)) => algorithm = value,
                Some(("keyEncoding", value)) => encoding = value,
                Some(("expiresInMinutes", value)) => minutes = Some(value),
                _ => {
                    return Err(format!(
                        "pm.jwt.sign knows algorithm, expiresInMinutes and keyEncoding, not “{option}”."
                    ))
                }
            }
        }
        if !["HS256", "HS384", "HS512"].contains(&algorithm) {
            return Err(r#"pm.jwt.sign supports HS256, HS384 and HS512. For RS256 and ES256 use the login type "Signed token (JWT)"."#.into());
        }
        if let Some(minutes) = minutes {
            let minutes: f64 = minutes
                .parse()
                .ok()
                .filter(|m: &f64| m.is_finite() && *m > 0.0)
                .ok_or("pm.jwt.sign: expiresInMinutes is a number above 0.")?;
            let ends = (self.now)().saturating_add((minutes * 60.0).round() as i64);
            claims.insert("exp".into(), ends.into());
        }
        if !["text", "base64", "base64-decoded"].contains(&encoding) {
            return Err("pm.jwt.sign: keyEncoding is 'text', 'base64' or 'base64-decoded'.".into());
        }
        let key = jwt::hmac_key(key, encoding).ok_or("pm.jwt.sign: the key is not base64.")?;
        whole_numbers(&mut claims);
        let input = jwt::signing_input(algorithm, &Value::Object(claims).to_string());
        let digest = jwt::hmac_sign(algorithm, &key, input.as_bytes()).unwrap_or_default();
        Ok(Reply::Text(format!(
            "{input}.{}",
            URL_SAFE_NO_PAD.encode(digest)
        )))
    }
}

fn maybe(text: Option<String>) -> Reply {
    text.map_or(Reply::Nothing, Reply::Text)
}

fn on_headers(headers: &mut Value, what: &str, args: &[&str]) -> Answer {
    if !headers.is_array() {
        *headers = json!([]);
    }
    let Some(rows) = headers.as_array_mut() else {
        return Ok(Reply::Nothing);
    };
    let is = |row: &Value, name: &str| {
        let key = row["key"].as_str().unwrap_or("");
        key.to_lowercase() == name.to_lowercase()
    };
    match (what, args) {
        ("request.header.get", [name]) => {
            let row = rows.iter().find(|row| is(row, name));
            Ok(maybe(row.map(|row| {
                row["value"].as_str().unwrap_or("").to_string()
            })))
        }
        ("request.header.remove", [name]) => {
            rows.retain(|row| !is(row, name));
            Ok(Reply::Done)
        }
        ("request.header.add" | "request.header.upsert", [name, value]) => {
            let same = what.ends_with("upsert");
            match rows.iter_mut().find(|row| same && is(row, name)) {
                Some(row) => row["value"] = json!(value),
                None => rows.push(json!({"key": name, "value": value, "enabled": true})),
            }
            Ok(Reply::Done)
        }
        _ => Err("Otto does not know this question.".into()),
    }
}

fn hmac(text: &str, key: &str, options: &[&str]) -> Answer {
    has_key(key, "pm.crypto.hmacSha256")?;
    let digest = jwt::hmac_sign("HS256", key.as_bytes(), text.as_bytes()).unwrap_or_default();
    match options {
        [] | ["hex"] => Ok(Reply::Text(hex::encode(digest))),
        ["base64"] => Ok(Reply::Text(STANDARD.encode(digest))),
        _ => Err("pm.crypto.hmacSha256 answers in 'hex' or 'base64'.".into()),
    }
}

/// A key and not the `{{NAME}}` a script sees in place of a Keychain value.
fn has_key(key: &str, what: &str) -> Result<(), String> {
    let inner = key
        .trim()
        .strip_prefix("{{")
        .and_then(|k| k.strip_suffix("}}"));
    if key.is_empty() || inner.is_some_and(|name| !name.contains(['{', '}'])) {
        return Err(format!(
            r#"{what} has no key to sign with. A script never sees a key from the Keychain: use the login type "Signed token (JWT)" instead."#
        ));
    }
    Ok(())
}

/// `5.0` as `5`, as JavaScript writes it.
fn whole_numbers(claims: &mut Map<String, Value>) {
    fn fix(value: &mut Value) {
        match value {
            Value::Number(number) => {
                let whole = number.as_f64().filter(|_| number.is_f64());
                if let Some(whole) = whole.filter(|n| n.fract() == 0.0 && n.abs() < 1e15) {
                    *value = json!(whole as i64);
                }
            }
            Value::Array(all) => all.iter_mut().for_each(fix),
            Value::Object(all) => all.values_mut().for_each(fix),
            _ => {}
        }
    }
    claims.values_mut().for_each(fix);
}
