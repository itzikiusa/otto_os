//! A flow's fact collector reaches databases through this bridge only: what it
//! may not read is refused on the tool it is really offered, by the daemon's router.

use super::*;

#[tokio::test]
async fn the_query_tool_withholds_other_peoples_queries_from_a_fact_collector() {
    let temp = tempfile::tempdir().unwrap();
    let pool = otto_state::open(&temp.path().join("otto.db"))
        .await
        .unwrap();
    let server = otto_server::ServerCtx::for_tests(&pool, temp.path()).await;
    let user = otto_state::UsersRepo::new(pool.clone())
        .create("owner", "unused", "Owner", true)
        .await
        .unwrap();
    let ws = otto_state::WorkspacesRepo::new(pool.clone())
        .create("Facts", temp.path().to_str().unwrap(), &user.id)
        .await
        .unwrap();
    // Nothing listens there: a query that is let through fails to connect.
    let conn = otto_state::ConnectionsRepo::new(pool.clone())
        .create(otto_state::NewConnection {
            workspace_id: Some(ws.id.clone()),
            name: "cache".into(),
            kind: otto_core::domain::ConnectionKind::Redis,
            params: json!({"host": "127.0.0.1", "port": 1}),
            secret_ref: None,
            first_command: None,
            section_id: None,
            environment: otto_core::domain::Environment::Prod,
            read_only: true,
            created_by: user.id.clone(),
        })
        .await
        .unwrap();
    let (api, root) = otto_server::modules::module_routers(&server);
    let app = otto_server::build_router(server, api, root);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let serving = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    for collector in [true, false] {
        let session = otto_state::SessionsRepo::new(pool.clone())
            .create(otto_state::NewSession {
                workspace_id: ws.id.clone(),
                kind: otto_core::domain::SessionKind::Agent,
                provider: "claude".into(),
                title: "Facts".into(),
                cwd: temp.path().display().to_string(),
                provider_session_id: None,
                connection_id: None,
                created_by: user.id.clone(),
                meta: json!({"read_only": true, "otto_reads": collector}),
            })
            .await
            .unwrap();
        let (token, _) = otto_rbac::AuthRepo::new(pool.clone())
            .issue_session_api_token(&user.id, &session.id)
            .await
            .unwrap();
        let mut ctx = test_ctx();
        ctx.base = format!("http://{addr}");
        ctx.token = token;
        for (statement, refused) in [("SLOWLOG GET", collector), ("HGETALL big", false)] {
            let args = json!({"connection_id": conn.id, "statement": statement});
            let said = run_tool(&ctx, "otto_db_query", &args).await.unwrap_err();
            assert_eq!(said.contains("fact collector"), refused, "{said}");
        }
    }
    serving.abort();
}
