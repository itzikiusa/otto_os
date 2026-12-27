//! End-to-end HTTP integration test for exporting and importing Kafka cluster
//! connections through `/api/v1/state/connections/export` and
//! `/api/v1/workspaces/{id}/connections/import/{scan,create}` — both with and
//! without `include_passwords`.

use std::net::SocketAddr;

use chrono::Utc;
use otto_rbac::AuthRepo;
use otto_server::ServerCtx;
use otto_state::DbPool;
use serde_json::{json, Value};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

async fn boot_server() -> (String, String, ServerCtx, tempfile::TempDir) {
    let tmp = tempfile::tempdir().unwrap();
    let opts = SqliteConnectOptions::new()
        .filename(tmp.path().join("otto.db"))
        .create_if_missing(true)
        .foreign_keys(true)
        .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
        .synchronous(sqlx::sqlite::SqliteSynchronous::Normal)
        .busy_timeout(std::time::Duration::from_secs(30));
    let raw = SqlitePoolOptions::new()
        .max_connections(4)
        .connect_with(opts)
        .await
        .expect("connect sqlite");
    otto_state::migrator().run(&raw).await.expect("migrations");
    let pool: DbPool = raw.into();

    sqlx::query(
        "INSERT INTO users (id, username, password_hash, display_name, is_root, created_at)
         VALUES ('root', 'root', 'x', 'Root', 1, ?)",
    )
    .bind(Utc::now().to_rfc3339())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO workspaces (id, name, root_path, settings_json, archived, created_at)
         VALUES ('ws1', 'ws', '/tmp', '{}', 0, ?)",
    )
    .bind(Utc::now().to_rfc3339())
    .execute(&pool)
    .await
    .unwrap();
    sqlx::query(
        "INSERT INTO workspace_members (workspace_id, user_id, role) VALUES ('ws1', 'root', 'admin')",
    )
    .execute(&pool)
    .await
    .unwrap();

    let (token, _) = AuthRepo::new(pool.clone())
        .issue_api_token(&"root".to_string(), Some("ui"))
        .await
        .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let base = format!("http://{addr}");
    let mut ctx = ServerCtx::for_tests(&pool, tmp.path()).await;
    ctx.base_url = base.clone();
    let ctx_clone = ctx.clone();
    let (api_extras, root_extras) = otto_server::modules::module_routers(&ctx);
    let app = otto_server::build_router(ctx, api_extras, root_extras);
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap();
    });
    (base, token, ctx_clone, tmp)
}

#[tokio::test]
async fn kafka_connections_export_and_import_with_and_without_passwords() {
    let (base, token, ctx, _tmp) = boot_server().await;
    let http = reqwest::Client::new();
    let auth = format!("Bearer {token}");

    // 1. Create a Kafka cluster with SASL + Schema Registry passwords and SSH tunnel.
    let create_resp = http
        .post(format!("{base}/api/v1/workspaces/ws1/brokers/clusters"))
        .header("Authorization", &auth)
        .json(&json!({
            "name": "Orders Kafka",
            "bootstrap_servers": "b1.prod:9092,b2.prod:9092",
            "security_protocol": "sasl_ssl",
            "sasl_mechanism": "scram_sha_256",
            "sasl_username": "ops",
            "sasl_password": "sasl-password-123!",
            "tls_skip_verify": false,
            "schema_registry_url": "https://sr.prod:8081",
            "schema_registry_username": "sr-user",
            "schema_registry_password": "sr-password-456!",
            "metrics_url": "http://prom:9100/metrics",
            "color": "#ff5f57",
            "ssh": { "host": "bastion.prod", "port": 22, "user": "jump" },
            "environment": "prod",
            "read_only": true
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(create_resp.status(), 201);
    let original: Value = create_resp.json().await.unwrap();
    let orig_id = original["id"].as_str().unwrap().to_string();
    assert_eq!(original["has_sasl_password"], true);
    assert_eq!(original["has_sr_password"], true);

    // 2. Export WITHOUT passwords — secrets must never appear.
    let exp_plain: Value = http
        .post(format!("{base}/api/v1/state/connections/export"))
        .header("Authorization", &auth)
        .json(&json!({
            "format": "json",
            "scope": "all",
            "include_passwords": false
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(exp_plain["exported_connections"], 1);
    assert_eq!(exp_plain["contains_passwords"], false);
    let plain_json = exp_plain["files"][0]["content"].as_str().unwrap();
    assert!(!plain_json.contains("sasl-password-123!"));
    assert!(!plain_json.contains("sr-password-456!"));
    assert!(plain_json.contains("\"kind\": \"kafka\""));

    // 3. Export WITH passwords — both SASL and Schema Registry secrets are included.
    let exp_pw: Value = http
        .post(format!("{base}/api/v1/state/connections/export"))
        .header("Authorization", &auth)
        .json(&json!({
            "format": "json",
            "scope": "all",
            "include_passwords": true
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(exp_pw["exported_connections"], 1);
    assert_eq!(exp_pw["contains_passwords"], true);
    let pw_json = exp_pw["files"][0]["content"].as_str().unwrap();
    assert!(pw_json.contains("sasl-password-123!"));
    assert!(pw_json.contains("sr-password-456!"));

    // 4. Delete original, then scan + import the WITHOUT-password export.
    let del = http
        .delete(format!("{base}/api/v1/brokers/clusters/{orig_id}"))
        .header("Authorization", &auth)
        .send()
        .await
        .unwrap();
    assert_eq!(del.status(), 204);

    let scan_plain: Value = http
        .post(format!(
            "{base}/api/v1/workspaces/ws1/connections/import/scan"
        ))
        .header("Authorization", &auth)
        .json(&json!({ "content": plain_json }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(scan_plain["source"], "otto");
    let row_plain = &scan_plain["connections"][0];
    assert_eq!(row_plain["kind"], "kafka");
    assert_eq!(row_plain["supported"], true);
    assert_eq!(row_plain["needs_password"], true);
    assert!(row_plain.get("saved_password").is_none());
    assert!(row_plain.get("saved_sr_password").is_none());

    let imp_plain: Value = http
        .post(format!(
            "{base}/api/v1/workspaces/ws1/connections/import/create"
        ))
        .header("Authorization", &auth)
        .json(&json!({
            "connections": [{
                "action": "create",
                "name": row_plain["name"],
                "kind": row_plain["kind"],
                "params": row_plain["params"],
                "environment": row_plain["environment"],
                "read_only": row_plain["read_only"]
            }]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(imp_plain["failed"].as_array().unwrap().len(), 0);
    let created_plain = &imp_plain["created_clusters"][0];
    assert_eq!(created_plain["name"], "Orders Kafka");
    assert_eq!(
        created_plain["bootstrap_servers"],
        "b1.prod:9092,b2.prod:9092"
    );
    assert_eq!(created_plain["has_sasl_password"], false);
    assert_eq!(created_plain["has_sr_password"], false);
    assert_eq!(created_plain["environment"], "prod");
    assert_eq!(created_plain["read_only"], true);
    assert_eq!(created_plain["ssh"]["host"], "bastion.prod");

    // 5. Scan + import the WITH-password export into a second profile and verify Keychain secrets!
    let scan_pw: Value = http
        .post(format!(
            "{base}/api/v1/workspaces/ws1/connections/import/scan"
        ))
        .header("Authorization", &auth)
        .json(&json!({ "content": pw_json }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let row_pw = &scan_pw["connections"][0];
    assert_eq!(row_pw["needs_password"], false);
    assert!(row_pw["saved_password"].as_str().is_some());
    assert!(row_pw["saved_sr_password"].as_str().is_some());
    assert!(!scan_pw.to_string().contains("sasl-password-123!"));
    assert!(!scan_pw.to_string().contains("sr-password-456!"));

    let imp_pw: Value = http
        .post(format!(
            "{base}/api/v1/workspaces/ws1/connections/import/create"
        ))
        .header("Authorization", &auth)
        .json(&json!({
            "connections": [{
                "action": "create",
                "name": "Orders Kafka Restored",
                "kind": row_pw["kind"],
                "params": row_pw["params"],
                "environment": row_pw["environment"],
                "read_only": row_pw["read_only"],
                "saved_password": row_pw["saved_password"],
                "saved_sr_password": row_pw["saved_sr_password"]
            }]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(imp_pw["failed"].as_array().unwrap().len(), 0);
    let created_pw = &imp_pw["created_clusters"][0];
    let restored_id = created_pw["id"].as_str().unwrap().to_string();
    assert_eq!(created_pw["has_sasl_password"], true);
    assert_eq!(created_pw["has_sr_password"], true);

    // Confirm the stored Keychain secrets match byte-for-byte via export!
    let reexport: Value = http
        .post(format!("{base}/api/v1/state/connections/export"))
        .header("Authorization", &auth)
        .json(&json!({
            "format": "json",
            "scope": "all",
            "connection_ids": [restored_id],
            "include_passwords": true
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let re_doc: Value =
        serde_json::from_str(reexport["files"][0]["content"].as_str().unwrap()).unwrap();
    assert_eq!(re_doc["connections"][0]["password"], "sasl-password-123!");
    assert_eq!(
        re_doc["connections"][0]["schema_registry_password"],
        "sr-password-456!"
    );

    // 6. Update action preserves existing cluster name & Keychain secrets while updating color.
    let mut updated_params = row_pw["params"].clone();
    updated_params["color"] = json!("#34c759");
    let imp_upd: Value = http
        .post(format!(
            "{base}/api/v1/workspaces/ws1/connections/import/create"
        ))
        .header("Authorization", &auth)
        .json(&json!({
            "connections": [{
                "action": "update",
                "target_id": restored_id,
                "name": "Renamed Should Be Ignored",
                "kind": "kafka",
                "params": updated_params
            }]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(imp_upd["failed"].as_array().unwrap().len(), 0);
    let upd = &imp_upd["updated_clusters"][0];
    assert_eq!(upd["name"], "Orders Kafka Restored");
    assert_eq!(upd["color"], "#34c759");
    assert_eq!(upd["has_sasl_password"], true);
    assert_eq!(upd["has_sr_password"], true);

    // Silence unused ctx warning while keeping ServerCtx alive for pool/secrets.
    drop(ctx);
}
