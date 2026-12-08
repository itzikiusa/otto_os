//! A real TLS handshake against a live server (C-729). The `postgres-tls`
//! service of dev/dbviewer/docker-compose.yml generates a throwaway CA at start
//! and publishes it to dev/dbviewer/tls/ca.crt. With verification on and that
//! CA the session is encrypted (`pg_stat_ssl`); the same config trusting an
//! unrelated CA is refused. Other engines follow as their TLS code changes.
//!
//! Needs the dev/dbviewer stack; `#[ignore]` + `OTTO_DBV_E2E` like the suites:
//!   OTTO_DBV_E2E=1 cargo test -p otto-dbviewer --test it -- --ignored tls_e2e

use otto_dbviewer::driver::Driver;
use otto_dbviewer::drivers::postgres::PostgresDriver;
use otto_dbviewer::types::{Engine, QueryRequest, ResolvedConfig, TlsConfig, TlsMode};
use serde_json::json;

fn cfg(ca: String) -> ResolvedConfig {
    ResolvedConfig {
        lifecycle: None,
        engine: Engine::Postgres,
        host: "127.0.0.1".into(),
        port: 15433,
        user: Some("otto".into()),
        password: Some("ottopw".into()),
        database: Some("shopdb".into()),
        tls: TlsConfig {
            mode: TlsMode::Required,
            verify: true,
            ca_cert: Some(ca),
            ..Default::default()
        },
        params: json!({}),
    }
}

#[tokio::test]
#[ignore = "requires the dev/dbviewer postgres-tls service (OTTO_DBV_E2E)"]
async fn postgres_verifies_the_server_against_the_configured_ca() {
    if std::env::var("OTTO_DBV_E2E").is_err() {
        return;
    }
    let ca = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../dev/dbviewer/tls/ca.crt"
    ))
    .expect("dev/dbviewer/tls/ca.crt: start the postgres-tls service");
    let ssl = QueryRequest {
        statement: "SELECT ssl FROM pg_stat_ssl WHERE pid = pg_backend_pid()".into(),
        ..Default::default()
    };
    let result = PostgresDriver::default()
        .run(&cfg(ca), &ssl)
        .await
        .expect("TLS with the CA");
    assert_eq!(result.rows[0][0], json!(true));

    let other = rcgen::generate_simple_self_signed(vec!["unrelated.fixture".into()]).unwrap();
    let err = PostgresDriver::default()
        .run(&cfg(other.cert.pem()), &ssl)
        .await
        .expect_err("an unrelated CA must be refused");
    assert!(
        err.to_string().to_lowercase().contains("certificate"),
        "{err}"
    );
}
