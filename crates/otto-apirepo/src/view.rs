//! Rows and counts a person reads: how sure Otto is about each request.

use std::collections::BTreeMap;

use otto_apiclient::engine::ApiClientCtx;
use otto_apiclient::secrets as api_secrets;
use otto_core::domain::{ApiEnvironment, ApiRequest};
use otto_core::{Error, Result};
use otto_state::ApiClientRepo;
use serde_json::Value;

use crate::plan::{folder, labels};
use crate::spec::{operation, split_key};
use crate::store::{OpRecord, Source};
use crate::types::{GapsView, OpRow, OpSource, OpState, Origin, OriginCounts, RepoCollection};
use crate::{diff, gaps, read, ApiRepoCtx};

pub fn state(s: &OpSource, removed: bool) -> OpState {
    if removed {
        OpState::Removed
    } else if s.file.is_none() {
        OpState::NotInCode
    } else if s.request == Origin::Unknown {
        OpState::BodyUnknown
    } else if s.response == Origin::Unknown {
        OpState::ResponseUnknown
    } else if s.auth == Origin::Unknown {
        OpState::LoginUnknown
    } else {
        OpState::Checked
    }
}

/// Each operation once, under the weakest origin of its parts.
pub fn counts<'a>(sources: impl Iterator<Item = &'a OpSource>) -> OriginCounts {
    let weak = |o: Origin| match o {
        Origin::Unknown => 0,
        Origin::Agent => 1,
        Origin::Docs => 2,
        Origin::RepoSpec => 3,
        Origin::Code => 4,
    };
    let mut out = OriginCounts::default();
    for s in sources {
        let parts = [s.request, s.response, s.auth];
        match parts
            .into_iter()
            .min_by_key(|o| weak(*o))
            .unwrap_or_default()
        {
            Origin::Unknown => out.unknown += 1,
            Origin::Agent => out.agent += 1,
            Origin::Docs => out.docs += 1,
            Origin::RepoSpec => out.repo_spec += 1,
            Origin::Code => out.code += 1,
        }
    }
    out
}

/// The row of `key`. `saved`: its record and the request it became.
pub fn row(
    spec: &Value,
    key: &str,
    source: &OpSource,
    name: String,
    saved: Option<(&OpRecord, &ApiRequest)>,
) -> OpRow {
    let (method, path) = split_key(key).unwrap_or_default();
    let op = operation(spec, key);
    let (body, returns) = op.map(|op| labels(spec, op)).unwrap_or_default();
    OpRow {
        key: key.to_string(),
        method: method.to_ascii_uppercase(),
        path: path.to_string(),
        name,
        folder: op.and_then(|op| folder(path, op)),
        source: source.clone(),
        body,
        returns,
        state: state(source, saved.is_some_and(|(r, _)| r.removed)),
        request_id: saved.map(|(_, r)| r.id.clone()),
        edited: saved
            .map(|(rec, r)| diff::edited(r, &rec.generated))
            .unwrap_or_default(),
        last_change: saved.and_then(|(rec, _)| rec.last_change.clone()),
    }
}

/// The saved requests of `records` by operation; a deleted one is absent.
pub async fn requests(
    repo: &ApiClientRepo,
    records: &[OpRecord],
) -> Result<BTreeMap<String, ApiRequest>> {
    let mut out = BTreeMap::new();
    for r in records {
        let Some(id) = &r.request_id else { continue };
        match repo.get_request(id).await {
            Ok(q) => {
                out.insert(r.key.clone(), q);
            }
            Err(Error::NotFound(_)) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(out)
}

/// The names the requests need that `env` has no value for. Reads which
/// Keychain entries exist, never what they hold.
pub async fn missing_vars(
    engine: &dyn ApiClientCtx,
    env: &ApiEnvironment,
    source: &Source,
    records: &[OpRecord],
) -> Vec<String> {
    let blob = if env.secret_keys.is_empty() {
        BTreeMap::new()
    } else {
        api_secrets::load_blob_async(engine.secrets(), &api_secrets::env_ref(&env.id)).await
    };
    crate::plan::variables(&source.names, "", records.iter().map(|r| &r.generated))
        .into_iter()
        .map(|v| v.name)
        .filter(|name| {
            let plain = env
                .variables
                .get(name)
                .and_then(Value::as_str)
                .is_some_and(|s| !s.is_empty());
            !plain && !blob.get(name).is_some_and(|s| !s.is_empty())
        })
        .collect()
}

/// Everything the collection's page shows.
pub async fn collection(
    ctx: &dyn ApiRepoCtx,
    source: Source,
    records: Vec<OpRecord>,
) -> Result<RepoCollection> {
    let engine = ctx.engine();
    let repo = engine.repo();
    let collection = repo.get_collection(&source.collection_id).await?;
    let saved = requests(&repo, &records).await?;
    let operations: Vec<OpRow> = records
        .iter()
        .filter_map(|r| {
            let q = saved.get(&r.key)?;
            Some(row(
                &source.spec,
                &r.key,
                &r.source,
                q.name.clone(),
                Some((r, q)),
            ))
        })
        .collect();
    let environment = match &source.environment_id {
        Some(id) => repo.get_environment(id).await.ok(),
        None => None,
    };
    let missing_vars = match &environment {
        Some(env) => missing_vars(engine.as_ref(), env, &source, &records).await,
        None => Vec::new(),
    };
    let now = read::git_state(std::path::Path::new(&source.root_path)).await;
    let gaps: GapsView = gaps::view(&source, &records);
    Ok(RepoCollection {
        workspace_id: collection.workspace_id,
        collection_name: collection.name,
        commit_now: now.commit,
        environment_id: environment.as_ref().map(|e| e.id.clone()),
        environment_name: environment.map(|e| e.name),
        missing_vars,
        counts: counts(operations.iter().map(|o| &o.source)),
        operations,
        gaps,
        collection_id: source.collection_id,
        name: source.name,
        repo_id: source.repo_id,
        root_path: source.root_path,
        branch: source.branch,
        commit: source.commit,
        updated_at: source.updated_at,
        report: source.report,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source(request: Origin, response: Origin, auth: Origin) -> OpSource {
        OpSource {
            file: Some("a.src".into()),
            line: Some(3),
            request,
            response,
            auth,
        }
    }

    #[test]
    fn a_state_names_the_first_thing_missing() {
        use Origin::{Code, Unknown};
        assert_eq!(state(&source(Code, Code, Code), false), OpState::Checked);
        assert_eq!(
            state(&source(Code, Unknown, Unknown), false),
            OpState::ResponseUnknown
        );
        assert_eq!(
            state(&source(Code, Code, Unknown), false),
            OpState::LoginUnknown
        );
        assert_eq!(state(&source(Code, Code, Code), true), OpState::Removed);
        let nowhere = OpSource {
            file: None,
            ..source(Code, Code, Code)
        };
        assert_eq!(state(&nowhere, false), OpState::NotInCode);
    }

    #[test]
    fn an_operation_counts_once_under_its_weakest_part() {
        use Origin::{Agent, Code, Docs, RepoSpec};
        let list = [
            source(Code, Code, Code),
            source(Code, Docs, Code),
            source(RepoSpec, Agent, Docs),
            source(RepoSpec, RepoSpec, Code),
        ];
        let c = counts(list.iter());
        assert_eq!(
            (c.code, c.docs, c.agent, c.repo_spec, c.unknown),
            (1, 1, 1, 1, 0)
        );
    }
}
