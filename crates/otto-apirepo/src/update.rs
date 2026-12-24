//! Following the code after new commits: what changed, what the person edited
//! in the meantime, and applying the lines they agreed to. A request is never
//! deleted here.

use std::collections::BTreeMap;

use chrono::Utc;
use otto_apiclient::secrets as api_secrets;
use otto_core::domain::{ApiEnvironment, ApiRequest, User};
use otto_core::{Error, Id, Result};
use serde_json::Value;

use crate::diff::{follow, same_login, Merged};
use crate::make::{Desk, Folders};
use crate::plan::{folder, generate, variables, Generated};
use crate::read::Reading;
use crate::save::{alone, Batch};
use crate::spec::{
    fingerprint, keep_referenced_components, operation, operation_print, operations,
    remove_operation, set_operation, split_key,
};
use crate::store::{OpRecord, Source, Store};
use crate::types::{ApplyResp, Change, ChangeKind, OpSource, Origin};
use crate::{gaps, view, ApiRepoCtx};

/// One operation of the comparison.
struct Step {
    key: String,
    /// The key it had, when the code asks for another host or pattern now.
    was: String,
    source: OpSource,
    /// `None`: the route is not in the code any more.
    next: Option<Generated>,
    fingerprint: String,
    agent: Option<Value>,
    old: Option<OpRecord>,
    current: Option<ApiRequest>,
    merged: Option<Merged>,
    /// `None`: nothing for the person to decide.
    change: Option<Change>,
}

struct Compared {
    /// The new document, with the parts accepted from an agent put back.
    spec: Value,
    steps: Vec<Step>,
}

/// What an update would do. Nothing is written.
pub async fn preview(
    desk: &Desk,
    source: &Source,
    records: Vec<OpRecord>,
    reading: &Reading,
) -> Result<Vec<Change>> {
    let compared = compare(desk, source, records, reading).await?;
    Ok(compared
        .steps
        .into_iter()
        .filter_map(|s| s.change)
        .collect())
}

/// Routes that kept method and path and only answer for another host or other
/// values now: the new key by the old one. Where several share the address it
/// is not said which became which, so none is taken for another.
fn renamed(old: &[String], new: &[String]) -> BTreeMap<String, String> {
    let same = |a: &str, b: &str| split_key(a) == split_key(b);
    let gone: Vec<&String> = old.iter().filter(|k| !new.contains(k)).collect();
    let fresh: Vec<&String> = new.iter().filter(|k| !old.contains(k)).collect();
    let only = |list: &[&String], key: &str| list.iter().filter(|k| same(k, key)).count() == 1;
    gone.iter()
        .filter(|was| only(&gone, was) && only(&fresh, was))
        .filter_map(|was| {
            let now = fresh.iter().find(|k| same(k, was))?;
            Some(((*was).clone(), (*now).clone()))
        })
        .collect()
}

async fn compare(
    desk: &Desk,
    source: &Source,
    records: Vec<OpRecord>,
    reading: &Reading,
) -> Result<Compared> {
    let requests = view::requests(&desk.repo, &records).await?;
    let mut old: BTreeMap<String, OpRecord> =
        records.into_iter().map(|r| (r.key.clone(), r)).collect();
    let mut spec = reading.spec.clone();
    let keys: Vec<String> = operations(&spec).into_iter().map(|o| o.key).collect();
    let had: Vec<String> = old.keys().cloned().collect();
    let renamed = renamed(&had, &keys);
    let before: BTreeMap<&String, &String> = renamed.iter().map(|(was, now)| (now, was)).collect();
    let mut sources = reading.sources.clone();
    let mut agents: BTreeMap<String, Value> = BTreeMap::new();
    for (was, rec) in &old {
        let Some(parts) = &rec.agent else { continue };
        let key = renamed.get(was).unwrap_or(was);
        let origin = sources.entry(key.clone()).or_default();
        if let Some(kept) = gaps::overlay(&mut spec, key, parts, origin) {
            agents.insert(key.clone(), kept);
        }
    }
    keep_referenced_components(&mut spec, &source.spec);

    let mut steps = Vec::with_capacity(keys.len());
    for key in &keys {
        let was = before
            .get(key)
            .map_or_else(|| key.clone(), |k| (*k).clone());
        let key = key.clone();
        let Some(next) = generate(&spec, &key, &source.names) else {
            continue;
        };
        let mut step = Step {
            source: sources.get(&key).cloned().unwrap_or_default(),
            fingerprint: operation_print(&spec, &key),
            agent: agents.remove(&key),
            old: old.remove(&was),
            current: requests.get(&was).cloned(),
            next: Some(next),
            merged: None,
            change: None,
            was,
            key,
        };
        decide(desk, source, &spec, &mut step).await;
        steps.push(step);
    }
    for (key, rec) in old {
        let current = requests.get(&key).cloned();
        let change = (!rec.removed && current.is_some()).then(|| Change {
            key: key.clone(),
            kind: ChangeKind::Removed,
            name: current
                .as_ref()
                .map_or_else(|| key.clone(), |r| r.name.clone()),
            file: rec.source.file.clone(),
            line: rec.source.line,
            updates: Vec::new(),
            keeps: Vec::new(),
        });
        steps.push(Step {
            was: key.clone(),
            key,
            source: rec.source.clone(),
            next: None,
            fingerprint: rec.fingerprint.clone(),
            agent: rec.agent.clone(),
            old: Some(rec),
            current,
            merged: None,
            change,
        });
    }
    Ok(Compared { spec, steps })
}

/// Fill `merged` and `change` of a route that is in the code.
async fn decide(desk: &Desk, source: &Source, spec: &Value, step: &mut Step) {
    let Some(next) = &step.next else { return };
    let line = |kind, name: &str, updates, keeps| Change {
        key: step.key.clone(),
        kind,
        name: name.to_string(),
        file: step.source.file.clone(),
        line: step.source.line,
        updates,
        keeps,
    };
    let Some(old) = &step.old else {
        step.change = Some(line(ChangeKind::Added, &next.name, Vec::new(), Vec::new()));
        return;
    };
    let Some(current) = &step.current else {
        step.change = Some(line(
            ChangeKind::DeletedByYou,
            &next.name,
            Vec::new(),
            Vec::new(),
        ));
        return;
    };
    let same = old.fingerprint == step.fingerprint && old.generated == *next;
    if same && !old.removed {
        return;
    }
    let untouched = login_untouched(desk, current, &old.generated, next).await;
    let merged = follow(current, &old.generated, next, untouched);
    let mut updates = merged.updates.clone();
    if old.removed {
        updates.push("back in the code".into());
    }
    if response_print(spec, &step.key) != response_print(&source.spec, &step.was) {
        updates.push("response".into());
    }
    if updates.is_empty() && merged.keeps.is_empty() {
        updates.push("details".into());
    }
    let change = line(
        ChangeKind::Changed,
        &merged.request.name,
        updates,
        merged.keeps.clone(),
    );
    step.change = Some(change);
    step.merged = Some(merged);
}

fn response_print(spec: &Value, key: &str) -> Option<String> {
    let responses = operation(spec, key)?.get("responses")?;
    Some(fingerprint(&otto_apispec::deref(spec, responses)))
}

/// Is the stored login still the variable Otto wrote? The Keychain is read
/// only when the code asks for another login.
async fn login_untouched(
    desk: &Desk,
    current: &ApiRequest,
    base: &Generated,
    next: &Generated,
) -> bool {
    if base.auth == next.auth {
        return true;
    }
    // A preset is the person's choice of login.
    if api_secrets::saved_guard(&current.auth).is_some() || !same_login(&current.auth, &base.auth) {
        return false;
    }
    let kind = base.auth["type"].as_str().unwrap_or("none");
    let members = api_secrets::secret_members(kind);
    let stored = members
        .iter()
        .any(|m| current.auth.get(*m).is_some_and(|v| v.is_object()));
    if !stored {
        return true;
    }
    let own = api_secrets::request_ref(&current.id);
    let blob = api_secrets::load_blob_async(desk.engine.secrets(), &own).await;
    members.iter().all(|m| {
        let wrote = base.auth.get(*m).and_then(Value::as_str);
        wrote.is_none() || wrote == blob.get(*m).map(String::as_str)
    })
}

/// Apply the picked lines (absent: all but the requests the person deleted).
/// What is not picked stays as it is and is offered again next time. All of it
/// is saved or, after an error, none.
pub async fn apply(
    ctx: &dyn ApiRepoCtx,
    user: &User,
    collection_id: &str,
    reading: &Reading,
    keys: Option<&[String]>,
) -> Result<ApplyResp> {
    let _alone = alone(collection_id).await;
    let desk = Desk::open(ctx, user).await?;
    let store = Store::new(ctx.pool());
    let source = store.get(collection_id).await?;
    let records = store.operations(collection_id).await?;
    let collection = desk.repo.get_collection(&source.collection_id).await?;
    let ws = collection.workspace_id.clone();
    let Compared { mut spec, steps } = compare(&desk, &source, records, reading).await?;
    let collections = desk.repo.list_collections(&ws).await?;
    let mut folders = Folders::existing(&collections, &collection.id);
    let mut batch = Batch::new(&ws);
    let mut resp = ApplyResp {
        collection_id: collection.id.clone(),
        environment_id: source.environment_id.clone(),
        added: 0,
        changed: 0,
        removed: 0,
    };
    let mut out: Vec<OpRecord> = Vec::with_capacity(steps.len());
    for (i, step) in steps.into_iter().enumerate() {
        let kind = step.change.as_ref().map(|c| c.kind);
        let picked = kind.is_some_and(|k| match keys {
            Some(keys) => keys.contains(&step.key),
            None => k != ChangeKind::DeletedByYou,
        });
        let old_op = operation(&source.spec, &step.was).cloned();
        let Some(next) = step.next else {
            // Gone from the code: the request and what it described stay.
            let (Some(mut rec), Some(_)) = (step.old, &step.current) else {
                continue;
            };
            if picked {
                rec.removed = true;
                rec.last_change = None;
                resp.removed += 1;
            }
            if let Some(op) = old_op {
                set_operation(&mut spec, &step.key, op);
            }
            out.push(rec);
            continue;
        };
        if picked {
            let added = kind != Some(ChangeKind::Changed);
            let request_id = match (added, &step.merged, &step.current) {
                (false, Some(m), Some(was)) => {
                    if !m.updates.is_empty() {
                        batch.update_request(was, &m.request, m.login.as_ref())?;
                    }
                    resp.changed += 1;
                    was.id.clone()
                }
                _ => {
                    let path = split_key(&step.key).map(|(_, p)| p).unwrap_or("");
                    let name = operation(&spec, &step.key).and_then(|op| folder(path, op));
                    let parent = folders.id(&mut batch, &collection.id, name.as_deref());
                    resp.added += 1;
                    batch.create_request(&parent, &next, i as i64)?
                }
            };
            out.push(OpRecord {
                key: step.key,
                request_id: Some(request_id),
                fingerprint: step.fingerprint,
                generated: next,
                source: step.source,
                agent: step.agent,
                removed: false,
                last_change: Some(if added { "added" } else { "changed" }.into()),
            });
            continue;
        }
        // Not applied: keep what is there and offer it again.
        match step.old {
            Some(mut rec) => {
                let unchanged = kind.is_none();
                if unchanged {
                    rec.key = step.key;
                    rec.source = step.source;
                    rec.agent = step.agent;
                    rec.last_change = None;
                } else {
                    // The code's new host or pattern is not taken over either.
                    if step.was != step.key {
                        remove_operation(&mut spec, &step.key);
                    }
                    // A route that only moved in its file still links right.
                    rec.source.file = step.source.file;
                    rec.source.line = step.source.line;
                    match (old_op, &step.current) {
                        (Some(op), Some(_)) => set_operation(&mut spec, &rec.key, op),
                        _ => remove_operation(&mut spec, &rec.key),
                    }
                }
                out.push(rec);
            }
            None => remove_operation(&mut spec, &step.key),
        }
    }
    keep_referenced_components(&mut spec, &source.spec);
    let mut report = reading.report.clone();
    report.spec_errors = otto_apispec::validate(&spec);
    report.example_errors = crate::spec::example_errors(&spec);
    let next = Source {
        branch: reading.git.branch.clone().or(source.branch),
        commit: reading.git.commit.clone().or(source.commit),
        spec,
        report,
        // A draft made for the old code is not checked against the new one.
        gaps: None,
        updated_at: Utc::now().to_rfc3339(),
        ..source
    };
    if let Some(env) = environment(&desk, &next, &ws).await? {
        let vars = variables(&next.names, "", out.iter().map(|r| &r.generated));
        batch.add_variables(env, vars);
    }
    batch.commit(&desk, &ctx.pool(), &next, &out).await?;
    Ok(resp)
}

/// The environment made or picked with the collection, while it still is there.
pub async fn environment(desk: &Desk, source: &Source, ws: &Id) -> Result<Option<ApiEnvironment>> {
    let Some(id) = &source.environment_id else {
        return Ok(None);
    };
    match desk.repo.get_environment(id).await {
        Ok(env) => Ok(Some(env).filter(|env| desk.repo.reaches(&env.workspace_id, ws))),
        Err(Error::NotFound(_)) => Ok(None),
        Err(e) => Err(e),
    }
}

/// The parts nobody knows, which an agent could look for.
pub fn unknown_parts(s: &OpSource) -> Vec<&'static str> {
    [
        ("request", s.request),
        ("response", s.response),
        ("auth", s.auth),
    ]
    .into_iter()
    .filter(|(_, o)| *o == Origin::Unknown)
    .map(|(p, _)| p)
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn found(old: &[&str], new: &[&str]) -> Vec<(String, String)> {
        let own = |keys: &[&str]| keys.iter().map(|k| k.to_string()).collect::<Vec<_>>();
        renamed(&own(old), &own(new)).into_iter().collect()
    }

    #[test]
    fn a_route_that_only_asks_for_another_pattern_is_the_same_route() {
        let (was, now) = ("GET /seeds/{id} [id=[0-9]+]", "GET /seeds/{id} [id=[a-z]+]");
        let pair = |a: &str, b: &str| vec![(a.to_string(), b.to_string())];
        assert_eq!(found(&[was], &[now]), pair(was, now));
        assert_eq!(
            found(&["GET /seeds/{id}"], &[now]),
            pair("GET /seeds/{id}", now)
        );
        let kept = "GET /seeds/{word}";
        assert_eq!(found(&[was, kept], &[now, kept]), pair(was, now));
    }

    #[test]
    fn two_routes_with_one_address_are_not_taken_for_each_other() {
        let (a, b) = ("GET /offers [www.a.example]", "GET /offers [www.b.example]");
        // A second host is new; the first is as it was.
        assert!(found(&[a], &[a, b]).is_empty());
        assert!(found(&[a, b], &[b]).is_empty());
        // Which of the two one of them became is not said.
        assert!(found(&["GET /offers"], &[a, b]).is_empty());
        assert!(found(&[a, b], &["GET /offers"]).is_empty());
        assert!(found(&[a], &["PUT /offers [www.b.example]"]).is_empty());
    }
}
