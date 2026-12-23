//! Saved parts of a request (`extras.saved`): its login, header groups and
//! scripts, looked up and put together right before a send. A part that is gone
//! stops the send; nothing is ever sent without it.

use super::*;

pub const GONE_LOGIN: &str =
    "The login preset this request uses no longer exists. Choose another one in Auth.";
pub const GONE_HEADERS: &str =
    "A headers preset this request uses no longer exists. Remove it in Headers.";
pub const GONE_SCRIPT: &str =
    "A script preset this request uses no longer exists. Remove it in Scripts.";

const FOR_A_PERSON: &str = "An agent can't do that: ask a person to do it on the API page of Otto.";

/// The ids of saved parts a request points at, in the order they apply.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct SavedLinks {
    pub auth: Option<Id>,
    pub headers: Vec<Id>,
    pub pre: Vec<Id>,
    pub post: Vec<Id>,
}

impl SavedLinks {
    /// The links in `extras.saved`; the error of one that can't be read.
    pub fn of(extras: Option<&Value>) -> otto_core::Result<Self> {
        match extras.and_then(|extras| extras.get("saved")) {
            None | Some(Value::Null) => Ok(Self::default()),
            Some(saved) => serde_json::from_value(saved.clone()).map_err(|_| {
                otto_core::Error::Invalid(
                    "extras.saved must be {auth?: id, headers?: [id], pre?: [id], post?: [id]}"
                        .into(),
                )
            }),
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Every link with the kind it must have.
    pub fn all(&self) -> Vec<(ApiSavedKind, &Id)> {
        let auth = self.auth.iter().map(|id| (ApiSavedKind::Auth, id));
        let headers = self.headers.iter().map(|id| (ApiSavedKind::Headers, id));
        let scripts = self.pre.iter().chain(&self.post);
        auth.chain(headers)
            .chain(scripts.map(|id| (ApiSavedKind::Script, id)))
            .collect()
    }

    /// Write them into `extras.saved`, or take the member away when none is left.
    pub fn store(&self, extras: &mut serde_json::Map<String, Value>) {
        let mut saved = serde_json::Map::new();
        if let Some(id) = &self.auth {
            saved.insert("auth".into(), json!(id));
        }
        for (name, ids) in [
            ("headers", &self.headers),
            ("pre", &self.pre),
            ("post", &self.post),
        ] {
            if !ids.is_empty() {
                saved.insert(name.into(), json!(ids));
            }
        }
        if saved.is_empty() {
            extras.remove("saved");
        } else {
            extras.insert("saved".into(), Value::Object(saved));
        }
    }
}

/// What a send answers for a link of `kind` to a part that is gone.
pub fn gone(kind: ApiSavedKind) -> EngineError {
    EngineError::Conflict(
        match kind {
            ApiSavedKind::Auth => GONE_LOGIN,
            ApiSavedKind::Headers => GONE_HEADERS,
            ApiSavedKind::Script => GONE_SCRIPT,
        }
        .into(),
    )
}

/// The part `id` of `kind` as `repo` reaches it from `wid`, else [`gone`].
pub async fn linked_part(
    repo: &ApiClientRepo,
    wid: &Id,
    kind: ApiSavedKind,
    id: &str,
) -> EngineResult<ApiSavedPart> {
    match repo.get_saved_part(id).await {
        Ok(part) if part.kind == kind && repo.reaches(&part.workspace_id, wid) => Ok(part),
        Ok(_) | Err(otto_core::Error::NotFound(_)) => Err(gone(kind)),
        Err(error) => Err(error.into()),
    }
}

/// The auth object of the saved login `id`, for a send.
pub async fn saved_login(repo: &ApiClientRepo, wid: &Id, id: &str) -> EngineResult<Value> {
    let part = linked_part(repo, wid, ApiSavedKind::Auth, id).await?;
    let auth = part.data.get("auth").cloned().unwrap_or(Value::Null);
    if login_needs_key(&auth) {
        return Err(EngineError::Conflict(needs_key_text(&part.name)));
    }
    if auth["type"] == "oauth2" && !has_member(&auth, "access_token") {
        return Err(EngineError::Conflict(format!(
            "The preset “{}” has no token yet. Get one in Auth or in Presets.",
            part.name
        )));
    }
    Ok(auth)
}

/// Put the saved login `req` names (`saved_auth`, or the guard beside a stored
/// link) in place of its own. An `agent` is told that a missing key is for a
/// person to enter.
pub(crate) async fn put_saved_login(
    repo: &ApiClientRepo,
    wid: &Id,
    req: &mut ExecuteApiReq,
    agent: bool,
) -> EngineResult<()> {
    let guard = api_secrets::saved_guard(&req.auth).map(str::to_string);
    req.auth = api_secrets::without_guard(req.auth.take());
    if req.saved_auth.is_none() {
        req.saved_auth = guard;
    }
    if let Some(id) = &req.saved_auth {
        req.auth = match saved_login(repo, wid, id).await {
            Err(EngineError::Conflict(text)) if agent && text != GONE_LOGIN => {
                return Err(EngineError::Conflict(format!("{text} {FOR_A_PERSON}")));
            }
            login => login?,
        };
    }
    Ok(())
}

/// The answer to a send with a login nobody entered the key of.
pub fn needs_key_text(name: &str) -> String {
    format!("The preset “{name}” needs a key. Enter it in Auth or in Presets.")
}

/// Whether a member of `auth` has a value: its text, or a marker for one in
/// the Keychain.
fn has_member(auth: &Value, member: &str) -> bool {
    match auth.get(member) {
        Some(Value::String(text)) => !text.is_empty(),
        Some(value) => api_secrets::marker_ref(value).is_some(),
        None => false,
    }
}

/// Whether `auth` is a login whose secret nobody entered: a send would go out
/// without it. A `{{NAME}}` counts as one.
pub fn login_needs_key(auth: &Value) -> bool {
    let set = |member: &str| has_member(auth, member);
    match auth.get("type").and_then(Value::as_str).unwrap_or("none") {
        "bearer" => !set("token"),
        // A name without a password is a login some services take.
        "basic" => !set("password") && !set("username"),
        "api_key" => !set("value"),
        "oauth2" => match auth.get("grant").and_then(Value::as_str) {
            Some("client_credentials") => !set("client_secret"),
            Some("password") => !set("password"),
            _ => false,
        },
        "jwt" => !set("signing_key"),
        _ => false,
    }
}

/// One script of a request; `name` is `None` for the request's own.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct RequestScript {
    pub name: Option<String>,
    pub code: String,
    /// As stored; read when it runs, so that an unknown one stops the send.
    #[serde(default)]
    pub lang: Value,
}

impl RequestScript {
    /// Run it; also its text as [`ScriptSecrets::check_pre`] reads it, which
    /// looks for the names of variables in quotes: in another language than
    /// JavaScript the ones it did read.
    async fn run(
        &self,
        runner: &ScriptRunner<'_>,
        phase: Phase<'_>,
        vars: &BTreeMap<String, String>,
    ) -> (api_scripts::ScriptOutcome, String) {
        match ScriptLang::of(&self.lang) {
            Ok(ScriptLang::Js) => {
                let (out, _) = runner.run(ScriptLang::Js, &self.code, phase, vars).await;
                (out, self.code.clone())
            }
            Ok(lang) => {
                let (out, read) = runner.run(lang, &self.code, phase, vars).await;
                let read: String = read.iter().map(|name| format!("'{name}' ")).collect();
                (out, read)
            }
            Err(error) => {
                let out = api_scripts::ScriptOutcome {
                    error: Some(error),
                    ..Default::default()
                };
                (out, String::new())
            }
        }
    }
}

/// Where `extras.scripts` keeps the language of its `phase`.
pub(crate) fn lang_member(phase: &str) -> &'static str {
    match phase {
        "post" => "post_lang",
        _ => "pre_lang",
    }
}

/// The scripts of `extras` for `phase` (`pre` | `post`), in the order they run:
/// the text of a stored request, or the list [`with_saved_parts`] left.
pub(crate) fn scripts_of(extras: &Value, phase: &str) -> Vec<RequestScript> {
    let scripts = match extras.get("scripts").and_then(|scripts| scripts.get(phase)) {
        Some(Value::String(code)) => vec![RequestScript {
            name: None,
            code: code.clone(),
            lang: extras["scripts"][lang_member(phase)].clone(),
        }],
        Some(list @ Value::Array(_)) => serde_json::from_value(list.clone()).unwrap_or_default(),
        _ => Vec::new(),
    };
    scripts
        .into_iter()
        .filter(|script| !script.code.trim().is_empty())
        .collect()
}

/// `request` as it is sent: with the headers of its saved groups before its
/// own and all its scripts in `extras.scripts` as a list. Its saved login is
/// put in by the send itself ([`saved_login`]), which reads it every time; here
/// it must only exist. For the engine only, never stored or returned.
pub async fn with_saved_parts(
    repo: &ApiClientRepo,
    wid: &Id,
    mut request: ApiRequest,
) -> EngineResult<ApiRequest> {
    let links = SavedLinks::of(request.extras.as_ref())?;
    if links.is_empty() {
        // The link was dropped by something that did not know it.
        return match api_secrets::saved_guard(&request.auth) {
            Some(_) => Err(gone(ApiSavedKind::Auth)),
            None => Ok(request),
        };
    }
    let mut groups = Vec::with_capacity(links.headers.len() + 1);
    for id in &links.headers {
        let part = linked_part(repo, wid, ApiSavedKind::Headers, id).await?;
        groups.push(part.data["headers"].clone());
    }
    let message = is_message(&request);
    let mut extras = request.extras.take().unwrap_or(Value::Null);
    if !groups.is_empty() {
        let own = if message {
            extras.pointer_mut("/message/headers")
        } else {
            Some(&mut request.headers)
        };
        if let Some(own) = own {
            groups.push(own.take());
            *own = merge_headers(&groups);
        } else if let Some(body) = extras.get_mut("message").and_then(Value::as_object_mut) {
            body.insert("headers".into(), merge_headers(&groups));
        }
    }
    if message {
        request.extras = Some(extras);
        return Ok(request);
    }
    if let Some(id) = &links.auth {
        linked_part(repo, wid, ApiSavedKind::Auth, id).await?;
    } else if api_secrets::saved_guard(&request.auth).is_some() {
        return Err(gone(ApiSavedKind::Auth));
    }
    for (phase, ids) in [("pre", &links.pre), ("post", &links.post)] {
        if ids.is_empty() {
            continue;
        }
        let mut steps = Vec::with_capacity(ids.len() + 1);
        for id in ids {
            let part = linked_part(repo, wid, ApiSavedKind::Script, id).await?;
            steps.push(json!({
                "name": part.name,
                "code": part.data["code"],
                "lang": part.data["lang"],
            }));
        }
        if let Some(own) = extras["scripts"][phase].as_str() {
            let lang = &extras["scripts"][lang_member(phase)];
            steps.push(json!({"name": null, "code": own, "lang": lang}));
        }
        if !extras["scripts"].is_object() {
            extras["scripts"] = json!({});
        }
        extras["scripts"][phase] = Value::Array(steps);
    }
    request.extras = Some(extras);
    Ok(request)
}

fn row_name(row: &Value) -> Option<String> {
    let on = row.get("enabled").and_then(Value::as_bool) != Some(false);
    let name = row.get("key").and_then(Value::as_str).unwrap_or("").trim();
    (on && !name.is_empty()).then(|| name.to_ascii_lowercase())
}

/// The rows of all `layers` as sent: a layer replaces the rows of the EARLIER
/// ones that have one of its names (any case). Two rows of one name in one
/// layer both stay, and a row that is off counts nowhere.
pub fn merge_headers(layers: &[Value]) -> Value {
    let mut out: Vec<(String, Value)> = Vec::new();
    for layer in layers {
        let rows: Vec<(String, Value)> = layer
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|row| Some((row_name(row)?, row.clone())))
            .collect();
        out.retain(|(name, _)| !rows.iter().any(|(new, _)| new == name));
        out.extend(rows);
    }
    Value::Array(out.into_iter().map(|(_, row)| row).collect())
}

/// The rows of a saved `group` as the request's own: without the names a
/// `later` layer has, so what is sent stays the same.
pub fn headers_copy(group: &Value, later: &[Value]) -> Vec<Value> {
    let taken: BTreeSet<String> = later
        .iter()
        .filter_map(Value::as_array)
        .flatten()
        .filter_map(row_name)
        .collect();
    group
        .as_array()
        .into_iter()
        .flatten()
        .filter(|row| row_name(row).is_some_and(|name| !taken.contains(&name)))
        .cloned()
        .collect()
}

/// A saved script before the request's `own` code. As a function, so that a
/// `return` in it doesn't skip the rest and its names stay its own.
pub fn script_copy(name: &str, code: &str, own: &str) -> String {
    if own.trim().is_empty() {
        return code.to_string();
    }
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    format!(
        "// {name}\n(function () {{\n{}\n}})();\n{own}",
        code.trim_end()
    )
}

/// `request` for an export to a tool that knows no links: headers and scripts
/// written into it, the login as its type (its secrets are markers, which no
/// exporter writes). A part that is gone is left out, and so are scripts such
/// a tool can't run: those not in JavaScript.
pub async fn for_export(repo: &ApiClientRepo, wid: &Id, mut request: ApiRequest) -> ApiRequest {
    let Ok(links) = SavedLinks::of(request.extras.as_ref()) else {
        return request;
    };
    request.auth = api_secrets::without_guard(request.auth);
    if links.is_empty() {
        return request;
    }
    let mut extras = request.extras.take().unwrap_or(Value::Null);
    let part = |kind, id: Id| async move { linked_part(repo, wid, kind, &id).await.ok() };
    let mut groups = Vec::new();
    for id in links.headers.iter().cloned() {
        if let Some(part) = part(ApiSavedKind::Headers, id).await {
            groups.push(part.data["headers"].clone());
        }
    }
    let message = extras["transport"] == MESSAGE_TRANSPORT;
    if !groups.is_empty() {
        if message && extras["message"].is_object() {
            groups.push(extras["message"]["headers"].clone());
            extras["message"]["headers"] = merge_headers(&groups);
        } else if !message {
            groups.push(request.headers.take());
            request.headers = merge_headers(&groups);
        }
    }
    for (phase, ids) in [("pre", &links.pre), ("post", &links.post)] {
        let js = |lang: &Value| ScriptLang::of(lang) == Ok(ScriptLang::Js);
        let mut code = extras["scripts"][phase].as_str().unwrap_or("").to_string();
        if !js(&extras["scripts"][lang_member(phase)]) {
            code.clear();
        }
        for id in ids.iter().rev().cloned() {
            let part = part(ApiSavedKind::Script, id).await;
            if let Some(part) = part.filter(|part| js(&part.data["lang"])) {
                code = script_copy(&part.name, part.data["code"].as_str().unwrap_or(""), &code);
            }
        }
        if !ids.is_empty() && !code.is_empty() {
            if !extras["scripts"].is_object() {
                extras["scripts"] = json!({});
            }
            extras["scripts"][phase] = json!(code);
            if let Some(scripts) = extras["scripts"].as_object_mut() {
                scripts.remove(lang_member(phase));
            }
        }
    }
    if let Some(id) = links.auth {
        request.auth = match part(ApiSavedKind::Auth, id).await {
            Some(part) => part.data["auth"].clone(),
            None => json!({"type": "none"}),
        };
    }
    if let Some(extras) = extras.as_object_mut() {
        extras.remove("saved");
    }
    request.extras = Some(extras);
    request
}

/// Run the scripts before a send, each on its own: the next one sees the
/// request and the variables the last one left. The first that fails stops
/// the send; the error names a saved one.
pub(crate) async fn run_pre_scripts(
    runner: &ScriptRunner<'_>,
    scripts: &[RequestScript],
    exec: &mut ExecuteApiReq,
    vars: &mut serde_json::Map<String, Value>,
    env_blob: &BTreeMap<String, String>,
    secret_keys: &[String],
) -> Result<(), String> {
    for script in scripts {
        let before = ScriptRequest {
            method: exec.method.clone(),
            url: exec.url.clone(),
            headers: exec.headers.clone(),
            body: exec.body.clone(),
        };
        // Scripts see `{{KEY}}` placeholders, never Keychain values (they are
        // substituted at send, after the binding check).
        let secrets = ScriptSecrets::new(vars, env_blob, secret_keys);
        let seen = secrets.script_vars(vars);
        let (mut out, names) = script.run(runner, Phase::Pre(&before), &seen).await;
        let failed = match out.error.take() {
            Some(error) => Some(match &script.name {
                Some(_) => error,
                None => format!("pre-request script failed: {error}"),
            }),
            None => secrets.check_pre(&names, &before, &out).err(),
        };
        if let Some(error) = failed {
            return Err(match &script.name {
                Some(name) => format!("Preset “{name}” failed: {error}"),
                None => error,
            });
        }
        secrets.restore(&mut out.vars);
        if let Some(changed) = out.request {
            exec.method = changed.method;
            exec.url = changed.url;
            exec.headers = changed.headers;
            exec.body = changed.body;
        }
        merge_string_vars(vars, &out.vars);
    }
    Ok(())
}

/// What one script after a send came to.
pub(crate) struct AfterScript {
    pub tests: Vec<api_scripts::ScriptTest>,
    /// Why it failed, without the words around it.
    pub error: Option<String>,
    pub name: Option<String>,
}

impl AfterScript {
    /// The line for a script that failed; `own` starts it for the request's own.
    pub fn failure(&self, own: &str) -> Option<String> {
        let error = self.error.as_ref()?;
        Some(match &self.name {
            Some(name) => format!("Preset “{name}” failed: {error}"),
            None => format!("{own}: {error}"),
        })
    }
}

/// Run the scripts after a send, each on its own. One that fails does not
/// keep the next from running: the request is out already.
pub(crate) async fn run_post_scripts(
    runner: &ScriptRunner<'_>,
    scripts: &[RequestScript],
    response: &ApiResponse,
    vars: &mut serde_json::Map<String, Value>,
    env_blob: &BTreeMap<String, String>,
    secret_keys: &[String],
) -> Vec<AfterScript> {
    if scripts.is_empty() {
        return Vec::new();
    }
    let text = |header: &Value, member: &str| {
        let value = header.get(member).and_then(Value::as_str);
        value.unwrap_or("").to_string()
    };
    let headers = response
        .headers
        .as_array()
        .into_iter()
        .flatten()
        .map(|h| (text(h, "key").to_ascii_lowercase(), text(h, "value")))
        .filter(|(name, _)| !name.is_empty())
        .collect();
    let view = ScriptResponse {
        code: response.status,
        status: response.status_text.clone(),
        response_time: response.duration_ms,
        headers,
        body_text: response.body.clone(),
    };
    let mut done = Vec::with_capacity(scripts.len());
    for script in scripts {
        let secrets = ScriptSecrets::new(vars, env_blob, secret_keys);
        let seen = secrets.script_vars(vars);
        let (mut out, _) = script.run(runner, Phase::Post(&view), &seen).await;
        if out.error.is_none() {
            secrets.restore(&mut out.vars);
            merge_string_vars(vars, &out.vars);
        }
        done.push(AfterScript {
            tests: out.tests,
            error: out.error,
            name: script.name.clone(),
        });
    }
    done
}
