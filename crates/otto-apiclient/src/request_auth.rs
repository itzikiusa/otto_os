//! Saving a request: its login into the row and the Keychain, its links to
//! saved parts checked, and the guard beside the link to a saved login.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use otto_core::api::{ApiSavedKind, ScriptLang};
use otto_core::domain::ApiRequest;
use otto_core::secrets::SecretStore;
use otto_core::{Error, Id, Result};
use otto_state::{ApiClientRepo, NewApiRequest};
use serde_json::{json, Map, Value};

use crate::engine::{host_of, linked_part, SavedLinks};
use crate::secrets as api_secrets;

pub(crate) type Blob = BTreeMap<String, String>;

/// Hard cap for a request's `extras` extension object, and for what one saved
/// part holds (serialized).
pub const EXTRAS_MAX_BYTES: usize = 256 * 1024;

/// Enforce the `extras` contract: JSON object, ≤ 256 KiB serialized. The UI
/// owns the inner shape (like `auth`).
pub fn validate_extras(extras: Option<Value>) -> Result<Option<Value>> {
    match extras {
        None | Some(Value::Null) => Ok(None),
        Some(v) if !v.is_object() => Err(Error::Invalid("extras must be a JSON object".into())),
        Some(v) if v.to_string().len() > EXTRAS_MAX_BYTES => Err(Error::Invalid(format!(
            "extras exceeds the {} KiB cap",
            EXTRAS_MAX_BYTES / 1024
        ))),
        Some(v) => Ok(Some(v)),
    }
}

/// Merge the server-owned agent authorship stamp into request extras.
/// `session_id` is `None` for an outward MCP caller (no Otto session).
pub fn stamp_agent(extras: Option<Value>, session_id: Option<&str>) -> Value {
    let mut extras = extras
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_else(|| Map::from_iter([("v".into(), json!(1))]));
    extras.insert(
        "agent".into(),
        json!({
            "session_id": session_id,
            "at": chrono::Utc::now().to_rfc3339(),
        }),
    );
    Value::Object(extras)
}

/// Each link that `extras` adds to those of `before` must lead to a part of the
/// right kind that `repo` reaches. One that was there already is not looked
/// at: a part that is gone must not keep the person from saving something else.
/// The languages of its own scripts must be known ones.
pub async fn check_links(
    repo: &ApiClientRepo,
    wid: &Id,
    extras: Option<&Value>,
    before: Option<&Value>,
) -> Result<SavedLinks> {
    for phase in ["pre_lang", "post_lang"] {
        let lang = extras.and_then(|extras| extras["scripts"].get(phase));
        ScriptLang::of(lang.unwrap_or(&Value::Null)).map_err(Error::Invalid)?;
    }
    let links = SavedLinks::of(extras)?;
    let old = SavedLinks::of(before).unwrap_or_default();
    let known: BTreeSet<&Id> = old.all().into_iter().map(|(_, id)| id).collect();
    for (kind, id) in links.all() {
        if !known.contains(id) && linked_part(repo, wid, kind, id).await.is_err() {
            let what = match kind {
                ApiSavedKind::Auth => "login",
                ApiSavedKind::Headers => "headers",
                ApiSavedKind::Script => "script",
            };
            return Err(Error::Invalid(format!("there is no {what} preset '{id}'")));
        }
    }
    Ok(links)
}

/// The login of a request that is being saved.
pub struct AuthSave<'a> {
    pub repo: &'a ApiClientRepo,
    pub secrets: &'a Arc<dyn SecretStore>,
    pub wid: &'a Id,
    pub id: &'a Id,
    /// The row it replaces; `None` for a new request.
    pub existing: Option<&'a ApiRequest>,
    /// The url it is saved with.
    pub url: &'a str,
    /// The links it is saved with.
    pub links: &'a SavedLinks,
    pub agent: bool,
}

/// What [`AuthSave::store`] wrote.
pub struct StoredAuth {
    /// For the row: markers instead of secrets.
    pub row: Value,
    previous: Option<Blob>,
}

impl StoredAuth {
    /// The row was not stored: put the Keychain entry back as it was.
    pub async fn undo(self, secrets: &Arc<dyn SecretStore>, id: &Id) -> Result<()> {
        match self.previous {
            Some(blob) => {
                api_secrets::store_blob_async(secrets, &api_secrets::request_ref(id), &blob).await
            }
            None => Ok(()),
        }
    }
}

impl AuthSave<'_> {
    /// Move the plaintext secret members of `incoming` to the Keychain and
    /// return its row. A person's save binds them to the saved url; an agent's
    /// keeps the recorded one. `None` keeps the stored login. The caller
    /// holds the request's credential lock.
    pub async fn store(&self, incoming: Option<Value>) -> Result<StoredAuth> {
        let login = self.links.auth.as_deref();
        let stored = self
            .existing
            .map(|request| api_secrets::without_guard(request.auth.clone()));
        let incoming = match (incoming, stored.clone()) {
            (Some(incoming), _) => api_secrets::without_guard(incoming),
            (None, Some(row)) => {
                return Ok(StoredAuth {
                    row: api_secrets::with_saved_guard(row, login),
                    previous: None,
                })
            }
            (None, None) => json!({}),
        };
        let no_login = |v: &Value| {
            v.as_object().is_none_or(|m| {
                m.is_empty()
                    || (m.len() == 1 && m.get("type").and_then(Value::as_str) == Some("none"))
            })
        };
        if no_login(&incoming) && stored.as_ref().is_none_or(no_login) {
            return Ok(StoredAuth {
                row: api_secrets::with_saved_guard(incoming, login),
                previous: None,
            });
        }
        let own_ref = api_secrets::request_ref(self.id);
        let previous = match &stored {
            Some(_) => api_secrets::load_blob_checked_async(self.secrets, &own_ref).await?,
            None => Blob::new(),
        };
        if let Some(stored) = stored.as_ref().filter(|_| self.agent) {
            agent_keeps_login(&incoming, stored)?;
        }
        let (incoming, copied) = self.copy_saved(incoming).await?;
        let (row, mut blob) = api_secrets::split_auth_secrets_for_save(
            &incoming,
            &own_ref,
            &previous,
            self.url,
            !self.agent,
        )
        .map_err(Error::Invalid)?;
        if let Some(hosts) = copied {
            bind_copy(&mut blob, self.url, &hosts);
        }
        // A brand-new id has no Keychain item: an empty blob would only issue
        // a Keychain delete per created request (3k on an import).
        let changed = blob != previous;
        if changed {
            api_secrets::store_blob_async(self.secrets, &own_ref, &blob).await?;
        }
        Ok(StoredAuth {
            row: api_secrets::with_saved_guard(row, login),
            previous: changed.then_some(previous),
        })
    }

    /// Put the value of a saved login's marker in place ("Make a copy"), with
    /// the hosts it may go to. Only for a person who may edit that login.
    async fn copy_saved(&self, mut auth: Value) -> Result<(Value, Option<BTreeSet<String>>)> {
        let mut hosts: Option<BTreeSet<String>> = None;
        let Some(map) = auth.as_object_mut() else {
            return Ok((auth, None));
        };
        let kind = map.get("type").and_then(Value::as_str).unwrap_or("none");
        for member in api_secrets::secret_members(kind) {
            let marker = map.get(*member).and_then(api_secrets::marker_ref);
            let Some(id) = marker.and_then(api_secrets::parse_saved_ref) else {
                continue;
            };
            let (value, allowed) = self.saved_value(id, member).await?;
            hosts = Some(match hosts {
                Some(known) => known.intersection(&allowed).cloned().collect(),
                None => allowed,
            });
            map.insert((*member).into(), Value::String(value));
        }
        Ok((auth, hosts))
    }

    async fn saved_value(&self, id: &str, member: &str) -> Result<(String, BTreeSet<String>)> {
        if self.agent {
            return Err(Error::Forbidden(
                "only a person can copy the key of a preset into a request".into(),
            ));
        }
        linked_part(self.repo, self.wid, ApiSavedKind::Auth, id)
            .await
            .map_err(|_| Error::Forbidden("you can't copy the login of this preset".into()))?;
        let entry = api_secrets::saved_ref(id);
        let blob = api_secrets::load_blob_checked_async(self.secrets, &entry).await?;
        let value = blob.get(member).cloned().ok_or_else(|| {
            Error::Conflict(
                "the key of this preset is no longer in the Keychain. Enter it again in Presets"
                    .into(),
            )
        })?;
        Ok((value, api_secrets::sent_hosts(&blob)))
    }
}

/// An agent may not change what a stored key is used for: the other fields of
/// a signed token say what the token claims, and the token address of an
/// OAuth login says who gets its client secret.
fn agent_keeps_login(incoming: &Value, stored: &Value) -> Result<()> {
    let kind = incoming.get("type").and_then(Value::as_str).unwrap_or("");
    let keeps = api_secrets::secret_members(kind)
        .iter()
        .any(|m| incoming.get(*m).and_then(api_secrets::marker_ref).is_some());
    let changed = match kind {
        "jwt" => incoming != stored,
        "oauth2" => ["token_url", "authorization_url"]
            .iter()
            .any(|m| incoming.get(*m) != stored.get(*m)),
        _ => false,
    };
    if keeps && changed {
        return Err(Error::Forbidden(
            "only a person can change a login that keeps its stored key".into(),
        ));
    }
    Ok(())
}

/// Where a copied secret may go: to the request's own host when that is one of
/// `hosts`, else to one of them until a person confirms another. Without any
/// it goes nowhere before that.
pub(crate) fn bind_copy(blob: &mut Blob, url: &str, hosts: &BTreeSet<String>) {
    if !api_secrets::has_secret_values(blob) {
        return;
    }
    let own = host_of(url).filter(|host| hosts.contains(host));
    let bound = match (own, hosts.first()) {
        (Some(_), _) => url.to_string(),
        (None, Some(host)) => format!("https://{host}/"),
        (None, None) => String::new(),
    };
    api_secrets::set_bound_url(blob, &bound);
    if let Some(host) = host_of(&bound) {
        api_secrets::add_sent_host(blob, &host);
    }
}

/// The row of `request` as it is, to write it back changed.
pub(crate) fn row_of(request: ApiRequest) -> NewApiRequest {
    NewApiRequest {
        id: None,
        workspace_id: request.workspace_id,
        collection_id: request.collection_id,
        name: request.name,
        method: request.method,
        url: request.url,
        headers: request.headers,
        query: request.query,
        body_mode: request.body_mode,
        body: request.body,
        auth: request.auth,
        ssh_connection_id: request.ssh_connection_id,
        k8s_route: request.k8s_route,
        extras: request.extras,
        position: request.position,
    }
}
