//! An agent's query over `/db/query` ends with the agent that asked for it.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::{Path, State};
use axum::{Extension, Json};
use otto_core::auth::{AuthContext, AuthUser, BoxFuture, RoleChecker};
use otto_core::domain::{Connection, ConnectionKind, Environment, User, WorkspaceRole};
use otto_core::secrets::SecretStore;
use otto_core::{Id, Result};
use otto_state::{ConnectionsRepo, DbExplorerRepo, NewConnection, UsersRepo};
use serde_json::json;
use tokio::io::AsyncReadExt;

use super::{run_query, DbViewerCtx, McpDbEvent};
use crate::service::DbViewerService;
use crate::types::QueryRequest;

struct NoSecrets;
impl SecretStore for NoSecrets {
    fn put(&self, _: &str, _: &str) -> Result<()> {
        Ok(())
    }
    fn get(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn delete(&self, _: &str) -> Result<()> {
        Ok(())
    }
}

struct Anyone;
impl RoleChecker for Anyone {
    fn check<'a>(&'a self, _: &'a User, _: &'a Id, _: WorkspaceRole) -> BoxFuture<'a, Result<()>> {
        Box::pin(async { Ok(()) })
    }
}

struct Told {
    db: Arc<DbViewerService>,
    roles: Arc<dyn RoleChecker>,
    events: Mutex<Vec<McpDbEvent>>,
}

impl DbViewerCtx for Told {
    fn db(&self) -> &Arc<DbViewerService> {
        &self.db
    }
    fn roles(&self) -> &Arc<dyn RoleChecker> {
        &self.roles
    }
    fn on_mcp_activity<'a>(
        &'a self,
        _auth: Option<&'a AuthContext>,
        _conn: &'a Connection,
        ev: McpDbEvent,
    ) -> BoxFuture<'a, ()> {
        self.events.lock().unwrap().push(ev);
        Box::pin(async {})
    }
}

#[tokio::test]
async fn an_agents_query_ends_with_its_caller_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let pool = otto_state::open(&dir.path().join("otto.db")).await.unwrap();
    let root = UsersRepo::new(pool.clone())
        .create("root", "Root", "hash", true)
        .await
        .unwrap();
    // A server that takes the connection and never answers.
    let server = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = server.local_addr().unwrap().port();
    let conn = ConnectionsRepo::new(pool.clone())
        .create(NewConnection {
            workspace_id: None,
            name: "shop".into(),
            kind: ConnectionKind::Mysql,
            params: json!({"host": "127.0.0.1", "port": port, "user": "x", "db": "x"}),
            secret_ref: None,
            first_command: None,
            section_id: None,
            environment: Environment::Dev,
            read_only: false,
            created_by: root.id.clone(),
        })
        .await
        .unwrap();
    // Without a scope a query with an id runs in a task of its own.
    let access = otto_state::resource_access::ResourceAccessRepo::new(pool.clone());
    let kind = otto_core::access::ResourceKind::Connection;
    let mut policy = access.get_policy(kind, &conn.id).await.unwrap();
    let revision = policy.revision;
    policy.mode = otto_core::access::AccessMode::Legacy;
    policy.rules.clear();
    let actor = otto_core::access::AccessActor {
        real_user_id: root.id.clone(),
        effective_user_id: None,
    };
    access.put_policy(&policy, revision, &actor).await.unwrap();
    let db = DbViewerService::new(
        ConnectionsRepo::new(pool.clone()),
        Arc::new(NoSecrets),
        DbExplorerRepo::new(pool),
    );
    let ctx = Arc::new(Told {
        db: Arc::new(db),
        roles: Arc::new(Anyone),
        events: Mutex::default(),
    });
    let agent = AuthContext {
        managed_session_id: Some("s1".into()),
        ..AuthContext::automation(&root, "test")
    };
    let req = QueryRequest {
        statement: "SELECT 1".into(),
        query_id: Some("mine".into()),
        ..QueryRequest::default()
    };
    let shared: Arc<dyn DbViewerCtx> = ctx.clone();
    let call = tokio::spawn(run_query(
        State(shared),
        Extension(AuthUser(root)),
        Some(Extension(agent)),
        Path(conn.id),
        Json(req),
    ));
    let wait = Duration::from_secs(10);
    let accepted = tokio::time::timeout(wait, server.accept()).await;
    let (mut socket, _) = accepted.expect("the query reached the server").unwrap();
    call.abort();
    let ended = tokio::time::timeout(wait, socket.read(&mut [0; 8])).await;
    assert_eq!(ended.expect("the query is still there").unwrap(), 0);
    for _ in 0..100 {
        if ctx.events.lock().unwrap().len() > 1 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let events = ctx.events.lock().unwrap();
    let told: Vec<_> = events.iter().map(|e| (e.status, &e.activity_id)).collect();
    assert_eq!(told.len(), 2, "{told:?}");
    assert_eq!((told[0].0, told[1].0), ("started", "error"));
    assert_eq!(told[0].1, told[1].1);
}
