//! The bulk sweep behind `POST …/api-client/secure-all`: every plaintext
//! secret of the saved requests and environments moves to the Keychain.

use std::sync::Arc;

use otto_core::secrets::SecretStore;
use otto_core::{Error, Id, Result};
use otto_state::{ApiClientRepo, NewApiRequest};
use serde_json::Value;

use crate::secrets as api_secrets;

fn has_plaintext_auth_secret(auth: &Value) -> bool {
    let Some(obj) = auth.as_object() else {
        return false;
    };
    let auth_type = obj.get("type").and_then(Value::as_str).unwrap_or("none");
    api_secrets::secret_members(auth_type).iter().any(|m| {
        obj.get(*m)
            .and_then(Value::as_str)
            .is_some_and(|s| !s.is_empty())
    })
}

/// The sweep itself, separated from the HTTP handler so it is testable
/// against a bare repo + secret store.
pub async fn secure_all_sweep(
    repo: &ApiClientRepo,
    secrets: &Arc<dyn SecretStore>,
    wid: &Id,
) -> Result<(usize, usize)> {
    let mut requests_secured = 0usize;
    for request in repo.list_requests(wid, None).await? {
        if !has_plaintext_auth_secret(&request.auth) {
            continue;
        }
        let _credential_guard = api_secrets::request_guard(&request.id).await;
        let request = repo.get_request(&request.id).await?;
        let own_ref = api_secrets::request_ref(&request.id);
        let existing_blob = api_secrets::load_blob_checked_async(secrets, &own_ref).await?;
        let (auth_row, blob) =
            api_secrets::split_auth_secrets(&request.auth, &own_ref, &existing_blob)
                .map_err(Error::Internal)?;
        if auth_row == request.auth {
            continue; // nothing plaintext left — already secured (idempotency)
        }
        api_secrets::store_blob_async(secrets, &own_ref, &blob).await?;
        repo.update_request(
            &request.id,
            NewApiRequest {
                id: None,
                workspace_id: request.workspace_id.clone(),
                collection_id: request.collection_id.clone(),
                name: request.name.clone(),
                method: request.method.clone(),
                url: request.url.clone(),
                headers: request.headers.clone(),
                query: request.query.clone(),
                body_mode: request.body_mode.clone(),
                body: request.body.clone(),
                auth: auth_row,
                ssh_connection_id: request.ssh_connection_id.clone(),
                k8s_route: request.k8s_route.clone(),
                extras: request.extras.clone(),
                position: request.position,
            },
        )
        .await?;
        requests_secured += 1;
    }

    let mut env_keys_secured = 0usize;
    for env in repo.list_environments(wid).await? {
        let candidates: Vec<(String, String)> = env
            .variables
            .as_object()
            .map(|o| {
                o.iter()
                    .filter(|(k, v)| {
                        api_secrets::secret_shaped(k)
                            && v.as_str().is_some_and(|s| !s.is_empty())
                            && !env.secret_keys.contains(*k)
                    })
                    .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string()))
                    .collect()
            })
            .unwrap_or_default();
        if candidates.is_empty() {
            continue;
        }
        let sref = api_secrets::env_ref(&env.id);
        let mut blob = api_secrets::load_blob_async(secrets, &sref).await;
        let mut secret_keys = env.secret_keys.clone();
        for (k, v) in &candidates {
            blob.insert(k.clone(), v.clone());
            secret_keys.push(k.clone());
        }
        api_secrets::store_blob_async(secrets, &sref, &blob).await?;
        let vars = api_secrets::strip_secret_variables(&env.variables, &secret_keys);
        repo.update_environment(&env.id, None, Some(&vars), Some(&secret_keys))
            .await?;
        env_keys_secured += candidates.len();
    }

    Ok((requests_secured, env_keys_secured))
}
