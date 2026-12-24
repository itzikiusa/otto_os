//! Saved parts ("presets" on the page): a login, a group of headers or a script
//! kept under a name and used by many requests, which point at it from
//! `extras.saved`. The rules behind the routes ([`http`]); what a send does with
//! them is in `engine::links`.
//!
//! A login's secrets are in the Keychain under `otto.api.saved.<id>`, with the
//! hosts a person let them go to. An agent makes and uses parts, but it reads
//! no value, adds no host and changes no login that holds a key.

use std::collections::BTreeSet;
use std::sync::Arc;

use otto_core::api::{
    ApiOverviewSavedPart, ApiSavedKind, ApiSavedPart, ApiSavedPartSkip, ApiSavedPartUse,
    ApiSavedPartUses, ScriptLang, UpsertApiSavedPartReq, UseApiSavedPartReq, UseApiSavedPartResp,
};
use otto_core::domain::{ApiRequest, User};
use otto_core::event::Event;
use otto_core::{Error, Id, Result};
use otto_state::{ApiClientRepo, NewApiRequest};
use serde_json::{json, Map, Value};

use crate::engine::{
    agent_marker_hosts, headers_copy, is_message, lang_member, linked_part, login_needs_key,
    script_copy, ApiClientCtx, SavedLinks,
};
use crate::request_auth::{bind_copy, row_of, Blob, EXTRAS_MAX_BYTES};
use crate::secrets as api_secrets;
use how::ASK_TO_APPROVE;

pub(crate) mod how;
pub mod http;
#[cfg(test)]
mod tests;

/// Who asks. `agent`: by credential or header (`engine::is_agent_caller`).
#[derive(Clone, Copy)]
pub struct Caller<'a> {
    pub user: &'a User,
    pub agent: bool,
}

impl Caller<'_> {
    fn person(&self, what: &str) -> Result<()> {
        if self.agent {
            return Err(Error::Forbidden(format!("only a person can {what}")));
        }
        Ok(())
    }
}

type Ctx = Arc<dyn ApiClientCtx>;

fn changed(ctx: &Ctx, ws: &Id, kind: &str, id: Option<&Id>, deleted: bool) {
    ctx.broadcast(Event::ApiClientChanged {
        workspace_id: ws.clone(),
        kind: kind.into(),
        id: id.cloned(),
        deleted,
    });
}

/// `part` as it is answered: its hosts, whether its key is missing, and for an
/// agent no header value that looks like a secret.
async fn shown(ctx: &Ctx, mut part: ApiSavedPart, used_by: i64, agent: bool) -> ApiSavedPart {
    part.used_by = used_by;
    match part.kind {
        ApiSavedKind::Auth => {
            part.needs_key = login_needs_key(&part.data["auth"]);
            if has_marker(&part.data["auth"]) {
                let entry = api_secrets::saved_ref(&part.id);
                let blob = api_secrets::load_blob_async(ctx.secrets(), &entry).await;
                part.hosts = api_secrets::sent_hosts(&blob).into_iter().collect();
            }
        }
        ApiSavedKind::Headers if agent => {
            part.data["headers"] = api_secrets::mask_kv_rows(&part.data["headers"]);
        }
        _ => {}
    }
    part
}

fn has_marker(auth: &Value) -> bool {
    auth.as_object()
        .is_some_and(|map| map.values().any(|v| api_secrets::marker_ref(v).is_some()))
}

/// Every part the caller may read, by kind and name.
pub async fn list(ctx: &Ctx, caller: Caller<'_>, wid: &Id) -> Result<Vec<ApiSavedPart>> {
    ctx.require_viewer(caller.user, wid).await?;
    let repo = ctx.view_repo_for(caller.user).await?;
    let uses = repo.saved_part_use_counts(wid).await?;
    let mut out = Vec::new();
    for part in repo.list_saved_parts(wid).await? {
        let used_by = uses.get(&part.id).copied().unwrap_or(0);
        out.push(shown(ctx, part, used_by, caller.agent).await);
    }
    Ok(out)
}

/// Create a part in `wid`.
pub async fn create(
    ctx: &Ctx,
    caller: Caller<'_>,
    wid: &Id,
    req: UpsertApiSavedPartReq,
) -> Result<ApiSavedPart> {
    ctx.require_editor(caller.user, wid).await?;
    let kind = req
        .kind
        .ok_or_else(|| Error::Invalid("kind is auth, headers or script".into()))?;
    let name = part_name(req.name.as_deref().unwrap_or(""))?;
    let data = req
        .data
        .ok_or_else(|| Error::Invalid("data is missing".into()))?;
    let repo = ctx.repo_for(&caller.user.id).await?;
    // The secret is in the Keychain before the row exists.
    let id = otto_core::new_id();
    let (data, blob) = checked_data(ctx, &repo, caller, wid, &id, kind, data, None).await?;
    let entry = api_secrets::saved_ref(&id);
    if !blob.is_empty() {
        api_secrets::store_blob_async(ctx.secrets(), &entry, &blob).await?;
    }
    let made = repo
        .insert_saved_part(&id, wid, kind, &name, &data, caller.agent)
        .await;
    let made = match made {
        Ok(made) => made,
        Err(error) => {
            if !blob.is_empty() {
                let _ = otto_core::secrets::delete_async(ctx.secrets(), &entry).await;
            }
            return Err(error);
        }
    };
    changed(ctx, wid, "saved_part", Some(&id), false);
    Ok(shown(ctx, made, 0, caller.agent).await)
}

/// The part `id`, which the caller may change.
async fn editable(ctx: &Ctx, caller: Caller<'_>, wid: &Id, id: &Id) -> Result<ApiSavedPart> {
    ctx.require_editor(caller.user, wid).await?;
    let part = ctx.repo().get_saved_part(id).await?;
    ctx.require_editor(caller.user, &part.workspace_id).await?;
    Ok(part)
}

/// Change a part; what is absent in `req` stays.
pub async fn update(
    ctx: &Ctx,
    caller: Caller<'_>,
    wid: &Id,
    id: &Id,
    req: UpsertApiSavedPartReq,
) -> Result<ApiSavedPart> {
    let _guard = api_secrets::request_guard(id).await;
    let was = editable(ctx, caller, wid, id).await?;
    if req.expected_updated_at.is_some_and(|v| v != was.updated_at) {
        return Err(otto_state::api_saved_parts::stale_saved_part());
    }
    if req.kind.is_some_and(|kind| kind != was.kind) {
        return Err(Error::Invalid(
            "the kind of a preset can't change; make a new one".into(),
        ));
    }
    let name = match &req.name {
        Some(name) => part_name(name)?,
        None => was.name.clone(),
    };
    let repo = ctx.repo_for(&caller.user.id).await?;
    let entry = api_secrets::saved_ref(id);
    let before = match was.kind {
        ApiSavedKind::Auth => api_secrets::load_blob_checked_async(ctx.secrets(), &entry).await?,
        _ => Blob::new(),
    };
    let (data, mut blob) = match req.data {
        Some(mut data) => {
            if req.merge {
                data = match was.kind {
                    ApiSavedKind::Auth => {
                        json!({"auth": merged_login(&was.data["auth"], &data["auth"])})
                    }
                    _ => merged_login(&was.data, &data),
                };
            }
            let old = Some((&was.data, &before));
            checked_data(ctx, &repo, caller, wid, id, was.kind, data, old).await?
        }
        None => (was.data.clone(), before.clone()),
    };
    if let Some(keep) = &req.hosts {
        caller.person("change the hosts of a login")?;
        let keep: BTreeSet<String> = keep.iter().map(|h| h.trim().to_ascii_lowercase()).collect();
        let hosts = api_secrets::sent_hosts(&blob);
        if let Some(new) = keep.iter().find(|host| !hosts.contains(*host)) {
            return Err(Error::Invalid(format!(
                "'{new}' is added by confirming a send to it, not here"
            )));
        }
        set_hosts(&mut blob, &keep);
    }
    if blob != before {
        api_secrets::store_blob_async(ctx.secrets(), &entry, &blob).await?;
    }
    let saved = repo
        .update_saved_part(id, &name, &data, caller.agent, was.updated_at)
        .await;
    let saved = match saved {
        Ok(saved) => saved,
        Err(error) => {
            if blob != before {
                api_secrets::store_blob_async(ctx.secrets(), &entry, &before).await?;
            }
            return Err(error);
        }
    };
    changed(ctx, &saved.workspace_id, "saved_part", Some(id), false);
    let uses = uses_of(ctx, caller, wid, id).await?.requests.len() as i64;
    Ok(shown(ctx, saved, uses, caller.agent).await)
}

/// `changes` over the stored login, unless it is another type of login.
fn merged_login(stored: &Value, changes: &Value) -> Value {
    let (Some(stored), Some(changes)) = (stored.as_object(), changes.as_object()) else {
        return changes.clone();
    };
    if changes
        .get("type")
        .is_some_and(|kind| stored.get("type") != Some(kind))
    {
        return json!(changes);
    }
    let mut merged = stored.clone();
    // What a mask was sent back for stays as it is.
    let mask = json!(api_secrets::REDACTED);
    merged.extend(changes.clone().into_iter().filter(|(_, v)| *v != mask));
    Value::Object(merged)
}

fn set_hosts(blob: &mut Blob, hosts: &BTreeSet<String>) {
    blob.retain(|key, _| !key.starts_with(api_secrets::SENT_HOST_PREFIX));
    if api_secrets::has_secret_values(blob) {
        for host in hosts {
            api_secrets::add_sent_host(blob, host);
        }
    }
}

/// The requests that use `id`: by name those the caller may see, and how many
/// more there are.
pub async fn uses(ctx: &Ctx, caller: Caller<'_>, wid: &Id, id: &Id) -> Result<ApiSavedPartUses> {
    ctx.require_viewer(caller.user, wid).await?;
    let part = ctx.repo().get_saved_part(id).await?;
    ctx.require_viewer(caller.user, &part.workspace_id).await?;
    uses_of(ctx, caller, wid, id).await
}

async fn uses_of(ctx: &Ctx, caller: Caller<'_>, wid: &Id, id: &Id) -> Result<ApiSavedPartUses> {
    let repo = ctx.view_repo_for(caller.user).await?;
    let mut out = ApiSavedPartUses::default();
    for user in repo.saved_part_users(id).await? {
        if repo.reaches(&user.workspace_id, wid) {
            out.requests.push(ApiSavedPartUse {
                id: user.id,
                name: user.name,
            });
        } else {
            out.hidden += 1;
        }
    }
    Ok(out)
}

/// "'A', 'B' and 3 more", with those the caller can't see.
fn used_text(uses: &ApiSavedPartUses) -> String {
    const NAMED: usize = 8;
    let names: Vec<String> = uses
        .requests
        .iter()
        .take(NAMED)
        .map(|r| format!("“{}”", r.name))
        .collect();
    let more = uses.requests.len().saturating_sub(NAMED);
    let mut parts = names;
    if more > 0 {
        parts.push(format!("{more} more"));
    }
    if uses.hidden > 0 {
        parts.push(format!("{} you can't see", uses.hidden));
    }
    match parts.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        Some((last, _)) => last.clone(),
        None => String::new(),
    }
}

/// Delete a part. In use it is refused, unless `copy`: then each request that
/// uses it first gets what it holds as its own. All of it or nothing.
pub async fn delete(ctx: &Ctx, caller: Caller<'_>, wid: &Id, id: &Id, copy: bool) -> Result<()> {
    caller.person("delete a preset")?;
    let part = editable(ctx, caller, wid, id).await?;
    let repo = ctx.repo_for(&caller.user.id).await?;
    let users = repo.saved_part_users(id).await?;
    if !users.is_empty() && !copy {
        let uses = uses_of(ctx, caller, wid, id).await?;
        return Err(Error::Conflict(format!(
            "the preset “{}” is used by {}. Nothing was deleted; copy=true gives each of them its own copy first",
            part.name,
            used_text(&uses)
        )));
    }
    if !users.is_empty() {
        let locked = users.iter().any(|u| !repo.reaches(&u.workspace_id, wid));
        if locked {
            return Err(Error::Forbidden(format!(
                "the preset “{}” is used by a request you may not edit, so it can't be deleted",
                part.name
            )));
        }
    }
    delete_with_copies(ctx, &repo, wid, &part, users.into_iter().map(|u| u.id)).await
}

/// Give each of `users` its copy of `part`, then delete it. The Keychain
/// entries are written first and put back when the rows are not stored.
async fn delete_with_copies(
    ctx: &Ctx,
    repo: &ApiClientRepo,
    wid: &Id,
    part: &ApiSavedPart,
    users: impl Iterator<Item = Id>,
) -> Result<()> {
    // One order for everybody, so two such deletes don't wait for each other.
    let mut ids: BTreeSet<Id> = users.collect();
    ids.insert(part.id.clone());
    let mut guards = Vec::with_capacity(ids.len());
    for id in &ids {
        guards.push(api_secrets::request_guard(id).await);
    }
    ids.remove(&part.id);
    let secrets = ctx.secrets();
    let entry = api_secrets::saved_ref(&part.id);
    let login = match part.kind {
        ApiSavedKind::Auth => api_secrets::load_blob_checked_async(secrets, &entry).await?,
        _ => Blob::new(),
    };
    let mut rows = Vec::new();
    let mut blobs: Vec<(String, Blob, Blob)> = Vec::new();
    for id in &ids {
        let was = repo.get_request(id).await?;
        let own = api_secrets::request_ref(id);
        let expected = was.updated_at;
        let ws = was.workspace_id.clone();
        let (row, blob) = detached(repo, wid, was, part, &login).await?;
        if let Some(blob) = blob {
            let before = api_secrets::load_blob_checked_async(secrets, &own).await?;
            blobs.push((own, before, blob));
        }
        rows.push((id, ws, expected, row));
    }
    let stored = async {
        for (own, _, blob) in &blobs {
            api_secrets::store_blob_async(secrets, own, blob).await?;
        }
        let mut tx = repo.pool().begin().await.map_err(failed)?;
        for (id, _, expected, row) in &rows {
            ApiClientRepo::replace_request(&mut *tx, id, row.clone(), Some(*expected))
                .await?
                .ok_or_else(otto_state::stale_request)?;
        }
        if !ApiClientRepo::delete_unused_saved_part(&mut *tx, &part.id).await? {
            return Err(Error::Conflict(
                "another request started to use this preset meanwhile; nothing was deleted".into(),
            ));
        }
        tx.commit().await.map_err(failed)?;
        Ok(())
    }
    .await;
    if let Err(error) = stored {
        for (own, before, _) in &blobs {
            if let Err(e) = api_secrets::store_blob_async(secrets, own, before).await {
                tracing::warn!("delete saved part: put the login of {own} back: {e}");
            }
        }
        return Err(error);
    }
    if part.kind == ApiSavedKind::Auth {
        let _ = otto_core::secrets::delete_async(secrets, &entry).await;
    }
    let touched: BTreeSet<Id> = rows.into_iter().map(|(_, ws, ..)| ws).collect();
    for ws in &touched {
        changed(ctx, ws, "request", None, false);
    }
    changed(ctx, &part.workspace_id, "saved_part", Some(&part.id), true);
    Ok(())
}

fn failed(error: impl std::fmt::Display) -> Error {
    Error::Internal(format!("delete saved part: {error}"))
}

/// `request` with what `part` gives it written into it, and its new Keychain
/// blob when the part is its login. What is sent stays the same, except that a
/// copied script runs after the saved ones that are left.
async fn detached(
    repo: &ApiClientRepo,
    wid: &Id,
    request: ApiRequest,
    part: &ApiSavedPart,
    login: &Blob,
) -> Result<(NewApiRequest, Option<Blob>)> {
    let mut links = SavedLinks::of(request.extras.as_ref())?;
    let message = is_message(&request);
    let own_ref = api_secrets::request_ref(&request.id);
    let mut row = row_of(request);
    let mut extras = match row.extras.take() {
        Some(Value::Object(map)) => map,
        _ => Map::new(),
    };
    let mut blob = None;
    match part.kind {
        ApiSavedKind::Auth => {
            links.auth = None;
            let auth = with_values(&part.data["auth"], login).ok_or_else(|| {
                Error::Conflict(format!(
                    "the stored key of the preset “{}” is no longer in the Keychain, so “{}” can't get its own copy. Enter the key again in Presets, or take the preset off the requests that use it; nothing was deleted",
                    part.name, row.name
                ))
            })?;
            let (stored, mut own) = api_secrets::split_auth_secrets_for_save(
                &auth,
                &own_ref,
                &Blob::new(),
                &row.url,
                true,
            )
            .map_err(Error::Invalid)?;
            bind_copy(&mut own, &row.url, &api_secrets::sent_hosts(login));
            row.auth = api_secrets::with_saved_guard(stored, None);
            blob = Some(own);
        }
        ApiSavedKind::Headers => {
            let at = links.headers.iter().position(|id| *id == part.id);
            let mut later = Vec::new();
            for id in links.headers.iter().skip(at.map_or(0, |at| at + 1)) {
                let group = linked_part(repo, wid, ApiSavedKind::Headers, id).await;
                later.extend(group.ok().map(|group| group.data["headers"].clone()));
            }
            links.headers.retain(|id| *id != part.id);
            let own = match message {
                true => extras.get("message").map(|m| m["headers"].clone()),
                false => Some(row.headers.take()),
            };
            let own = own.unwrap_or(Value::Null);
            later.push(own.clone());
            let mut rows = headers_copy(&part.data["headers"], &later);
            rows.extend(own.as_array().cloned().unwrap_or_default());
            if message {
                let body = extras.entry("message").or_insert_with(|| json!({}));
                body["headers"] = Value::Array(rows);
            } else {
                row.headers = Value::Array(rows);
            }
        }
        ApiSavedKind::Script => {
            let code = part.data["code"].as_str().unwrap_or("");
            let lang = ScriptLang::of(&part.data["lang"]).map_err(Error::Invalid)?;
            for (phase, ids) in [("pre", &mut links.pre), ("post", &mut links.post)] {
                if !ids.contains(&part.id) {
                    continue;
                }
                ids.retain(|id| *id != part.id);
                let scripts = extras.entry("scripts").or_insert_with(|| json!({}));
                let own = scripts[phase].as_str().unwrap_or("").to_string();
                let own_lang = ScriptLang::of(&scripts[lang_member(phase)]);
                let js = lang == ScriptLang::Js && own_lang == Ok(ScriptLang::Js);
                if !own.trim().is_empty() && !js {
                    return Err(Error::Conflict(format!(
                        "“{}” has a script of its own there, and only two JavaScript ones can become one; nothing was deleted",
                        row.name
                    )));
                }
                scripts[phase] = json!(script_copy(&part.name, code, &own));
                if let Some(scripts) = scripts.as_object_mut() {
                    scripts.remove(lang_member(phase));
                    if lang != ScriptLang::Js {
                        scripts.insert(lang_member(phase).into(), json!(lang));
                    }
                }
            }
        }
    }
    links.store(&mut extras);
    let extras = Value::Object(extras);
    if extras.to_string().len() > EXTRAS_MAX_BYTES {
        return Err(Error::Conflict(format!(
            "“{}” would grow over the {} KiB cap with its own copy; nothing was deleted",
            row.name,
            EXTRAS_MAX_BYTES / 1024
        )));
    }
    row.extras = Some(extras);
    Ok((row, blob))
}

/// `auth` with the values of its markers from `blob`; `None` when one of them
/// is not there.
fn with_values(auth: &Value, blob: &Blob) -> Option<Value> {
    let mut auth = auth.clone();
    for (member, value) in auth.as_object_mut().into_iter().flatten() {
        if api_secrets::marker_ref(value).is_some() {
            *value = json!(blob.get(member)?);
        }
    }
    Some(auth)
}

fn part_name(name: &str) -> Result<String> {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    match name.chars().count() {
        0 => Err(Error::Invalid("the preset needs a name".into())),
        1..=200 => Ok(name),
        _ => Err(Error::Invalid(
            "the name has more than 200 characters".into(),
        )),
    }
}

/// `data` as it is stored, with the Keychain blob of a login. `old`: what is
/// stored now.
#[allow(clippy::too_many_arguments)]
async fn checked_data(
    ctx: &Ctx,
    repo: &ApiClientRepo,
    caller: Caller<'_>,
    wid: &Id,
    id: &Id,
    kind: ApiSavedKind,
    data: Value,
    old: Option<(&Value, &Blob)>,
) -> Result<(Value, Blob)> {
    if data.to_string().len() > EXTRAS_MAX_BYTES {
        return Err(Error::Invalid(format!(
            "a preset holds at most {} KiB",
            EXTRAS_MAX_BYTES / 1024
        )));
    }
    let invalid = |text: &str| Error::Invalid(text.into());
    match kind {
        ApiSavedKind::Script => {
            let Value::String(code) = &data["code"] else {
                return Err(invalid("data of a script preset is {code: text, lang}"));
            };
            let mut stored = json!({ "code": code });
            match ScriptLang::of(&data["lang"]).map_err(Error::Invalid)? {
                ScriptLang::Js => {}
                lang => stored["lang"] = json!(lang),
            }
            Ok((stored, Blob::new()))
        }
        ApiSavedKind::Headers => {
            let rows = data["headers"].as_array().filter(|rows| {
                rows.iter()
                    .all(|row| row["key"].is_string() && row["value"].is_string())
            });
            let Some(rows) = rows else {
                return Err(invalid(
                    "data of a headers preset is {headers: [{key, value, enabled}]}",
                ));
            };
            let stored = old.map_or(&Value::Null, |(data, _)| &data["headers"]);
            let rows = unmasked(rows, stored).map_err(Error::Invalid)?;
            Ok((json!({ "headers": rows }), Blob::new()))
        }
        ApiSavedKind::Auth => {
            let auth = api_secrets::without_guard(data["auth"].clone());
            let kind = auth.get("type").and_then(Value::as_str).unwrap_or("none");
            if kind == "none" {
                return Err(invalid("data of a login preset is {auth: {type, …}}"));
            }
            let own_ref = api_secrets::saved_ref(id);
            let empty = Blob::new();
            let before = old.map_or(&empty, |(_, blob)| blob);
            // Its other fields say where a stored secret goes and what it
            // signs, so only a person changes them.
            if caller.agent
                && old.is_some_and(|(data, _)| data["auth"] != auth)
                && api_secrets::has_secret_values(before)
                && has_marker(&auth)
            {
                return Err(Error::Forbidden(
                    "only a person can change a login preset that keeps its stored key".into(),
                ));
            }
            let (auth, copied) = copy_values(ctx, repo, caller, wid, &own_ref, auth).await?;
            let (auth, mut blob) =
                api_secrets::split_auth_secrets(&auth, &own_ref, before).map_err(Error::Invalid)?;
            let mut hosts = api_secrets::sent_hosts(before);
            hosts.extend(copied);
            set_hosts(&mut blob, &hosts);
            Ok((json!({ "auth": auth }), blob))
        }
    }
}

/// `rows` with the stored value where an agent sent back the mask it was shown:
/// of rows with the same name the first gets the first one's, and so on. It is
/// an error when a mask stands for no value, or not for a certain one.
fn unmasked(rows: &[Value], stored: &Value) -> std::result::Result<Vec<Value>, String> {
    let name = |row: &Value| row["key"].as_str().unwrap_or("").to_ascii_lowercase();
    let mut out = rows.to_vec();
    for (at, row) in out.iter_mut().enumerate() {
        let key = name(row);
        if row["value"] != api_secrets::MASK || !api_secrets::sensitive_header_key(&key) {
            continue;
        }
        let was = stored.as_array().into_iter().flatten();
        let was: Vec<&Value> = was.filter(|was| name(was) == key).collect();
        let nth = rows[..at].iter().filter(|row| name(row) == key).count();
        let same = was.iter().all(|row| row["value"] == was[0]["value"]);
        let all = rows.iter().filter(|row| name(row) == key).count() == was.len();
        let value = match (same, all) {
            (true, _) => was.first(),
            (false, true) => was.get(nth),
            (false, false) => None,
        };
        let value = value.ok_or_else(|| {
            format!(
                "“***” stands for a stored value, and it is not clear which one the header {} means. Give its value",
                row["key"]
            )
        })?;
        row["value"] = value["value"].clone();
    }
    Ok(out)
}

/// `auth` with the values behind the markers of requests and of other saved
/// logins ("Save as a preset"), and the hosts those may go to. Only a person
/// who may edit what a marker belongs to copies it.
async fn copy_values(
    ctx: &Ctx,
    repo: &ApiClientRepo,
    caller: Caller<'_>,
    wid: &Id,
    own_ref: &str,
    mut auth: Value,
) -> Result<(Value, BTreeSet<String>)> {
    let mut hosts: Option<BTreeSet<String>> = None;
    let kind = auth["type"].as_str().unwrap_or("").to_string();
    for member in api_secrets::secret_members(&kind) {
        let Some(from) = auth.get(*member).and_then(api_secrets::marker_ref) else {
            continue;
        };
        if from == own_ref {
            continue;
        }
        caller.person("copy a stored key into a preset")?;
        let refused = || Error::Forbidden("you can't copy the key this login points at".into());
        let (blob, allowed) = if let Some(id) = api_secrets::parse_saved_ref(from) {
            let part = linked_part(repo, wid, ApiSavedKind::Auth, id).await;
            part.map_err(|_| refused())?;
            let blob = api_secrets::load_blob_checked_async(ctx.secrets(), from).await?;
            let allowed = api_secrets::sent_hosts(&blob);
            (blob, allowed)
        } else if let Some(id) = api_secrets::parse_request_ref(from) {
            let owner = repo.get_request(&id.to_string()).await;
            let owner = owner.map_err(|_| refused())?;
            if !repo.reaches(&owner.workspace_id, wid) {
                return Err(refused());
            }
            let entry = api_secrets::request_ref(id);
            let blob = api_secrets::load_blob_checked_async(ctx.secrets(), &entry).await?;
            let allowed = agent_marker_hosts(&owner, Some(&blob));
            (blob, allowed)
        } else {
            return Err(refused());
        };
        // Members from two places go only where both may go.
        hosts = Some(match hosts {
            Some(known) => known.intersection(&allowed).cloned().collect(),
            None => allowed,
        });
        let value = blob.get(*member).ok_or_else(|| {
            Error::Conflict("the key to copy is no longer in the Keychain. Enter it again".into())
        })?;
        auth[*member] = json!(value);
    }
    Ok((auth, hosts.unwrap_or_default()))
}

/// The part `text` names: its id, or else its name (any case) when only one
/// part in reach has it. `kind` narrows the names.
pub async fn find(
    repo: &ApiClientRepo,
    wid: &Id,
    text: &str,
    kind: Option<ApiSavedKind>,
) -> Result<ApiSavedPart> {
    let none = || Error::NotFound(format!("there is no preset “{text}”"));
    match repo.get_saved_part(text).await {
        Ok(part) if repo.reaches(&part.workspace_id, wid) => return Ok(part),
        Ok(_) | Err(Error::NotFound(_)) => {}
        Err(error) => return Err(error),
    }
    let wanted = text.trim().to_lowercase();
    let mut named = repo.list_saved_parts(wid).await?;
    named.retain(|part| {
        part.name.to_lowercase() == wanted && kind.is_none_or(|kind| part.kind == kind)
    });
    match named.len() {
        0 => Err(none()),
        1 => Ok(named.remove(0)),
        _ => Err(Error::Conflict(format!(
            "more than one preset is called “{text}”; use its id"
        ))),
    }
}

/// `extras` pointing at exactly the presets `names` (names or ids): what an
/// agent's save of a request asks for. A script that ran after sending still
/// does; any other runs before it.
pub async fn with_presets(
    repo: &ApiClientRepo,
    wid: &Id,
    extras: Option<Value>,
    names: &[String],
) -> Result<Option<Value>> {
    let mut extras = match extras {
        Some(Value::Object(map)) => map,
        _ => Map::from_iter([("v".to_string(), json!(1))]),
    };
    let before = SavedLinks::of(
        extras
            .get("saved")
            .map(|_| Value::Object(extras.clone()))
            .as_ref(),
    )
    .unwrap_or_default();
    let mut links = SavedLinks::default();
    for name in names {
        let part = find(repo, wid, name, None).await?;
        let list = match part.kind {
            ApiSavedKind::Auth => {
                if links.auth.as_ref().is_some_and(|id| *id != part.id) {
                    return Err(Error::Invalid("a request uses one login preset".into()));
                }
                links.auth = Some(part.id);
                continue;
            }
            ApiSavedKind::Headers => &mut links.headers,
            ApiSavedKind::Script if before.post.contains(&part.id) => &mut links.post,
            ApiSavedKind::Script => &mut links.pre,
        };
        if !list.contains(&part.id) {
            list.push(part.id);
        }
    }
    links.store(&mut extras);
    Ok(Some(Value::Object(extras)))
}

/// An agent's save that sends `extras` without a word about presets keeps
/// those of the stored request: none is lost by not being named.
pub fn keep_links(extras: &mut Option<Value>, stored: Option<&Value>) {
    let links = stored.and_then(|stored| stored.get("saved"));
    if let (Some(Value::Object(new)), Some(links)) = (extras, links) {
        new.entry("saved").or_insert_with(|| links.clone());
    }
}

/// The presets of a request by name, for the agent that reads it.
pub async fn named(repo: &ApiClientRepo, wid: &Id, extras: Option<&Value>) -> Value {
    let links = SavedLinks::of(extras).unwrap_or_default();
    let mut out = Vec::new();
    // The scripts come last, those before sending first.
    let scripts = links.all().len() - links.pre.len() - links.post.len();
    for (at, (kind, id)) in links.all().into_iter().enumerate() {
        let mut row = json!({"id": id, "kind": kind});
        match linked_part(repo, wid, kind, id).await {
            Ok(part) => row["name"] = json!(part.name),
            Err(_) => row["missing"] = json!(true),
        }
        if kind == ApiSavedKind::Script {
            let before = at < scripts + links.pre.len();
            row["when"] = json!(if before { "before" } else { "after" });
        }
        out.push(row);
    }
    Value::Array(out)
}

/// What an approval card says beyond the arguments of a preset tool.
#[derive(Debug, Default)]
pub struct Reach {
    pub preset: Option<String>,
    /// `{kind, data}` as stored; its keys are markers.
    pub what: Option<Value>,
    pub used_by: usize,
    pub collection: Option<String>,
    pub requests: Option<usize>,
}

/// The names and numbers behind the `preset`, `collection_id` and
/// `request_ids` of a call; what can't be read stays empty.
pub async fn reach(ctx: &dyn ApiClientCtx, user: &Id, wid: &Id, args: &Value) -> Reach {
    let mut out = Reach::default();
    let Ok(repo) = ctx.repo_for(user).await else {
        return out;
    };
    if let Some(preset) = args["preset"].as_str() {
        if let Ok(part) = find(&repo, wid, preset, None).await {
            // All of them, also those this person can't see.
            out.used_by = repo.saved_part_users(&part.id).await.map_or(0, |u| u.len());
            out.what = Some(json!({"kind": part.kind, "data": part.data}));
            out.preset = Some(part.name);
        }
    }
    let listed = args["request_ids"].as_array().into_iter().flatten();
    let mut ids: BTreeSet<Id> = listed.filter_map(|id| id.as_str().map(Id::from)).collect();
    if let Some(root) = args["collection_id"].as_str().map(Id::from) {
        let Ok(inside) = requests_in(&repo, wid, &root).await else {
            return out;
        };
        ids.extend(inside);
        let all = repo.list_collections(wid).await.unwrap_or_default();
        out.collection = all.into_iter().find(|c| c.id == root).map(|c| c.name);
    }
    out.requests = Some(ids.len());
    out
}

/// Put the part on every request `req` names, or take it off. A request it
/// can't go on is skipped and said so; the others are changed.
pub async fn use_part(
    ctx: &Ctx,
    caller: Caller<'_>,
    wid: &Id,
    id: &str,
    req: UseApiSavedPartReq,
) -> Result<UseApiSavedPartResp> {
    ctx.require_editor(caller.user, wid).await?;
    let repo = ctx.repo_for(&caller.user.id).await?;
    let part = find(&repo, wid, id, None).await?;
    if req.collection_id.is_none() && req.request_ids.is_empty() {
        return Err(Error::Invalid(
            "name a collection_id or request_ids to use the preset on".into(),
        ));
    }
    if !matches!(req.slot.as_deref(), None | Some("pre" | "post")) {
        return Err(Error::Invalid("slot is pre or post".into()));
    }
    let mut ids = req.request_ids.clone();
    if let Some(root) = &req.collection_id {
        ids.extend(requests_in(&repo, wid, root).await?);
    }
    let mut seen = BTreeSet::new();
    ids.retain(|id| seen.insert(id.clone()));
    let mut out = UseApiSavedPartResp::default();
    let mut touched = BTreeSet::new();
    for id in ids {
        let _guard = api_secrets::request_guard(&id).await;
        let request = match repo.get_request(&id).await {
            Ok(request) if repo.reaches(&request.workspace_id, wid) => request,
            _ => {
                out.skipped.push(ApiSavedPartSkip {
                    name: id.clone(),
                    id,
                    reason: "there is no such request you may edit".into(),
                });
                continue;
            }
        };
        let (name, ws) = (request.name.clone(), request.workspace_id.clone());
        let done = match relinked(request, &part, &req) {
            Ok((row, expected)) => repo
                .update_request_from(&id, row, Some(expected))
                .await
                .map_err(|error| error.public_message()),
            Err(reason) => Err(reason),
        };
        match done {
            Ok(_) => {
                touched.insert(ws);
                out.changed.push(ApiSavedPartUse { id, name });
            }
            Err(reason) => out.skipped.push(ApiSavedPartSkip { id, name, reason }),
        }
    }
    for ws in &touched {
        changed(ctx, ws, "request", None, false);
    }
    Ok(out)
}

/// The requests of collection `root` and of all its folders.
async fn requests_in(repo: &ApiClientRepo, wid: &Id, root: &Id) -> Result<Vec<Id>> {
    let all = repo.list_collections(wid).await?;
    if !all.iter().any(|c| c.id == *root) {
        return Err(Error::NotFound("collection not found".into()));
    }
    let mut folders = vec![root.clone()];
    let mut at = 0;
    while at < folders.len() {
        let inner: Vec<Id> = all
            .iter()
            .filter(|c| c.parent_id.as_ref() == Some(&folders[at]) && !folders.contains(&c.id))
            .map(|c| c.id.clone())
            .collect();
        folders.extend(inner);
        at += 1;
    }
    let mut out = Vec::new();
    for folder in &folders {
        let rows = repo.list_request_summaries(wid, Some(folder)).await?;
        out.extend(rows.into_iter().map(|row| row.id));
    }
    Ok(out)
}

/// The row of `request` with the link to `part` set or removed, or why not.
/// It keeps its own login under a saved one. The agent stamp stays as it is:
/// it says who chose the url, and that did not change.
fn relinked(
    request: ApiRequest,
    part: &ApiSavedPart,
    req: &UseApiSavedPartReq,
) -> std::result::Result<(NewApiRequest, chrono::DateTime<chrono::Utc>), String> {
    let mut links =
        SavedLinks::of(request.extras.as_ref()).map_err(|error| error.public_message())?;
    let before = links.clone();
    let message = is_message(&request);
    if message && !req.remove && part.kind != ApiSavedKind::Headers {
        return Err("a message takes headers presets only".into());
    }
    let own_login = !matches!(
        request.auth.get("type").and_then(Value::as_str),
        None | Some("none")
    );
    let toggle = |list: &mut Vec<Id>| {
        list.retain(|id| *id != part.id || !req.remove);
        if !req.remove && !list.contains(&part.id) {
            list.push(part.id.clone());
        }
    };
    match (part.kind, req.slot.as_deref()) {
        (ApiSavedKind::Auth, _) if req.remove => {
            links.auth = links.auth.filter(|id| *id != part.id);
        }
        (ApiSavedKind::Auth, _) => {
            let other = before.auth.as_ref().is_some_and(|id| *id != part.id);
            if !req.replace && (other || (before.auth.is_none() && own_login)) {
                return Err("it has another login; replace: true changes it".into());
            }
            links.auth = Some(part.id.clone());
        }
        (ApiSavedKind::Headers, _) => toggle(&mut links.headers),
        (ApiSavedKind::Script, None) if req.remove => {
            toggle(&mut links.pre);
            toggle(&mut links.post);
        }
        (ApiSavedKind::Script, Some("post")) => toggle(&mut links.post),
        (ApiSavedKind::Script, _) => toggle(&mut links.pre),
    }
    if links == before {
        return Err(match req.remove {
            true => "it does not use this preset".into(),
            false => "it uses this preset already".into(),
        });
    }
    let expected = request.updated_at;
    let mut row = row_of(request);
    let mut extras = match row.extras.take() {
        Some(Value::Object(map)) => map,
        _ => Map::from_iter([("v".to_string(), json!(1))]),
    };
    links.store(&mut extras);
    row.auth = api_secrets::with_saved_guard(row.auth, links.auth.as_deref());
    row.extras = Some(Value::Object(extras));
    Ok((row, expected))
}

/// What an agent reads of `part`: [`brief`], and with `full` its header rows,
/// its code or how its login works. A stored key is not in it, nor where it is
/// kept.
pub fn for_agent(part: &ApiSavedPart, full: bool) -> Value {
    let mut out = brief(part);
    if part.needs_key {
        out["note"] = json!(
            "It has no key yet. Ask the person to enter it on the API page of Otto, in Presets; until then a request that uses it is not sent."
        );
    }
    let lang = ScriptLang::of(&part.data["lang"]).unwrap_or_default();
    if part.kind == ApiSavedKind::Script && lang != ScriptLang::Js {
        out["note"] = json!(format!(
            "This script runs only after a person approves its exact text. {ASK_TO_APPROVE}"
        ));
    }
    if full {
        let mut data = part.data.clone();
        if let Some(auth) = data["auth"].as_object_mut() {
            auth.retain(|_, value| api_secrets::marker_ref(value).is_none());
        }
        out["data"] = data;
    }
    out
}

/// `part` in one line for an agent's list: what it is, never what it holds.
pub fn brief(part: &ApiSavedPart) -> Value {
    let mut out = json!({
        "id": part.id,
        "name": part.name,
        "kind": part.kind,
        "used_by": part.used_by,
        "by_agent": part.by_agent,
        "workspace_id": part.workspace_id,
    });
    match part.kind {
        ApiSavedKind::Auth => {
            out["login_type"] = part.data["auth"]["type"].clone();
            out["needs_key"] = json!(part.needs_key);
        }
        ApiSavedKind::Headers => {
            let rows = part.data["headers"].as_array();
            let names = rows.into_iter().flatten().map(|row| row["key"].clone());
            out["header_names"] = names.collect();
        }
        ApiSavedKind::Script => {
            let code = part.data["code"].as_str().unwrap_or("");
            let line = code.lines().map(str::trim).find(|line| !line.is_empty());
            let line: String = line.unwrap_or("").chars().take(200).collect();
            out["first_line"] = json!(line);
            out["lang"] = json!(ScriptLang::of(&part.data["lang"]).unwrap_or_default());
        }
    }
    out
}

/// The parts of the overview whose name holds `q`.
pub fn overview(parts: Vec<ApiSavedPart>, q: Option<&str>) -> Vec<ApiOverviewSavedPart> {
    let q = q.unwrap_or_default().to_lowercase();
    parts
        .into_iter()
        .filter(|part| part.name.to_lowercase().contains(&q))
        .map(|part| ApiOverviewSavedPart {
            id: part.id,
            kind: part.kind,
            name: part.name,
        })
        .collect()
}

/// One part by id or name.
pub async fn get(ctx: &Ctx, caller: Caller<'_>, wid: &Id, id: &str) -> Result<ApiSavedPart> {
    ctx.require_viewer(caller.user, wid).await?;
    let repo = ctx.view_repo_for(caller.user).await?;
    let part = find(&repo, wid, id, None).await?;
    let used_by = uses_of(ctx, caller, wid, &part.id).await?.requests.len() as i64;
    Ok(shown(ctx, part, used_by, caller.agent).await)
}
