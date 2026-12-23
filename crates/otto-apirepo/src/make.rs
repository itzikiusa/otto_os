//! A new collection from a reviewed reading, and the folders and address that
//! an update needs too.

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::Utc;
use otto_apiclient::engine::ApiClientCtx;
use otto_core::domain::{ApiCollection, User};
use otto_core::event::Event;
use otto_core::{Error, Id, Result};
use otto_state::ApiClientRepo;

use crate::plan::{base_url, folder, generate, variables, Generated, Naming};
use crate::read::{Place, Reading};
use crate::save::Batch;
use crate::spec::{operation_print, operations, Operation};
use crate::store::{OpRecord, Source};
use crate::types::{ApplyReq, ApplyResp};
use crate::ApiRepoCtx;

/// The engine handle and the caller's reach, for one change.
pub struct Desk {
    pub engine: Arc<dyn ApiClientCtx>,
    /// Every workspace the person may edit.
    pub repo: ApiClientRepo,
}

impl Desk {
    pub async fn open(ctx: &dyn ApiRepoCtx, user: &User) -> Result<Self> {
        let engine = ctx.engine();
        let repo = engine.repo_for(&user.id).await?;
        Ok(Self { engine, repo })
    }

    pub fn changed(&self, ws: &Id, kind: &str, id: Option<&Id>, deleted: bool) {
        self.engine.broadcast(Event::ApiClientChanged {
            workspace_id: ws.clone(),
            kind: kind.into(),
            id: id.cloned(),
            deleted,
        });
    }
}

/// The address the person typed (or the one found), as a variable's value.
pub fn checked_base_url(typed: Option<&str>, found: &str) -> Result<String> {
    let url = typed.map(str::trim).unwrap_or(found).trim_end_matches('/');
    if url.is_empty() {
        return Ok(String::new());
    }
    let http = url.starts_with("http://") || url.starts_with("https://");
    if !http || url.contains(char::is_whitespace) {
        return Err(Error::Invalid(
            "The address must start with http:// or https://".into(),
        ));
    }
    if crate::spec::without_userinfo(url).is_some() {
        return Err(Error::Invalid(
            "Leave the user and password out of the address. They belong in the login".into(),
        ));
    }
    Ok(url.to_string())
}

/// Make the collection of a reviewed reading, all of it or nothing.
pub async fn create(
    ctx: &dyn ApiRepoCtx,
    user: &User,
    ws: &Id,
    place: &Place,
    reading: &Reading,
    req: &ApplyReq,
) -> Result<ApplyResp> {
    let desk = Desk::open(ctx, user).await?;
    let names = Naming::new(&place.name);
    let spec = &reading.spec;
    let address = checked_base_url(req.base_url.as_deref(), &base_url(spec))?;
    let mut plan: Vec<(String, Option<String>, Generated)> = Vec::new();
    for Operation { key, path, op, .. } in operations(spec) {
        if let Some(g) = generate(spec, &key, &names) {
            plan.push((key, folder(path, op), g));
        }
    }
    if plan.is_empty() {
        return Err(Error::Invalid("No routes were found in this folder".into()));
    }
    let or_place = |typed: Option<&str>| match typed.map(str::trim).unwrap_or("") {
        "" => place.name.clone(),
        name => name.to_string(),
    };
    let mut batch = Batch::new(ws);
    let root = batch.create_collection(&or_place(req.name.as_deref()), None, 0);
    let vars = variables(&names, &address, plan.iter().map(|p| &p.2));
    let pick = req.environment.clone().unwrap_or_default();
    let environment = match &pick.id {
        None => batch.create_environment(&or_place(pick.name.as_deref()), &vars),
        Some(id) => {
            let env = desk.repo.get_environment(id).await?;
            if !desk.repo.reaches(&env.workspace_id, ws) {
                return Err(Error::NotFound("api environment".into()));
            }
            batch.add_variables(env, vars);
            id.clone()
        }
    };
    let mut folders = Folders::new(plan.iter().map(|p| p.1.clone()));
    let mut records = Vec::with_capacity(plan.len());
    for (i, (key, folder, g)) in plan.into_iter().enumerate() {
        let parent = folders.id(&mut batch, &root, folder.as_deref());
        let request_id = batch.create_request(&parent, &g, i as i64)?;
        records.push(OpRecord {
            fingerprint: operation_print(spec, &key),
            source: reading.sources.get(&key).cloned().unwrap_or_default(),
            key,
            request_id: Some(request_id),
            generated: g,
            agent: None,
            removed: false,
            last_change: None,
        });
    }
    let now = Utc::now().to_rfc3339();
    let source = Source {
        collection_id: root.clone(),
        repo_id: place.repo_id.clone(),
        root_path: place.root.to_string_lossy().into_owned(),
        name: place.name.clone(),
        names,
        branch: reading.git.branch.clone(),
        commit: reading.git.commit.clone(),
        environment_id: Some(environment.clone()),
        spec: spec.clone(),
        report: reading.report.clone(),
        gaps: None,
        created_by: Some(user.id.clone()),
        created_at: now.clone(),
        updated_at: now,
    };
    batch.commit(&desk, &ctx.pool(), &source, &records).await?;
    Ok(ApplyResp {
        collection_id: root,
        environment_id: Some(environment),
        added: records.len(),
        changed: 0,
        removed: 0,
    })
}

/// The folders of one collection, made as requests need them.
pub struct Folders {
    ids: BTreeMap<String, Id>,
    /// Every request belongs to the same one: they sit in the collection.
    flat: bool,
}

impl Folders {
    fn new(wanted: impl Iterator<Item = Option<String>>) -> Self {
        let mut all: Vec<Option<String>> = wanted.collect();
        all.sort();
        all.dedup();
        Self {
            ids: BTreeMap::new(),
            flat: all.len() < 2,
        }
    }

    /// The folders `root` has now (an update adds to them).
    pub fn existing(collections: &[ApiCollection], root: &Id) -> Self {
        let ids: BTreeMap<String, Id> = collections
            .iter()
            .filter(|c| c.parent_id.as_ref() == Some(root))
            .map(|c| (c.name.clone(), c.id.clone()))
            .collect();
        Self {
            flat: ids.is_empty(),
            ids,
        }
    }

    pub fn id(&mut self, batch: &mut Batch, root: &Id, name: Option<&str>) -> Id {
        let Some(name) = name.filter(|_| !self.flat) else {
            return root.clone();
        };
        if let Some(id) = self.ids.get(name) {
            return id.clone();
        }
        let id = batch.create_collection(name, Some(root), self.ids.len() as i64);
        self.ids.insert(name.to_string(), id.clone());
        id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_address_is_http_without_a_password() {
        assert_eq!(
            checked_base_url(None, "https://a.test/").unwrap(),
            "https://a.test"
        );
        assert_eq!(
            checked_base_url(Some(" http://b.test "), "x").unwrap(),
            "http://b.test"
        );
        assert_eq!(checked_base_url(Some(""), "https://a.test").unwrap(), "");
        assert!(checked_base_url(Some("a.test"), "").is_err());
        assert!(checked_base_url(Some("https://u:p@a.test"), "").is_err());
    }
}
