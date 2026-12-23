//! One change to a collection, all or nothing. What it will do is collected
//! first; then the logins go to the Keychain, every row is written in one
//! database transaction, and an error on the way puts the Keychain back.

use std::collections::{BTreeMap, BTreeSet};

use otto_apiclient::secrets as api_secrets;
use otto_core::domain::{ApiEnvironment, ApiRequest};
use otto_core::keyed_lock::KeyedLocks;
use otto_core::{new_id, Error, Id, Result};
use otto_state::{ApiClientRepo, DbPool, NewApiCollection, NewApiEnvironment, NewApiRequest};
use serde_json::{json, Map, Value};
use tokio::sync::OwnedMutexGuard;

use crate::make::Desk;
use crate::plan::Generated;
use crate::store::{save_on, OpRecord, Source};
use crate::types::PlannedVar;

type Blob = BTreeMap<String, String>;

/// One change at a time per collection: an update and an accepted draft each
/// write the whole document.
pub async fn alone(collection_id: &str) -> OwnedMutexGuard<()> {
    static LOCKS: KeyedLocks<String> = KeyedLocks::new();
    LOCKS.lock(collection_id).await
}

struct Edit {
    was: ApiRequest,
    next: NewApiRequest,
}

enum Env {
    New(Id, NewApiEnvironment),
    /// Gets the variables it lacks.
    Add(ApiEnvironment, Vec<PlannedVar>),
}

/// The rows and logins of one change, not written yet.
pub struct Batch {
    ws: Id,
    collections: Vec<(Id, NewApiCollection)>,
    environment: Option<Env>,
    created: Vec<NewApiRequest>,
    edits: Vec<Edit>,
    /// What the Keychain entry of a request becomes; empty: no entry.
    logins: BTreeMap<Id, Blob>,
}

impl Batch {
    pub fn new(ws: &Id) -> Self {
        Self {
            ws: ws.clone(),
            collections: Vec::new(),
            environment: None,
            created: Vec::new(),
            edits: Vec::new(),
            logins: BTreeMap::new(),
        }
    }

    pub fn create_collection(&mut self, name: &str, parent: Option<&Id>, position: i64) -> Id {
        let id = new_id();
        self.collections.push((
            id.clone(),
            NewApiCollection {
                workspace_id: self.ws.clone(),
                name: name.to_string(),
                parent_id: parent.cloned(),
                position,
            },
        ));
        id
    }

    /// The row's `auth` with a marker for its secret member, whose value is
    /// kept for the Keychain.
    fn login(&mut self, request_id: &Id, url: &str, login: &Value) -> Result<Value> {
        let own = api_secrets::request_ref(request_id);
        let (row, blob) =
            api_secrets::split_auth_secrets_for_save(login, &own, &BTreeMap::new(), url, true)
                .map_err(Error::Invalid)?;
        self.logins.insert(request_id.clone(), blob);
        Ok(api_secrets::with_saved_guard(row, None))
    }

    /// A generated request in `folder_id`.
    pub fn create_request(&mut self, folder_id: &Id, g: &Generated, position: i64) -> Result<Id> {
        let id = new_id();
        let auth = if g.auth["type"] == "none" {
            g.auth.clone()
        } else {
            self.login(&id, &g.url, &g.auth)?
        };
        self.created.push(NewApiRequest {
            id: Some(id.clone()),
            workspace_id: self.ws.clone(),
            collection_id: Some(folder_id.clone()),
            name: g.name.clone(),
            method: g.method.clone(),
            url: g.url.clone(),
            headers: g.headers.clone(),
            query: g.query.clone(),
            body_mode: g.body_mode.clone(),
            body: g.body.clone(),
            auth,
            ssh_connection_id: None,
            k8s_route: None,
            extras: crate::plan::extras(&g.docs),
            position,
        });
        Ok(id)
    }

    /// `next` over the row as it was read. `login`: its new one, when it changes.
    pub fn update_request(
        &mut self,
        was: &ApiRequest,
        next: &ApiRequest,
        login: Option<&Value>,
    ) -> Result<()> {
        let auth = match login {
            None => next.auth.clone(),
            Some(login) => self.login(&was.id, &next.url, login)?,
        };
        self.edits.push(Edit {
            was: was.clone(),
            next: NewApiRequest {
                id: None,
                workspace_id: next.workspace_id.clone(),
                collection_id: next.collection_id.clone(),
                name: next.name.clone(),
                method: next.method.clone(),
                url: next.url.clone(),
                headers: next.headers.clone(),
                query: next.query.clone(),
                body_mode: next.body_mode.clone(),
                body: next.body.clone(),
                auth,
                ssh_connection_id: next.ssh_connection_id.clone(),
                k8s_route: next.k8s_route.clone(),
                extras: next.extras.clone(),
                position: next.position,
            },
        });
        Ok(())
    }

    /// A new environment. A secret variable is only named; its value is the
    /// person's to type.
    pub fn create_environment(&mut self, name: &str, vars: &[PlannedVar]) -> Id {
        let id = new_id();
        let (variables, secret_keys) = merged_variables(&json!({}), &[], vars);
        self.environment = Some(Env::New(
            id.clone(),
            NewApiEnvironment {
                workspace_id: self.ws.clone(),
                name: name.to_string(),
                variables,
                secret_keys,
                k8s_route: None,
            },
        ));
        id
    }

    /// Give `env` the variables it lacks; what it has stays.
    pub fn add_variables(&mut self, env: ApiEnvironment, vars: Vec<PlannedVar>) {
        self.environment = Some(Env::Add(env, vars));
    }

    /// Write everything, the link and the records of the collection included.
    /// After an error nothing of it is left, in the database or the Keychain.
    pub async fn commit(
        self,
        desk: &Desk,
        pool: &DbPool,
        source: &Source,
        records: &[OpRecord],
    ) -> Result<()> {
        // Nobody else swaps the login of these requests meanwhile. Sorted, so
        // two changes never wait for each other.
        let held: BTreeSet<Id> = self.edits.iter().map(|e| e.was.id.clone()).collect();
        let mut guards = Vec::with_capacity(held.len());
        for id in &held {
            guards.push(api_secrets::request_guard(id).await);
        }
        // Checked again by each UPDATE; here it spares the Keychain a detour.
        for e in self
            .edits
            .iter()
            .filter(|e| self.logins.contains_key(&e.was.id))
        {
            match desk.repo.get_request(&e.was.id).await {
                Ok(now) if now.updated_at == e.was.updated_at => {}
                Ok(_) | Err(Error::NotFound(_)) => return Err(changed_meanwhile(&e.was)),
                Err(e) => return Err(e),
            }
        }
        let secrets = desk.engine.secrets();
        let mut before: Vec<(&Id, Blob)> = Vec::new();
        let mut written: Result<()> = Ok(());
        for (id, blob) in self.logins.iter().filter(|(_, b)| !b.is_empty()) {
            let own = api_secrets::request_ref(id);
            let old = if held.contains(id) {
                match api_secrets::load_blob_checked_async(secrets, &own).await {
                    Ok(old) => old,
                    Err(e) => {
                        written = Err(e);
                        break;
                    }
                }
            } else {
                Blob::new()
            };
            // Noted first: a write that failed may still have happened.
            before.push((id, old));
            written = api_secrets::store_blob_async(secrets, &own, blob).await;
            if written.is_err() {
                break;
            }
        }
        let saved = match written {
            Ok(()) => self.write_rows(pool, source, records).await,
            Err(e) => Err(e),
        };
        let environment = match saved {
            Ok(environment) => environment,
            Err(e) => {
                for (id, old) in before {
                    let own = api_secrets::request_ref(id);
                    if let Err(e) = api_secrets::store_blob_async(secrets, &own, &old).await {
                        tracing::warn!("api from a repository: put the login of {id} back: {e}");
                    }
                }
                return Err(e);
            }
        };
        // A login that is gone leaves its entry only now: the old row needed it.
        let emptied = held
            .iter()
            .filter(|id| self.logins.get(*id).is_some_and(Blob::is_empty));
        for id in emptied {
            let own = api_secrets::request_ref(id);
            if let Err(e) = api_secrets::store_blob_async(secrets, &own, &Blob::new()).await {
                tracing::warn!("api from a repository: remove the old login of {id}: {e}");
            }
        }
        drop(guards);
        if let Some((ws, id)) = environment {
            desk.changed(&ws, "environment", Some(&id), false);
        }
        desk.changed(&self.ws, "collection", None, false);
        desk.changed(&self.ws, "request", None, false);
        Ok(())
    }

    /// The transaction. Answers the environment it wrote, with its workspace.
    async fn write_rows(
        &self,
        pool: &DbPool,
        source: &Source,
        records: &[OpRecord],
    ) -> Result<Option<(Id, Id)>> {
        let db = |e: sqlx::Error| Error::Internal(format!("api from a repository: {e}"));
        // Dropped without a commit, it rolls back.
        let mut tx = pool.begin().await.map_err(db)?;
        for (id, c) in &self.collections {
            ApiClientRepo::insert_collection(&mut *tx, id.clone(), c.clone()).await?;
        }
        let mut environment = None;
        match &self.environment {
            None => {}
            Some(Env::New(id, e)) => {
                ApiClientRepo::insert_environment(&mut *tx, id.clone(), e.clone()).await?;
                environment = Some((e.workspace_id.clone(), id.clone()));
            }
            Some(Env::Add(env, vars)) => {
                // As it is now, so a value typed meanwhile stays.
                let now = ApiClientRepo::read_environment(&mut *tx, &env.id).await?;
                let (variables, keys) = merged_variables(&now.variables, &now.secret_keys, vars);
                if variables != now.variables || keys != now.secret_keys {
                    ApiClientRepo::write_environment(
                        &mut *tx,
                        &now.id,
                        None,
                        Some(&variables),
                        Some(&keys),
                    )
                    .await?;
                    environment = Some((now.workspace_id, now.id));
                }
            }
        }
        for q in &self.created {
            ApiClientRepo::insert_request(&mut *tx, q.clone()).await?;
        }
        for e in &self.edits {
            let at = Some(e.was.updated_at);
            ApiClientRepo::replace_request(&mut *tx, &e.was.id, e.next.clone(), at)
                .await?
                .ok_or_else(|| changed_meanwhile(&e.was))?;
        }
        save_on(&mut tx, source, records).await?;
        tx.commit().await.map_err(db)?;
        Ok(environment)
    }
}

fn changed_meanwhile(was: &ApiRequest) -> Error {
    Error::Conflict(format!(
        "\u{201c}{}\u{201d} was changed or deleted while this was being saved. Nothing was saved; try again",
        was.name
    ))
}

/// `variables` and `secret_keys` with the missing ones of `vars` added. An
/// address the environment has under the same name, even another one, stays.
fn merged_variables(
    variables: &Value,
    secret_keys: &[String],
    vars: &[PlannedVar],
) -> (Value, Vec<String>) {
    let mut out: Map<String, Value> = variables.as_object().cloned().unwrap_or_default();
    let mut keys = secret_keys.to_vec();
    for v in vars {
        if keys.contains(&v.name) {
            continue;
        }
        if v.secret {
            if !out.contains_key(&v.name) {
                keys.push(v.name.clone());
            }
            continue;
        }
        let empty = out
            .get(&v.name)
            .and_then(Value::as_str)
            .is_none_or(str::is_empty);
        if empty {
            out.insert(v.name.clone(), json!(v.value));
        }
    }
    (Value::Object(out), keys)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use otto_apiclient::engine::ApiClientCtx;
    use otto_core::domain::{Connection, User};
    use otto_core::event::Event;
    use otto_core::secrets::SecretStore;

    use super::*;
    use crate::diff::tests::generated;
    use crate::plan::Naming;
    use crate::types::Report;

    /// A Keychain in memory that refuses to write after `room` entries.
    struct Keys {
        kept: Mutex<BTreeMap<String, String>>,
        room: AtomicUsize,
    }

    impl SecretStore for Keys {
        fn put(&self, key: &str, value: &str) -> Result<()> {
            if self.room.load(Ordering::SeqCst) == 0 {
                return Err(Error::Internal("the Keychain is locked".into()));
            }
            self.room.fetch_sub(1, Ordering::SeqCst);
            self.kept.lock().unwrap().insert(key.into(), value.into());
            Ok(())
        }
        fn get(&self, key: &str) -> Result<Option<String>> {
            Ok(self.kept.lock().unwrap().get(key).cloned())
        }
        fn delete(&self, key: &str) -> Result<()> {
            self.kept.lock().unwrap().remove(key);
            Ok(())
        }
    }

    #[derive(Clone)]
    struct Engine(ApiClientRepo, Arc<dyn SecretStore>);

    #[async_trait::async_trait]
    impl ApiClientCtx for Engine {
        fn clone_arc(&self) -> Arc<dyn ApiClientCtx> {
            Arc::new(self.clone())
        }
        fn repo(&self) -> ApiClientRepo {
            self.0.clone()
        }
        fn secrets(&self) -> &Arc<dyn SecretStore> {
            &self.1
        }
        async fn workspace_settings(&self, _: &Id) -> Option<Value> {
            None
        }
        async fn require_editor(&self, _: &User, _: &Id) -> Result<()> {
            Ok(())
        }
        async fn tunnel_connection(
            &self,
            _: &Id,
            _: &Id,
        ) -> std::result::Result<Connection, String> {
            Err("no tunnels here".into())
        }
        fn broadcast(&self, _: Event) {}
        fn park_body(&self, _: &Id, _: &Id, _: Option<String>, _: Vec<u8>) -> Id {
            Id::new()
        }
    }

    async fn desk(room: usize) -> (Desk, Arc<Keys>, DbPool) {
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(
                sqlx::sqlite::SqliteConnectOptions::new()
                    .in_memory(true)
                    .foreign_keys(false),
            )
            .await
            .unwrap();
        otto_state::migrator().run(&pool).await.unwrap();
        let pool = DbPool::from(pool);
        let repo = ApiClientRepo::new(pool.clone());
        let keys = Arc::new(Keys {
            kept: Mutex::default(),
            room: AtomicUsize::new(room),
        });
        let engine = Arc::new(Engine(repo.clone(), keys.clone()));
        (Desk { engine, repo }, keys, pool)
    }

    fn source(collection_id: &Id) -> Source {
        Source {
            collection_id: collection_id.clone(),
            repo_id: None,
            root_path: "/code/orders".into(),
            name: "orders".into(),
            names: Naming::new("orders"),
            branch: None,
            commit: None,
            environment_id: None,
            spec: json!({"openapi": "3.0.3", "paths": {}}),
            report: Report::default(),
            gaps: None,
            created_by: None,
            created_at: "2026-12-23T00:00:00Z".into(),
            updated_at: "2026-12-23T00:00:00Z".into(),
        }
    }

    /// Rows of every table a change writes.
    async fn rows(pool: &DbPool) -> Vec<i64> {
        let mut out = Vec::new();
        for sql in [
            "SELECT COUNT(*) FROM api_collections",
            "SELECT COUNT(*) FROM api_requests",
            "SELECT COUNT(*) FROM api_environments",
            "SELECT COUNT(*) FROM api_repo_sources",
        ] {
            out.push(sqlx::query_scalar(sql).fetch_one(pool).await.unwrap());
        }
        out
    }

    /// A collection with two requests that log in and an environment.
    fn new_collection() -> (Batch, Id, Vec<Id>) {
        let mut batch = Batch::new(&"w".into());
        let root = batch.create_collection("Orders", None, 0);
        let ids = (0..2)
            .map(|i| batch.create_request(&root, &generated(), i).unwrap())
            .collect();
        batch.create_environment("Staging", &[var("o_url", false, "https://a.test")]);
        (batch, root, ids)
    }

    #[tokio::test]
    async fn a_keychain_that_fails_halfway_leaves_nothing_behind() {
        let (desk, keys, pool) = desk(1).await;
        let (batch, root, _) = new_collection();
        assert!(batch
            .commit(&desk, &pool, &source(&root), &[])
            .await
            .is_err());
        assert_eq!(rows(&pool).await, [0, 0, 0, 0]);
        assert!(keys.kept.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn one_request_saved_meanwhile_undoes_the_whole_change() {
        let (desk, keys, pool) = desk(100).await;
        let (batch, root, ids) = new_collection();
        batch
            .commit(&desk, &pool, &source(&root), &[])
            .await
            .unwrap();
        assert_eq!(rows(&pool).await, [1, 2, 1, 1]);
        let before = keys.kept.lock().unwrap().clone();
        assert_eq!(before.len(), 2);

        let first = desk.repo.get_request(&ids[0]).await.unwrap();
        let second = desk.repo.get_request(&ids[1]).await.unwrap();
        let mut batch = Batch::new(&"w".into());
        let folder = batch.create_collection("More", Some(&root), 1);
        batch.create_request(&folder, &generated(), 2).unwrap();
        let mut next = first.clone();
        next.name = "New name".into();
        let login = json!({"type": "bearer", "token": "{{other}}"});
        batch.update_request(&first, &next, Some(&login)).unwrap();
        batch.update_request(&second, &next, None).unwrap();

        // The person saves the second one before the change is written.
        let mut theirs = Batch::new(&"w".into());
        let mut mine = second.clone();
        mine.name = "Mine".into();
        theirs.update_request(&second, &mine, None).unwrap();
        theirs
            .commit(&desk, &pool, &source(&root), &[])
            .await
            .unwrap();

        let mut changed = source(&root);
        changed.commit = Some("abc".into());
        let refused = batch.commit(&desk, &pool, &changed, &[]).await;
        assert!(matches!(refused, Err(Error::Conflict(_))), "{refused:?}");
        assert_eq!(rows(&pool).await, [1, 2, 1, 1]);
        assert_eq!(
            *keys.kept.lock().unwrap(),
            before,
            "the logins are as they were"
        );
        let first = desk.repo.get_request(&ids[0]).await.unwrap();
        assert_eq!(first.name, "List orders");
        let second = desk.repo.get_request(&ids[1]).await.unwrap();
        assert_eq!(second.name, "Mine");
        let link = crate::store::Store::new(pool).get(&root).await.unwrap();
        assert_eq!(link.commit, None);
    }

    fn var(name: &str, secret: bool, value: &str) -> PlannedVar {
        PlannedVar {
            name: name.into(),
            secret,
            value: value.into(),
        }
    }

    #[test]
    fn variables_are_added_and_never_replaced() {
        let have = json!({"o_url": "https://mine.test", "x": "1"});
        let vars = [
            var("o_url", false, "https://found.test"),
            var("o_token", true, ""),
            var("o_user", false, ""),
        ];
        let (out, keys) = merged_variables(&have, &["old".into()], &vars);
        assert_eq!(
            out,
            json!({"o_url": "https://mine.test", "x": "1", "o_user": ""})
        );
        assert_eq!(keys, vec!["old".to_string(), "o_token".into()]);
        assert_eq!(merged_variables(&out, &keys, &vars), (out, keys));
    }
}
