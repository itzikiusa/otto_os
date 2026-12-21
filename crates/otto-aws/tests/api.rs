//! Router-level tests for `/aws/*` against a **fake `aws` binary** (a shell
//! script on disk selected via `OTTO_AWS_BIN`). Covers account CRUD, the
//! Keychain split (secret never in the DTO, injected as env), `/test`
//! (ok / login-required), the permission probe (+ cache), S3 listing and the
//! streamed download, and the `kubernetes:Admin` gate on `import-kubeconfig`.
//!
//! The fake logs every invocation (env + argv) to `calls.log` next to itself
//! so tests can assert what the CLI was asked to do.
#![allow(clippy::disallowed_methods)] // integration tests: plain sync fs / secret store is fine

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Extension;
use chrono::Utc;
use http_body_util::BodyExt;
use otto_aws::AwsCtx;
use otto_connections::Spawner;
use otto_core::auth::{AuthUser, BoxFuture};
use otto_core::domain::{Connection, Session, User};
use otto_core::event::Event;
use otto_core::secrets::SecretStore;
use otto_core::{Error, Id, Result};
use otto_state::DbPool;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use tower::ServiceExt;

// ---------------------------------------------------------------------------
// Fake `aws`
// ---------------------------------------------------------------------------

const FAKE_AWS: &str = r#"#!/bin/bash
# Fake aws CLI for otto-aws tests. Logs env+argv, answers by subcommand.
dir="$(cd "$(dirname "$0")" && pwd)"
echo "PROFILE=${AWS_PROFILE-<unset>} REGION=${AWS_REGION-<unset>} AKID=${AWS_ACCESS_KEY_ID-<unset>} SECRET=${AWS_SECRET_ACCESS_KEY-<unset>} TOKEN=${AWS_SESSION_TOKEN-<unset>} ARGS=$*" >> "$dir/calls.log"
dispatch_window() {
  for (( i=0; i<3; i++ )); do
    [ "$(cat "$dir/task-state")" = RUNNING ] || break
    read -r message < "$dir/pending" || break
    tail -n +2 "$dir/pending" > "$dir/rest" && mv "$dir/rest" "$dir/pending"
    echo "$message" | sh -c 'read -r payload && test "$payload" = healthy' || echo "$message" >> "$dir/failed"
  done
}
case "$1 $2" in
  "--version ")
    echo "aws-cli/2.17.0 Python/3.11.9 Darwin/24.0.0 exe/arm64"; exit 0;;
  "sts get-caller-identity")
    if [ "$AWS_PROFILE" = "alias-guard" ] && [ -f "$dir/repointed" ]; then
      echo '{"UserId":"AROAOTHER:live","Account":"987654321098","Arn":"arn:aws:sts::987654321098:assumed-role/Production/live"}'; exit 0
    fi
    if [ "$AWS_PROFILE" = "expired" ]; then
      echo "Error loading SSO Token: Token for https://corp.awsapps.com/start does not exist" >&2; exit 255
    fi
    echo '{"UserId": "AROAEXAMPLE:otto", "Account": "123456789012", "Arn": "arn:aws:sts::123456789012:assumed-role/Dev/otto"}'; exit 0;;
  "s3api list-buckets")
    echo '{"Buckets": [{"Name": "logs-prod", "CreationDate": "2021-03-01T10:00:00+00:00"}, {"Name": "unrelated-private", "CreationDate": "2021-03-01T10:00:00+00:00"}], "Owner": {"ID": "x"}}'; exit 0;;
  "s3api list-objects-v2")
    echo '{"Contents": [{"Key": "logs/app.log", "LastModified": "2024-01-02T00:00:00+00:00", "ETag": "\"abc\"", "Size": 11, "StorageClass": "STANDARD"}], "CommonPrefixes": [{"Prefix": "logs/2024/"}], "IsTruncated": false}'; exit 0;;
  "s3api head-object")
    echo '{"ContentLength": 11, "ContentType": "text/plain", "LastModified": "2024-01-02T00:00:00+00:00", "ETag": "\"abc\"", "Metadata": {}}'; exit 0;;
  "s3api get-object")
    # outfile is the last positional before the appended `--output json`
    for a in "$@"; do [ "$a" = "--output" ] && break; out="$a"; done
    printf 'hello world' > "$out"
    echo '{"ContentType": "text/plain", "ContentLength": 11, "ContentRange": "bytes 0-10/11", "ETag": "\"abc\""}'; exit 0;;
  "s3 cp")
    if [ "$3" = "-" ]; then
      # streamed upload (F9): the body arrives on stdin
      cat > "$dir/upload.$AWS_PROFILE"; exit 0
    fi
    printf 'hello world'; exit 0;;
  "s3api list-multipart-uploads")
    echo "{\"Uploads\": [{\"Key\": \"up/big.bin\", \"UploadId\": \"u-1\", \"Initiated\": \"$(date -u +%Y-%m-%dT%H:%M:%S+00:00)\"}]}"; exit 0;;
  "s3api abort-multipart-upload")
    exit 0;;
  "athena get-work-group")
    echo '{"WorkGroup":{"State":"ENABLED","Configuration":{"BytesScannedCutoffPerQuery":52428800,"EnforceWorkGroupConfiguration":true,"ResultConfiguration":{"OutputLocation":"s3://results"}}}}'; exit 0;;
  "sqs start-message-move-task")
    # Deterministic first dispatch window. Every delivery reaches an actual
    # failing shell consumer and leaves the retry queue with an unacked item.
    echo RUNNING > "$dir/task-state"
    : > "$dir/failed"
    printf 'invalid-%s\n' {1..10} > "$dir/pending"
    dispatch_window
    echo '{"TaskHandle":"task-1"}'; exit 0;;
  "sqs list-message-move-tasks")
    state="$(cat "$dir/task-state")"
    moved="$(wc -l < "$dir/failed")"
    printf '{"Results":[{"TaskHandle":"task-1","SourceArn":"arn:aws:sqs:eu-west-1:123456789012:orders","Status":"%s","ApproximateNumberOfMessagesMoved":%d,"ApproximateNumberOfMessagesToMove":10}]}' "$state" "$moved"; exit 0;;
  "sqs cancel-message-move-task")
    echo CANCELLED > "$dir/task-state"
    dispatch_window
    echo '{"ApproximateNumberOfMessagesMoved":3}'; exit 0;;
  "sts assume-role")
    echo "AccessDenied when calling AssumeRole" >&2; exit 254;;
  "sqs get-queue-attributes")
    if [[ "$4" == */content.fifo ]]; then
      echo '{"Attributes":{"ContentBasedDeduplication":"true"}}'
    else
      echo '{"Attributes":{"ContentBasedDeduplication":"false"}}'
    fi
    exit 0;;
  "sqs send-message")
    cat >/dev/null
    echo '{"MessageId":"accepted"}'; exit 0;;
  "sqs list-queues")
    echo '{"QueueUrls": ["https://sqs.eu-west-1.amazonaws.com/123456789012/orders"]}'; exit 0;;
  "sqs receive-message")
    echo '{"Messages": [{"MessageId": "m-1", "ReceiptHandle": "rh", "Body": "{}", "Attributes": {"ApproximateReceiveCount": "1"}}]}'; exit 0;;
  "configure export-credentials")
    if [ "$AWS_PROFILE" = "nested-role" ]; then
      echo "AccessDenied when calling AssumeRole" >&2; exit 254
    fi
    # The spawn-count tests' profiles export creds (slowly, so a fan-out that
    # does not single-flight would visibly start several exports).
    case "$AWS_PROFILE" in regions-*)
      sleep 0.3
      echo '{"Version": 1, "AccessKeyId": "ASIAEXPORTEDEXAMPLE", "SecretAccessKey": "exportedSecretExample0000000000000000000", "SessionToken": "tok", "Expiration": "2099-01-01T00:00:00Z"}'; exit 0;;
    esac
    echo "fake aws: unhandled: $*" >&2; exit 252;;
  "ec2 describe-regions")
    echo '{"Regions": [{"RegionName": "eu-west-1"}, {"RegionName": "us-east-1"}, {"RegionName": "ap-south-1"}]}'; exit 0;;
  "ec2 describe-instance-attribute")
    if [[ "$AWS_REGION" == "us-east-1" ]]; then
      echo 'AccessDenied for DescribeInstanceAttribute' >&2; exit 254
    fi
    echo '{"DisableApiTermination":{"Value":true}}'; exit 0;;
  "ec2 describe-instance-status")
    echo '{"InstanceStatuses":[{"InstanceStatus":{"Status":"impaired"},"SystemStatus":{"Status":"ok"}}]}'; exit 0;;
  "ec2 describe-instances")
    if [[ "$AWS_PROFILE" == "ec2-detail" || ( "$AWS_PROFILE" == "compare-probes" && "$AWS_REGION" == "us-east-1" ) ]]; then
      echo '{"Reservations":[{"Instances":[{"InstanceId":"i-1234abcd","InstanceType":"t3.micro","State":{"Name":"stopped"}}]}]}'; exit 0
    fi
    case "$AWS_PROFILE" in regions-*)
      echo '{"Reservations": [{"Instances": [{"InstanceId": "i-0abc", "InstanceType": "t3.micro", "State": {"Name": "running"}}]}]}'; exit 0;;
    esac
    echo "An error occurred (UnauthorizedOperation) when calling the DescribeInstances operation: You are not authorized to perform this operation." >&2; exit 254;;
  "athena list-work-groups")
    echo '{"WorkGroups": [{"Name": "primary", "State": "ENABLED"}]}'; exit 0;;
  "eks list-clusters")
    echo '{"clusters": ["prod-eu"]}'; exit 0;;
  "rds describe-db-instances")
    echo '{"DBInstances": [{"DBInstanceIdentifier": "orders-db", "DBInstanceClass": "db.r6g.large", "Engine": "postgres", "EngineVersion": "15.4", "DBInstanceStatus": "available", "AvailabilityZone": "eu-west-1a", "MultiAZ": true, "AllocatedStorage": 100, "Endpoint": {"Address": "orders-db.abc.eu-west-1.rds.amazonaws.com", "Port": 5432}, "InstanceCreateTime": "2024-01-10T08:00:00+00:00", "TagList": [{"Key": "env", "Value": "prod"}]}]}'; exit 0;;
  "cloudwatch get-metric-data")
    # keep a copy of the --metric-data-queries file:// document for assertions
    prev=""; for a in "$@"; do if [ "$prev" = "--metric-data-queries" ]; then cp "${a#file://}" "$dir/queries.json"; fi; prev="$a"; done
    echo '{"MetricDataResults": [{"Id": "messages_sent", "Label": "Sent", "Timestamps": ["2024-06-01T10:00:00+00:00"], "Values": [3.0], "StatusCode": "Complete"}], "Messages": []}'; exit 0;;
  "eks update-kubeconfig")
    # find --kubeconfig <path> and write a stub file there
    prev=""; for a in "$@"; do if [ "$prev" = "--kubeconfig" ]; then echo "apiVersion: v1" > "$a"; fi; prev="$a"; done
    echo "Added new context to $a"; exit 0;;
  *)
    echo "fake aws: unhandled: $*" >&2; exit 252;;
esac
"#;

/// One fake binary per test process (the `OTTO_AWS_BIN` override is
/// process-wide env, so all tests share it).
fn fake_aws_dir() -> &'static PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let dir = std::env::temp_dir().join(format!("otto-aws-fake-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("aws");
        std::fs::write(&bin, FAKE_AWS).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::env::set_var(otto_aws::install::BIN_ENV, &bin);
        dir
    })
}

fn calls_log() -> String {
    std::fs::read_to_string(fake_aws_dir().join("calls.log")).unwrap_or_default()
}

// ---------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------

async fn mem_pool() -> DbPool {
    let pool = SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            SqliteConnectOptions::new()
                .in_memory(true)
                .foreign_keys(true),
        )
        .await
        .expect("in-memory pool");
    otto_state::migrator().run(&pool).await.expect("migrations");
    pool.into()
}

async fn seed_user(pool: &DbPool, name: &str, is_root: bool) -> User {
    let id = otto_core::new_id();
    let now_ts = Utc::now().format("%Y-%m-%dT%H:%M:%S%.6fZ").to_string();
    sqlx::query(
        "INSERT INTO users (id, username, password_hash, display_name, is_root, disabled, created_at)
         VALUES (?, ?, 'hash', ?, ?, 0, ?)",
    )
    .bind(&id)
    .bind(name)
    .bind(name)
    .bind(is_root as i64)
    .bind(&now_ts)
    .execute(pool)
    .await
    .expect("seed user");
    User {
        id,
        username: name.to_string(),
        display_name: name.to_string(),
        is_root,
        disabled: false,
        created_at: Utc::now(),
    }
}

async fn grant(pool: &DbPool, user: &User, feature: &str, cap: &str) {
    sqlx::query("INSERT INTO user_feature_grants (user_id, feature, capability) VALUES (?, ?, ?)")
        .bind(&user.id)
        .bind(feature)
        .bind(cap)
        .execute(pool)
        .await
        .expect("seed grant");
}

async fn allow_account(ctx: &TestCtx, root: &User, user: &User, id: &Id, operation: &str) {
    use otto_core::access::{AccessActor, AccessRule, ResourceKind, RuleEffect, SubjectKind};
    let repo = otto_state::resource_access::ResourceAccessRepo::new(ctx.pool.clone());
    let mut policy = repo.get_policy(ResourceKind::AwsAccount, id).await.unwrap();
    policy.rules.push(AccessRule {
        id: otto_core::new_id(),
        subject_kind: SubjectKind::User,
        subject_id: user.id.clone(),
        effect: RuleEffect::Allow,
        operations: vec![operation.to_string()],
        children: None,
        credential_connection_id: None,
        metadata: None,
        grantable_operations: vec![],
    });
    repo.put_policy(
        &policy,
        policy.revision,
        &AccessActor {
            real_user_id: root.id.clone(),
            effective_user_id: None,
        },
    )
    .await
    .unwrap();
}

#[derive(Default)]
struct MemSecrets(Mutex<HashMap<String, String>>);
impl SecretStore for MemSecrets {
    fn put(&self, k: &str, v: &str) -> Result<()> {
        self.0.lock().unwrap().insert(k.into(), v.into());
        Ok(())
    }
    fn get(&self, k: &str) -> Result<Option<String>> {
        Ok(self.0.lock().unwrap().get(k).cloned())
    }
    fn delete(&self, k: &str) -> Result<()> {
        self.0.lock().unwrap().remove(k);
        Ok(())
    }
}

struct NullSpawner;
impl Spawner for NullSpawner {
    fn spawn_connection<'a>(
        &'a self,
        _ws: &'a Id,
        _user: &'a Id,
        _conn: &'a Connection,
        _spec: otto_pty::CommandSpec,
        _first: Option<String>,
        _title: Option<String>,
    ) -> BoxFuture<'a, Result<Session>> {
        Box::pin(async { Err(Error::Internal("not used in tests".into())) })
    }
}

#[derive(Clone)]
struct TestCtx {
    pool: DbPool,
    secrets: Arc<dyn SecretStore>,
    mem: Arc<MemSecrets>,
    events: tokio::sync::broadcast::Sender<Event>,
    data_dir: PathBuf,
    spawner: Arc<dyn Spawner>,
    /// Native SigV4 calls: off (CLI only) unless a test points them at a mock.
    native: otto_aws::native::Mode,
}

impl TestCtx {
    async fn new() -> Self {
        fake_aws_dir();
        let mem = Arc::new(MemSecrets::default());
        let (events, _rx) = tokio::sync::broadcast::channel(64);
        let data_dir = std::env::temp_dir().join(format!("otto-aws-data-{}", otto_core::new_id()));
        std::fs::create_dir_all(&data_dir).unwrap();
        Self {
            pool: mem_pool().await,
            secrets: mem.clone(),
            mem,
            events,
            data_dir,
            spawner: Arc::new(NullSpawner),
            native: otto_aws::native::Mode::Off,
        }
    }
}

impl AwsCtx for TestCtx {
    fn pool(&self) -> DbPool {
        self.pool.clone()
    }
    fn secrets(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }
    fn events(&self) -> &tokio::sync::broadcast::Sender<Event> {
        &self.events
    }
    fn data_dir(&self) -> &std::path::Path {
        &self.data_dir
    }
    fn spawner(&self) -> &Arc<dyn Spawner> {
        &self.spawner
    }
    fn aws_native(&self) -> otto_aws::native::Mode {
        self.native.clone()
    }
}

async fn call(
    ctx: &TestCtx,
    user: &User,
    method: &str,
    uri: &str,
    body: Option<serde_json::Value>,
) -> (StatusCode, serde_json::Value, axum::http::HeaderMap) {
    let app = otto_aws::api_router(Arc::new(ctx.clone())).layer(Extension(AuthUser(user.clone())));
    let mut req = Request::builder().method(method).uri(uri);
    let body = match body {
        Some(b) => {
            req = req.header("content-type", "application/json");
            Body::from(b.to_string())
        }
        None => Body::empty(),
    };
    let resp = app
        .oneshot(req.body(body).unwrap())
        .await
        .expect("router response");
    let status = resp.status();
    let headers = resp.headers().clone();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    let json = if bytes.is_empty() {
        serde_json::Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or_else(|_| {
            serde_json::Value::String(String::from_utf8_lossy(&bytes).into_owned())
        })
    };
    (status, json, headers)
}

fn profile_req(name: &str, profile: &str) -> serde_json::Value {
    serde_json::json!({ "name": name, "auth_mode": "profile", "profile": profile, "region": "eu-west-1", "environment": "prod", "color": "#f00" })
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[tokio::test]
async fn status_sees_the_fake_binary() {
    let ctx = TestCtx::new().await;
    let root = seed_user(&ctx.pool, "root", true).await;
    // A cold `aws --version` slower than the 150 ms inline budget (a busy runner)
    // answers `null` and finishes in the background; the next status carries it.
    let mut v = serde_json::Value::Null;
    for _ in 0..100 {
        let (st, body, _) = call(&ctx, &root, "GET", "/aws/status", None).await;
        assert_eq!(st, StatusCode::OK);
        v = body;
        if !v["version"].is_null() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert_eq!(v["installed"], true);
    assert_eq!(v["version"], "2.17.0");
    assert_eq!(v["install"]["state"], "idle");
    assert_eq!(v["install"]["tool"], "aws");

    let (st, v, _) = call(&ctx, &root, "GET", "/aws/regions", None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(v["regions"].as_array().unwrap().len() >= 30);
}

#[tokio::test]
async fn profile_account_crud_and_test() {
    let ctx = TestCtx::new().await;
    let root = seed_user(&ctx.pool, "root", true).await;

    let (st, a, _) = call(
        &ctx,
        &root,
        "POST",
        "/aws/accounts",
        Some(profile_req("prod", "prod-sso")),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{a}");
    let id = a["id"].as_str().unwrap().to_string();
    assert_eq!(a["auth_mode"], "profile");
    assert_eq!(a["profile"], "prod-sso");
    assert_eq!(a["environment"], "prod");
    assert_eq!(a["color"], "#f00");
    // Best-effort identity probe ran on create.
    assert_eq!(a["identity"]["account"], "123456789012");
    assert_eq!(a["created_by"], root.id);

    let (st, list, _) = call(&ctx, &root, "GET", "/aws/accounts", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list.as_array().unwrap().len(), 1);

    let (st, upd, _) = call(
        &ctx,
        &root,
        "PATCH",
        &format!("/aws/accounts/{id}"),
        Some(serde_json::json!({ "name": "prod2", "region": "us-west-2" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{upd}");
    assert_eq!(upd["name"], "prod2");
    assert_eq!(upd["region"], "us-west-2");
    assert_eq!(upd["profile"], "prod-sso", "profile kept on partial patch");

    let (st, t, _) = call(
        &ctx,
        &root,
        "POST",
        &format!("/aws/accounts/{id}/test"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(t["ok"], true);
    assert_eq!(t["login_required"], false);
    assert_eq!(
        t["identity"]["arn"],
        "arn:aws:sts::123456789012:assumed-role/Dev/otto"
    );
    // The CLI saw the profile + (patched) region, and `--output json`.
    let log = calls_log();
    assert!(
        log.lines()
            .any(|l| l.contains("PROFILE=prod-sso REGION=us-west-2")
                && l.contains("ARGS=sts get-caller-identity --output json")),
        "{log}"
    );

    let (st, _, _) = call(&ctx, &root, "DELETE", &format!("/aws/accounts/{id}"), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _, _) = call(&ctx, &root, "GET", &format!("/aws/accounts/{id}"), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn access_keys_account_keeps_secret_in_keychain_and_injects_env() {
    let ctx = TestCtx::new().await;
    let root = seed_user(&ctx.pool, "root", true).await;
    let body = serde_json::json!({
        "name": "keys", "auth_mode": "access_keys", "region": "us-east-1",
        "access_key_id": "AKIAIOSFODNN7EXAMPLE",
        "secret_access_key": "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
        "session_token": "FQoGZXIvYXdzTOKEN"
    });
    let (st, a, _) = call(&ctx, &root, "POST", "/aws/accounts", Some(body)).await;
    assert_eq!(st, StatusCode::CREATED, "{a}");
    let id = a["id"].as_str().unwrap().to_string();
    assert_eq!(a["access_key_id"], "AKIAIOSFODNN7EXAMPLE");
    let text = a.to_string();
    assert!(
        !text.contains("wJalrXUtnFEMI"),
        "secret leaked into DTO: {text}"
    );
    assert!(!text.contains("FQoGZXIvYXdzTOKEN"));
    assert!(a.get("secret_ref").is_none());

    // Keychain holds the JSON payload under aws-<id>; the DB row holds only the ref.
    let stored = ctx
        .mem
        .get(&format!("aws-{id}"))
        .unwrap()
        .expect("secret stored");
    let sv: serde_json::Value = serde_json::from_str(&stored).unwrap();
    assert_eq!(
        sv["secret_access_key"],
        "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"
    );
    assert_eq!(sv["session_token"], "FQoGZXIvYXdzTOKEN");
    let row: (Option<String>, String) =
        sqlx::query_as("SELECT secret_ref, params_json FROM aws_accounts WHERE id = ?")
            .bind(&id)
            .fetch_one(&ctx.pool)
            .await
            .unwrap();
    assert_eq!(row.0.as_deref(), Some(format!("aws-{id}").as_str()));
    assert!(!row.1.contains("wJalrXUtnFEMI"));

    // Env injection: keys, token, region — and AWS_PROFILE UNSET (never `""`:
    // CLI v2 reads an empty AWS_PROFILE as a profile named "" and fails every
    // call with `The config profile () could not be found`).
    let log = calls_log();
    assert!(
        log.lines().any(|l| l.contains("PROFILE=<unset> REGION=us-east-1 AKID=AKIAIOSFODNN7EXAMPLE SECRET=wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY TOKEN=FQoGZXIvYXdzTOKEN")),
        "{log}"
    );

    // PATCH without secret fields keeps the stored secret; clearing the token works.
    let (st, _, _) = call(
        &ctx,
        &root,
        "PATCH",
        &format!("/aws/accounts/{id}"),
        Some(serde_json::json!({ "session_token": "" })),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let stored = ctx.mem.get(&format!("aws-{id}")).unwrap().unwrap();
    let sv: serde_json::Value = serde_json::from_str(&stored).unwrap();
    assert_eq!(
        sv["secret_access_key"],
        "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY"
    );
    assert!(sv.get("session_token").is_none());

    // Delete removes the Keychain entry.
    let (st, _, _) = call(&ctx, &root, "DELETE", &format!("/aws/accounts/{id}"), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert!(ctx.mem.get(&format!("aws-{id}")).unwrap().is_none());
}

#[tokio::test]
async fn test_reports_login_required_on_expired_sso_and_login_needs_profile_mode() {
    let ctx = TestCtx::new().await;
    let root = seed_user(&ctx.pool, "root", true).await;
    let (st, a, _) = call(
        &ctx,
        &root,
        "POST",
        "/aws/accounts",
        Some(profile_req("exp", "expired")),
    )
    .await;
    assert_eq!(
        st,
        StatusCode::CREATED,
        "account saves even when the probe fails: {a}"
    );
    assert!(a.get("identity").is_none());
    let id = a["id"].as_str().unwrap();

    let (st, t, _) = call(
        &ctx,
        &root,
        "POST",
        &format!("/aws/accounts/{id}/test"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(t["ok"], false);
    assert_eq!(t["login_required"], true);
    assert!(
        t["message"]
            .as_str()
            .unwrap()
            .starts_with("login required:"),
        "{t}"
    );

    // Access-keys accounts have nothing to `sso login` into → 400.
    let (st, k, _) = call(&ctx, &root, "POST", "/aws/accounts", Some(serde_json::json!({
        "name": "k", "auth_mode": "access_keys", "access_key_id": "AKIAX", "secret_access_key": "s"
    }))).await;
    assert_eq!(st, StatusCode::CREATED);
    let kid = k["id"].as_str().unwrap();
    let (st, e, _) = call(
        &ctx,
        &root,
        "POST",
        &format!("/aws/accounts/{kid}/login"),
        Some(serde_json::json!({ "workspace_id": "ws" })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{e}");
}

#[tokio::test]
async fn validation_errors_are_400() {
    let ctx = TestCtx::new().await;
    let root = seed_user(&ctx.pool, "root", true).await;
    let cases = [
        serde_json::json!({ "name": "x", "auth_mode": "profile" }),
        serde_json::json!({ "name": "x", "auth_mode": "access_keys", "access_key_id": "AKIAX" }),
        serde_json::json!({ "auth_mode": "profile", "profile": "p" }),
        serde_json::json!({ "name": "x", "profile": "p" }),
    ];
    for c in cases {
        let (st, e, _) = call(&ctx, &root, "POST", "/aws/accounts", Some(c.clone())).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{c} → {e}");
        assert_eq!(e["code"], "invalid");
    }
    let (st, _, _) = call(&ctx, &root, "GET", "/aws/accounts/nope", None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn permissions_probe_classifies_and_caches() {
    let ctx = TestCtx::new().await;
    let root = seed_user(&ctx.pool, "root", true).await;
    let (_, a, _) = call(
        &ctx,
        &root,
        "POST",
        "/aws/accounts",
        Some(profile_req("perm", "perm-profile")),
    )
    .await;
    let id = a["id"].as_str().unwrap();

    let (st, p, _) = call(
        &ctx,
        &root,
        "GET",
        &format!("/aws/accounts/{id}/permissions"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{p}");
    assert_eq!(p["services"]["s3"], "allowed");
    assert_eq!(p["services"]["sqs"], "allowed");
    assert_eq!(p["services"]["ec2"], "denied");
    assert_eq!(p["services"]["athena"], "allowed");
    assert_eq!(p["services"]["eks"], "allowed");
    assert_eq!(p["services"]["rds"], "allowed");
    assert_eq!(p["login_required"], false);
    assert_eq!(p["identity"]["account"], "123456789012");
    let probes_before = calls_log()
        .lines()
        .filter(|l| l.contains("PROFILE=perm-profile") && l.contains("ARGS=s3api list-buckets"))
        .count();
    assert_eq!(probes_before, 1);

    // Second call within the TTL is served from permissions_json.
    let (st, p2, _) = call(
        &ctx,
        &root,
        "GET",
        &format!("/aws/accounts/{id}/permissions"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(p2["checked_at"], p["checked_at"]);
    let probes_after = calls_log()
        .lines()
        .filter(|l| l.contains("PROFILE=perm-profile") && l.contains("ARGS=s3api list-buckets"))
        .count();
    assert_eq!(probes_after, 1, "cached");

    // ?refresh=true re-probes.
    let (st, _, _) = call(
        &ctx,
        &root,
        "GET",
        &format!("/aws/accounts/{id}/permissions?refresh=true"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let probes_refresh = calls_log()
        .lines()
        .filter(|l| l.contains("PROFILE=perm-profile") && l.contains("ARGS=s3api list-buckets"))
        .count();
    assert_eq!(probes_refresh, 2);

    // The account DTO now carries the cached permissions.
    let (_, a2, _) = call(&ctx, &root, "GET", &format!("/aws/accounts/{id}"), None).await;
    assert_eq!(a2["permissions"]["services"]["ec2"], "denied");
}

#[tokio::test]
async fn s3_list_and_streamed_download() {
    let ctx = TestCtx::new().await;
    let root = seed_user(&ctx.pool, "root", true).await;
    let (_, a, _) = call(
        &ctx,
        &root,
        "POST",
        "/aws/accounts",
        Some(profile_req("s3", "s3-profile")),
    )
    .await;
    let id = a["id"].as_str().unwrap();

    let (st, b, _) = call(
        &ctx,
        &root,
        "GET",
        &format!("/aws/accounts/{id}/s3/buckets"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    assert_eq!(b["buckets"][0]["name"], "logs-prod");

    let (st, o, _) = call(
        &ctx,
        &root,
        "GET",
        &format!(
            "/aws/accounts/{id}/s3/buckets/logs-prod/objects?prefix=logs/&region=ap-southeast-2"
        ),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{o}");
    assert_eq!(o["prefixes"][0], "logs/2024/");
    assert_eq!(o["objects"][0]["key"], "logs/app.log");
    assert_eq!(o["is_truncated"], false);
    // Region override reached the CLI env.
    assert!(calls_log()
        .lines()
        .any(|l| l.contains("PROFILE=s3-profile REGION=ap-southeast-2")
            && l.contains("list-objects-v2")));

    let (st, body, h) = call(
        &ctx,
        &root,
        "GET",
        &format!("/aws/accounts/{id}/s3/buckets/logs-prod/download?key=logs/app.log"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    assert_eq!(body, serde_json::Value::String("hello world".into()));
    assert_eq!(
        h.get("content-disposition").unwrap(),
        "attachment; filename=\"app.log\""
    );
    assert_eq!(h.get("content-type").unwrap(), "text/plain");
    assert_eq!(h.get("content-length").unwrap(), "11");

    // Bad bucket names are rejected before any CLI call.
    let (st, _, _) = call(
        &ctx,
        &root,
        "GET",
        &format!("/aws/accounts/{id}/s3/buckets/Bad_Bucket/objects"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn import_kubeconfig_requires_root_and_creates_cluster_row() {
    let ctx = TestCtx::new().await;
    let root = seed_user(&ctx.pool, "root", true).await;
    let (_, a, _) = call(
        &ctx,
        &root,
        "POST",
        "/aws/accounts",
        Some(profile_req("eks", "eks-profile")),
    )
    .await;
    let id = a["id"].as_str().unwrap().to_string();

    // A user with aws_eks:Edit but no kubernetes grant is refused in-handler.
    let editor = seed_user(&ctx.pool, "editor", false).await;
    grant(&ctx.pool, &editor, "aws", "view").await;
    grant(&ctx.pool, &editor, "aws_eks", "edit").await;
    allow_account(&ctx, &root, &editor, &id, "discover").await;
    allow_account(&ctx, &root, &editor, &id, "eks_import").await;
    let uri = format!("/aws/accounts/{id}/eks/clusters/prod-eu/import-kubeconfig");
    let (st, e, _) = call(&ctx, &editor, "POST", &uri, Some(serde_json::json!({}))).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{e}");

    // Even delegated page Admin cannot attach a native alias. Root can import
    // an EKS cluster, with a private kubeconfig linked to this account.
    grant(&ctx.pool, &editor, "kubernetes", "admin").await;
    let (st, _, _) = call(&ctx, &editor, "POST", &uri, Some(serde_json::json!({}))).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, c, _) = call(&ctx, &root, "POST", &uri, Some(serde_json::json!({ "cluster_name_override": "prod-eu-otto", "default_namespace": "apps" }))).await;
    assert_eq!(st, StatusCode::CREATED, "{c}");
    assert_eq!(c["source"], "eks");
    assert_eq!(c["name"], "prod-eu-otto");
    assert_eq!(c["context_name"], "prod-eu-otto");
    assert_eq!(c["default_namespace"], "apps");
    assert_eq!(c["aws_account_id"], id);
    assert_eq!(c["environment"], "prod");
    let path = PathBuf::from(c["kubeconfig_path"].as_str().unwrap());
    assert!(path.starts_with(ctx.data_dir.join("kube")));
    assert!(path.is_file());
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let row: (String, String, Option<String>, String) = sqlx::query_as(
        "SELECT source, context_name, aws_account_id, params_json FROM k8s_clusters WHERE id = ?",
    )
    .bind(c["id"].as_str().unwrap())
    .fetch_one(&ctx.pool)
    .await
    .unwrap();
    assert_eq!(row.0, "eks");
    assert_eq!(row.1, "prod-eu-otto");
    assert_eq!(row.2.as_deref(), Some(id.as_str()));
    assert!(row.3.contains("\"eks_cluster\":\"prod-eu\""));
    assert!(calls_log().lines().any(|l| {
        l.contains("ARGS=eks update-kubeconfig --name prod-eu --kubeconfig")
            && l.contains("--alias prod-eu-otto")
    }));

    // Audit row written.
    let n: (i64,) =
        sqlx::query_as("SELECT COUNT(*) FROM audit_log WHERE action = 'aws.eks.import_kubeconfig'")
            .fetch_one(&ctx.pool)
            .await
            .unwrap();
    assert_eq!(n.0, 1);
}

#[tokio::test]
async fn rds_list_and_describe_are_read_only() {
    let ctx = TestCtx::new().await;
    let root = seed_user(&ctx.pool, "root", true).await;
    let (_, a, _) = call(
        &ctx,
        &root,
        "POST",
        "/aws/accounts",
        Some(profile_req("rds", "rds-profile")),
    )
    .await;
    let id = a["id"].as_str().unwrap();

    let (st, b, _) = call(
        &ctx,
        &root,
        "GET",
        &format!("/aws/accounts/{id}/rds/instances?region=us-east-1"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    assert_eq!(b["instances"][0]["identifier"], "orders-db");
    assert_eq!(b["instances"][0]["engine"], "postgres");
    assert_eq!(b["instances"][0]["port"], 5432);
    assert_eq!(b["instances"][0]["multi_az"], true);
    assert_eq!(b["instances"][0]["tags"]["env"], "prod");
    assert!(calls_log()
        .lines()
        .any(|l| l.contains("PROFILE=rds-profile REGION=us-east-1")
            && l.contains("ARGS=rds describe-db-instances")));

    let (st, d, _) = call(
        &ctx,
        &root,
        "GET",
        &format!("/aws/accounts/{id}/rds/instances/orders-db"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{d}");
    assert_eq!(d["identifier"], "orders-db");
    assert_eq!(d["raw"]["DBInstanceClass"], "db.r6g.large");

    // Bad identifiers never reach the CLI.
    let (st, _, _) = call(
        &ctx,
        &root,
        "GET",
        &format!("/aws/accounts/{id}/rds/instances/bad_name"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn cloudwatch_metrics_single_call_cached_and_service_gated() {
    otto_aws::metrics::cache_clear();
    let ctx = TestCtx::new().await;
    let root = seed_user(&ctx.pool, "root", true).await;
    let (_, a, _) = call(
        &ctx,
        &root,
        "POST",
        "/aws/accounts",
        Some(profile_req("cw", "cw-profile")),
    )
    .await;
    let id = a["id"].as_str().unwrap();

    let uri = format!(
        "/aws/accounts/{id}/metrics?namespace=AWS/SQS&dim_name=QueueName&dim_value=orders.fifo&range=6h"
    );
    let (st, m, _) = call(&ctx, &root, "GET", &uri, None).await;
    assert_eq!(st, StatusCode::OK, "{m}");
    assert_eq!(m["namespace"], "AWS/SQS");
    assert_eq!(m["dim_name"], "QueueName");
    assert_eq!(m["dim_value"], "orders.fifo");
    assert_eq!(m["range"], "6h");
    assert_eq!(m["period_seconds"], 300);
    let series = m["series"].as_array().unwrap();
    assert_eq!(series.len(), otto_aws::metrics::SQS_CATALOG.len());
    let sent = series.iter().find(|s| s["id"] == "messages_sent").unwrap();
    assert_eq!(sent["metric"], "NumberOfMessagesSent");
    assert_eq!(sent["unit"], "count");
    // The fake returns one (off-window) point of 3.0: kept, so current = 3.
    assert_eq!(sent["current"], 3.0);
    // A metric the fake never returned still comes back, empty.
    let delayed = series
        .iter()
        .find(|s| s["id"] == "messages_delayed")
        .unwrap();
    assert!(delayed["current"].is_null());
    assert!(delayed["points"]
        .as_array()
        .unwrap()
        .iter()
        .all(|p| p["v"].is_null()));

    // Exactly one get-metric-data call, with the whole catalog in ONE
    // file:// document keyed on the queue name.
    let cw_calls = || {
        calls_log()
            .lines()
            .filter(|l| {
                l.contains("PROFILE=cw-profile") && l.contains("ARGS=cloudwatch get-metric-data")
            })
            .count()
    };
    assert_eq!(cw_calls(), 1);
    let line = calls_log()
        .lines()
        .find(|l| l.contains("ARGS=cloudwatch get-metric-data"))
        .unwrap()
        .to_string();
    assert!(line.contains("--metric-data-queries file://"), "{line}");
    assert!(
        line.contains("--start-time ") && line.contains("--end-time "),
        "{line}"
    );
    assert!(line.contains("--scan-by TimestampAscending"), "{line}");
    let queries: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fake_aws_dir().join("queries.json")).unwrap(),
    )
    .unwrap();
    let arr = queries.as_array().unwrap();
    assert_eq!(arr.len(), otto_aws::metrics::SQS_CATALOG.len());
    assert_eq!(arr[0]["MetricStat"]["Metric"]["Namespace"], "AWS/SQS");
    assert_eq!(
        arr[0]["MetricStat"]["Metric"]["Dimensions"][0]["Name"],
        "QueueName"
    );
    assert_eq!(
        arr[0]["MetricStat"]["Metric"]["Dimensions"][0]["Value"],
        "orders.fifo"
    );
    assert_eq!(arr[0]["MetricStat"]["Period"], 300);
    // The scratch document was removed after the call.
    let tmp = ctx.data_dir.join("tmp");
    let leftovers = std::fs::read_dir(&tmp)
        .map(|d| d.filter_map(|e| e.ok()).count())
        .unwrap_or(0);
    assert_eq!(leftovers, 0, "tmp queries file must be cleaned up");

    // Second identical request within 30 s is served from the cache.
    let (st, m2, _) = call(&ctx, &root, "GET", &uri, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(m2["start"], m["start"]);
    assert_eq!(cw_calls(), 1, "cached");

    // Validation happens before any CLI call.
    for bad in [
        format!("/aws/accounts/{id}/metrics?namespace=AWS/Lambda&dim_value=fn"),
        format!("/aws/accounts/{id}/metrics?namespace=AWS/SQS&dim_value=orders&range=2h"),
        format!(
            "/aws/accounts/{id}/metrics?namespace=AWS/SQS&dim_name=InstanceId&dim_value=orders"
        ),
        format!("/aws/accounts/{id}/metrics?namespace=AWS/EC2&dim_value=i-1%20--debug"),
    ] {
        let (st, e, _) = call(&ctx, &root, "GET", &bad, None).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}: {e}");
    }
    assert_eq!(cw_calls(), 1);

    // A viewer with `aws:view` but no `aws_ec2` grant is refused for EC2
    // metrics in-handler; the same user with `aws_sqs:view` gets SQS metrics.
    let viewer = seed_user(&ctx.pool, "viewer", false).await;
    grant(&ctx.pool, &viewer, "aws", "view").await;
    grant(&ctx.pool, &viewer, "aws_sqs", "view").await;
    allow_account(&ctx, &root, &viewer, &id.to_string(), "discover").await;
    allow_account(&ctx, &root, &viewer, &id.to_string(), "metrics").await;
    let (st, e, _) = call(
        &ctx,
        &viewer,
        "GET",
        &format!("/aws/accounts/{id}/metrics?namespace=AWS/EC2&dim_value=i-0abc123456789def0"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{e}");
    assert!(
        e["message"].as_str().unwrap().contains("aws_ec2:View"),
        "{e}"
    );
    let (st, _, _) = call(&ctx, &viewer, "GET", &uri, None).await;
    assert_eq!(st, StatusCode::OK);
}

/// A peek is a `receive-message`: it never hides messages (visibility timeout
/// pinned to 0 whatever the body asks) but bumps their receive count, so it is
/// gated on its own `sqs_receive` operation (S6-12) — `sqs_send` (publishing)
/// is neither needed nor sufficient. The account here is Enforced, so the
/// per-resource grant decides: a global-View user granted `sqs_receive`
/// peeks (S6-303 — the handler used to add a global `aws_sqs:Edit` check the
/// guard deliberately lowers for Enforced accounts). Legacy accounts get Edit
/// from the policy table (`policy_decisions.txt`).
#[tokio::test]
async fn sqs_peek_needs_receive_grant_and_pins_visibility_timeout_to_zero() {
    let ctx = TestCtx::new().await;
    let root = seed_user(&ctx.pool, "root", true).await;
    let (_, a, _) = call(
        &ctx,
        &root,
        "POST",
        "/aws/accounts",
        Some(profile_req("sqs", "sqs-peek-profile")),
    )
    .await;
    let id = a["id"].as_str().unwrap().to_string();
    let uri = format!("/aws/accounts/{id}/sqs/queues/peek");
    let body = serde_json::json!({
        "url": "https://sqs.eu-west-1.amazonaws.com/123456789012/orders",
        "max": 5,
        "visibility_timeout": 43200
    });

    // `sqs_send` does not stand in for `sqs_receive`, even at Edit tier.
    let sender = seed_user(&ctx.pool, "sqs-sender", false).await;
    grant(&ctx.pool, &sender, "aws", "view").await;
    grant(&ctx.pool, &sender, "aws_sqs", "edit").await;
    allow_account(&ctx, &root, &sender, &id, "discover").await;
    allow_account(&ctx, &root, &sender, &id, "sqs_view").await;
    allow_account(&ctx, &root, &sender, &id, "sqs_send").await;
    let (st, e, _) = call(&ctx, &sender, "POST", &uri, Some(body.clone())).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{e}");
    assert!(
        !calls_log()
            .lines()
            .any(|l| l.contains("PROFILE=sqs-peek-profile") && l.contains("receive-message")),
        "a refused peek must not reach the CLI"
    );

    // Global View + the account's `sqs_receive` grant peeks — no publish
    // right and no global Edit needed on an Enforced account.
    let viewer = seed_user(&ctx.pool, "sqs-viewer", false).await;
    grant(&ctx.pool, &viewer, "aws", "view").await;
    grant(&ctx.pool, &viewer, "aws_sqs", "view").await;
    allow_account(&ctx, &root, &viewer, &id, "discover").await;
    allow_account(&ctx, &root, &viewer, &id, "sqs_view").await;
    allow_account(&ctx, &root, &viewer, &id, "sqs_receive").await;
    let (st, r, _) = call(&ctx, &viewer, "POST", &uri, Some(body)).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r["messages"][0]["message_id"], "m-1");
    let line = calls_log()
        .lines()
        .rfind(|l| l.contains("PROFILE=sqs-peek-profile") && l.contains("receive-message"))
        .expect("peek spawned receive-message")
        .to_string();
    assert!(line.contains("--visibility-timeout 0 "), "{line}");
    assert!(!line.contains("43200"), "{line}");
}

#[tokio::test]
async fn new_accounts_are_private_and_guessed_bucket_reads_are_denied() {
    let ctx = TestCtx::new().await;
    let owner = seed_user(&ctx.pool, "owner", true).await;
    let outsider = seed_user(&ctx.pool, "outsider", false).await;
    let (st, account, _) = call(
        &ctx,
        &owner,
        "POST",
        "/aws/accounts",
        Some(profile_req("private", "dev")),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    let id = account["id"].as_str().unwrap();
    let (st, list, _) = call(&ctx, &outsider, "GET", "/aws/accounts", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(list, serde_json::json!([]), "ungranted account leaked");
    for suffix in [
        "",
        "/s3/buckets/logs-prod/preview?key=logs/app.log",
        "/s3/buckets/logs-prod/objects",
    ] {
        let (st, _, _) = call(
            &ctx,
            &outsider,
            "GET",
            &format!("/aws/accounts/{id}{suffix}"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{suffix}");
    }
}

#[tokio::test]
async fn bucket_allow_and_read_deny_override_account_administrator() {
    use otto_core::access::{AccessActor, AccessRule, ResourceKind, RuleEffect, SubjectKind};
    let ctx = TestCtx::new().await;
    let owner = seed_user(&ctx.pool, "root", true).await;
    let user = seed_user(&ctx.pool, "limited-admin", false).await;
    grant(&ctx.pool, &user, "aws", "admin").await;
    let (_, account, _) = call(
        &ctx,
        &owner,
        "POST",
        "/aws/accounts",
        Some(profile_req("private", "dev")),
    )
    .await;
    let id = account["id"].as_str().unwrap().to_string();
    let repo = otto_state::resource_access::ResourceAccessRepo::new(ctx.pool.clone());
    let mut policy = repo
        .get_policy(ResourceKind::AwsAccount, &id)
        .await
        .unwrap();
    for (effect, operations, children) in [
        (RuleEffect::Allow, vec!["discover"], None),
        (
            RuleEffect::Allow,
            vec!["s3_list", "s3_read"],
            Some(vec!["bucket:logs-prod"]),
        ),
        (
            RuleEffect::Deny,
            vec!["s3_read"],
            Some(vec!["bucket:logs-prod"]),
        ),
    ] {
        policy.rules.push(AccessRule {
            id: otto_core::new_id(),
            subject_kind: SubjectKind::User,
            subject_id: user.id.clone(),
            effect,
            operations: operations.into_iter().map(str::to_string).collect(),
            children: children.map(|c| c.into_iter().map(str::to_string).collect()),
            credential_connection_id: None,
            metadata: None,
            grantable_operations: vec![],
        });
    }
    let actor = AccessActor {
        real_user_id: owner.id,
        effective_user_id: None,
    };
    repo.put_policy(&policy, policy.revision, &actor)
        .await
        .unwrap();
    let (st, buckets, _) = call(
        &ctx,
        &user,
        "GET",
        &format!("/aws/accounts/{id}/s3/buckets"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(buckets["buckets"][0]["name"], "logs-prod");
    assert_eq!(buckets["buckets"].as_array().unwrap().len(), 1);
    let (st, _, _) = call(
        &ctx,
        &user,
        "GET",
        &format!("/aws/accounts/{id}/s3/buckets/logs-prod/objects"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    for suffix in [
        "/s3/buckets/other/objects",
        "/s3/buckets/logs-prod/download?key=logs/app.log",
        "/s3/buckets/logs-prod/preview?key=logs/app.log",
        "/metrics?namespace=AWS/EC2&dim_name=InstanceId&dim_value=i-123",
    ] {
        let (st, _, _) = call(
            &ctx,
            &user,
            "GET",
            &format!("/aws/accounts/{id}{suffix}"),
            None,
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN, "{suffix}");
    }
}

#[tokio::test]
async fn delegated_aws_admin_cannot_attach_or_repoint_ambient_credentials() {
    let ctx = TestCtx::new().await;
    let root = seed_user(&ctx.pool, "root", true).await;
    let user = seed_user(&ctx.pool, "delegated", false).await;
    grant(&ctx.pool, &user, "aws", "admin").await;
    let (_, account, _) = call(
        &ctx,
        &root,
        "POST",
        "/aws/accounts",
        Some(profile_req("visible", "dev")),
    )
    .await;
    let id = account["id"].as_str().unwrap().to_string();
    allow_account(&ctx, &root, &user, &id, "discover").await;
    allow_account(&ctx, &root, &user, &id, "configure").await;
    for patch in [
        serde_json::json!({"profile":"hidden-admin"}),
        serde_json::json!({"role_arn":"arn:aws:iam::123456789012:role/Hidden"}),
        serde_json::json!({"endpoint_url":"https://hidden.example"}),
        serde_json::json!({"auth_mode":"access_keys", "access_key_id":"x", "secret_access_key":"y"}),
    ] {
        let (st, _, _) = call(
            &ctx,
            &user,
            "PATCH",
            &format!("/aws/accounts/{id}"),
            Some(patch),
        )
        .await;
        assert_eq!(st, StatusCode::FORBIDDEN);
    }
    let (st, _, _) = call(
        &ctx,
        &user,
        "POST",
        "/aws/accounts",
        Some(profile_req("alias", "hidden-admin")),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, updated, _) = call(
        &ctx,
        &user,
        "PATCH",
        &format!("/aws/accounts/{id}"),
        Some(profile_req("renamed", "dev")),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{updated}");
    assert_eq!(updated["name"], "renamed");
}

#[tokio::test]
async fn aws_parent_page_is_required_and_discovery_redacts_configuration() {
    let ctx = TestCtx::new().await;
    let root = seed_user(&ctx.pool, "root", true).await;
    let user = seed_user(&ctx.pool, "reader", false).await;
    grant(&ctx.pool, &user, "aws_s3", "view").await;
    let (_, account, _) = call(
        &ctx,
        &root,
        "POST",
        "/aws/accounts",
        Some(profile_req("visible", "dev")),
    )
    .await;
    let id = account["id"].as_str().unwrap().to_string();
    for operation in ["discover", "s3_list", "s3_read"] {
        allow_account(&ctx, &root, &user, &id, operation).await;
    }
    let (st, _, _) = call(
        &ctx,
        &user,
        "GET",
        &format!("/aws/accounts/{id}/s3/buckets/logs-prod/objects"),
        None,
    )
    .await;
    assert_eq!(
        st,
        StatusCode::NOT_FOUND,
        "no parent page must hide the resource"
    );
    grant(&ctx.pool, &user, "aws", "view").await;
    let (st, account, _) = call(&ctx, &user, "GET", &format!("/aws/accounts/{id}"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(account["profile"].is_null());
    assert!(account["identity"].is_null());
    assert!(account["permissions"].is_null());
    let (_, list, _) = call(&ctx, &user, "GET", "/aws/accounts", None).await;
    assert!(list[0]["profile"].is_null());
    let (st, probe, _) = call(
        &ctx,
        &user,
        "POST",
        &format!("/aws/accounts/{id}/test"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    assert!(probe["identity"].is_null());
    assert_eq!(probe["message"], "Connection succeeded");
}

/// F14: spawn counts per action. A cold all-regions EC2 list costs one
/// `describe-regions` and one `describe-instances` per region; repeating it
/// within the 20 s all-regions TTL spawns nothing; and with expired exported
/// creds the concurrent region calls run ONE `export-credentials` between
/// them (single-flight), not one each.
#[tokio::test]
async fn all_regions_spawn_counts_cold_and_cached() {
    let ctx = TestCtx::new().await;
    let root = seed_user(&ctx.pool, "root", true).await;
    let (st, a, _) = call(
        &ctx,
        &root,
        "POST",
        "/aws/accounts",
        Some(profile_req("regions", "regions-spawn")),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{a}");
    let id = a["id"].as_str().unwrap().to_string();
    let count = |op: &str| {
        calls_log()
            .lines()
            .filter(|l| l.contains("PROFILE=regions-spawn ") && l.contains(op))
            .count()
    };
    let exports_after_create = count("ARGS=configure export-credentials");
    let uri = format!("/aws/accounts/{id}/ec2/instances?region=all");
    let (st, v, _) = call(&ctx, &root, "GET", &uri, None).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["instances"].as_array().map(Vec::len), Some(3), "{v}");
    assert_eq!(count("ARGS=ec2 describe-regions"), 1);
    assert_eq!(
        count("ARGS=ec2 describe-instances"),
        3,
        "one list per region"
    );
    assert!(
        count("ARGS=configure export-credentials") <= exports_after_create + 1,
        "creds exported at most once"
    );
    // Exported creds reach the region calls.
    assert!(calls_log()
        .lines()
        .any(|l| l.contains("PROFILE=regions-spawn ")
            && l.contains("AKID=ASIAEXPORTEDEXAMPLE")
            && l.contains("ARGS=ec2 describe-instances")));

    // Within the TTL: zero new children.
    let before = calls_log().lines().count();
    let (st, v2, _) = call(&ctx, &root, "GET", &uri, None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v2, v);
    let new_for_profile = calls_log()
        .lines()
        .skip(before)
        .filter(|l| l.contains("PROFILE=regions-spawn "))
        .count();
    assert_eq!(new_for_profile, 0, "cached all-regions answer");

    // Expired creds + a new filter (a different cached view): the three
    // region calls start together and share ONE export; the region list is
    // still cached.
    otto_aws::creds::evict(&id);
    let exports_before = count("ARGS=configure export-credentials");
    let (st, _, _) = call(&ctx, &root, "GET", &format!("{uri}&state=running"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        count("ARGS=configure export-credentials"),
        exports_before + 1,
        "single-flight export across concurrent region calls"
    );
    assert_eq!(count("ARGS=ec2 describe-regions"), 1);
    assert_eq!(count("ARGS=ec2 describe-instances"), 6);
}

/// F14: the runner exposes its live counters (children running / spawned).
#[tokio::test]
async fn cli_stats_count_spawns() {
    let ctx = TestCtx::new().await;
    let root = seed_user(&ctx.pool, "root", true).await;
    let before = otto_aws::cli::stats().spawned_total;
    let (_, a, _) = call(
        &ctx,
        &root,
        "POST",
        "/aws/accounts",
        Some(profile_req("stats", "stats-profile")),
    )
    .await;
    let id = a["id"].as_str().unwrap();
    let (st, _, _) = call(
        &ctx,
        &root,
        "POST",
        &format!("/aws/accounts/{id}/test"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    let s = otto_aws::cli::stats();
    // export-credentials (unhandled ⇒ fallback) + get-caller-identity.
    assert!(s.spawned_total >= before + 2, "{s:?}");
    assert!(s.running <= s.max_concurrent);
}

/// F10/F14: a text-looking key previews with ONE CLI spawn (ranged get-object;
/// its JSON supplies type + size) — no head-object round trip.
#[tokio::test]
async fn s3_text_preview_is_a_single_spawn() {
    let ctx = TestCtx::new().await;
    let root = seed_user(&ctx.pool, "root", true).await;
    let (_, a, _) = call(
        &ctx,
        &root,
        "POST",
        "/aws/accounts",
        Some(profile_req("preview", "preview-profile")),
    )
    .await;
    let id = a["id"].as_str().unwrap();
    let (st, p, _) = call(
        &ctx,
        &root,
        "GET",
        &format!("/aws/accounts/{id}/s3/buckets/logs-prod/preview?key=logs/app.log"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{p}");
    assert_eq!(p["text"], "hello world");
    assert_eq!(p["size"], 11);
    assert_eq!(p["truncated"], false);
    let log = calls_log();
    let mine = |op: &str| {
        log.lines()
            .filter(|l| l.contains("PROFILE=preview-profile ") && l.contains(op))
            .count()
    };
    assert_eq!(mine("ARGS=s3api get-object"), 1);
    assert_eq!(mine("ARGS=s3api head-object"), 0, "no head for a texty key");
}

/// Raw-body PUT for the upload tests (`len` = the Content-Length header).
async fn put_raw(
    ctx: &TestCtx,
    user: &User,
    uri: &str,
    body: Body,
    len: Option<u64>,
) -> (StatusCode, serde_json::Value) {
    let app = otto_aws::api_router(Arc::new(ctx.clone())).layer(Extension(AuthUser(user.clone())));
    let mut req = Request::builder()
        .method("PUT")
        .uri(uri)
        .header("content-type", "text/plain");
    if let Some(len) = len {
        req = req.header("content-length", len.to_string());
    }
    let resp = app.oneshot(req.body(body).unwrap()).await.unwrap();
    let status = resp.status();
    let bytes = resp.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null),
    )
}

/// F9/N2: a body with a Content-Length streams into `s3 cp -` (no spool file),
/// and a body cut short kills the child before EOF and aborts the multipart
/// upload it opened.
#[tokio::test]
async fn s3_upload_streams_and_aborts_an_interrupted_multipart_upload() {
    let ctx = TestCtx::new().await;
    let root = seed_user(&ctx.pool, "root", true).await;
    let mut ids = Vec::new();
    for profile in ["upload-ok", "upload-cut"] {
        let (_, a, _) = call(
            &ctx,
            &root,
            "POST",
            "/aws/accounts",
            Some(profile_req(profile, profile)),
        )
        .await;
        ids.push(a["id"].as_str().unwrap().to_string());
    }
    // Complete body → streamed, nothing spooled under <data_dir>/tmp. A
    // person's upload (the UI): an overwrite on this prod account pays no HEAD.
    let payload = "x".repeat(200_000);
    let (st, r) = as_person(put_raw(
        &ctx,
        &root,
        &format!(
            "/aws/accounts/{}/s3/buckets/logs-prod/object?key=up/small.txt&overwrite=true",
            ids[0]
        ),
        Body::from(payload.clone()),
        Some(payload.len() as u64),
    ))
    .await;
    assert_eq!(st, StatusCode::CREATED, "{r}");
    assert_eq!(r["size"], 200_000);
    let got = std::fs::read(fake_aws_dir().join("upload.upload-ok")).unwrap();
    assert_eq!(
        got.len(),
        200_000,
        "the whole body reached the child's stdin"
    );
    let tmp = ctx.data_dir.join("tmp");
    let spooled = std::fs::read_dir(&tmp).map(|d| d.count()).unwrap_or(0);
    assert_eq!(spooled, 0, "a streamed upload writes no temp copy");
    assert!(calls_log().lines().any(|l| l.contains("PROFILE=upload-ok ")
        && l.contains(
            "ARGS=s3 cp - s3://logs-prod/up/small.txt --no-progress --expected-size 200000"
        )));

    // Body errors half-way (client disconnect) → 4xx, child killed, abort issued.
    let chunks: Vec<std::result::Result<bytes::Bytes, std::io::Error>> = vec![
        Ok(bytes::Bytes::from(vec![b'y'; 64 * 1024])),
        Err(std::io::Error::new(
            std::io::ErrorKind::ConnectionReset,
            "client went away",
        )),
    ];
    let (st, r) = as_person(put_raw(
        &ctx,
        &root,
        &format!(
            "/aws/accounts/{}/s3/buckets/logs-prod/object?key=up/big.bin&overwrite=true",
            ids[1]
        ),
        Body::from_stream(futures_util::stream::iter(chunks)),
        Some(10 * 1024 * 1024),
    ))
    .await;
    assert!(st.is_client_error(), "{st} {r}");
    // The abort runs detached after the child is reaped; give it a moment.
    let mut aborted = false;
    for _ in 0..100 {
        if calls_log().lines().any(|l| {
            l.contains("PROFILE=upload-cut ")
                && l.contains("ARGS=s3api abort-multipart-upload --bucket logs-prod --key up/big.bin --upload-id u-1")
        }) {
            aborted = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        aborted,
        "interrupted upload was not aborted:\n{}",
        calls_log()
    );
    assert!(
        !calls_log()
            .lines()
            .any(
                |l| (l.contains("PROFILE=upload-ok ") || l.contains("PROFILE=upload-cut "))
                    && l.contains("ARGS=s3api head-object")
            ),
        "a person's overwrite must not HEAD the key:\n{}",
        calls_log()
    );
}

/// The request's credential: a person signed in to Otto (the UI).
fn as_person<F: std::future::Future>(fut: F) -> impl std::future::Future<Output = F::Output> {
    otto_core::auth::with_request_credential(otto_core::auth::RequestCredential::default(), fut)
}

/// F7: an agent's `overwrite=true` over an EXISTING key on a production
/// account is refused before anything is uploaded; the fake's head-object
/// always answers "exists". Without `overwrite` it is the usual 409.
#[tokio::test]
async fn s3_upload_an_agent_cannot_replace_a_prod_object() {
    let ctx = TestCtx::new().await;
    let root = seed_user(&ctx.pool, "root", true).await;
    let (_, a, _) = call(
        &ctx,
        &root,
        "POST",
        "/aws/accounts",
        Some(profile_req("upload-agent", "upload-agent")),
    )
    .await;
    let id = a["id"].as_str().unwrap().to_string();
    let agent = otto_core::auth::RequestCredential {
        agent: true,
        root_withheld: false,
    };
    let uri = |overwrite: &str| {
        format!("/aws/accounts/{id}/s3/buckets/logs-prod/object?key=up/agent.txt{overwrite}")
    };
    let (st, r) = otto_core::auth::with_request_credential(
        agent,
        put_raw(
            &ctx,
            &root,
            &uri("&overwrite=true"),
            Body::from("v"),
            Some(1),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::FORBIDDEN, "{r}");
    assert!(
        r["message"]
            .as_str()
            .is_some_and(|m| m.contains("replacing an object on a production account")),
        "{r}"
    );
    let (st, r) = otto_core::auth::with_request_credential(
        agent,
        put_raw(&ctx, &root, &uri(""), Body::from("v"), Some(1)),
    )
    .await;
    assert_eq!(st, StatusCode::CONFLICT, "{r}");
    assert!(
        !calls_log()
            .lines()
            .any(|l| l.contains("PROFILE=upload-agent ") && l.contains("ARGS=s3 cp")),
        "nothing was uploaded:\n{}",
        calls_log()
    );
}

/// One request the mock AWS endpoint saw: (x-amz-target, authorization,
/// x-amz-security-token, body).
type Seen = Arc<Mutex<Vec<(String, String, String, String)>>>;

/// A local stand-in for the AWS endpoints: Logs `FilterLogEvents` (two pages)
/// and EC2 `DescribeInstances` (XML).
async fn mock_aws() -> (String, Seen) {
    let seen: Seen = Arc::default();
    let s2 = seen.clone();
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(move |headers: axum::http::HeaderMap, body: String| {
            let seen = s2.clone();
            async move {
                let h = |k: &str| {
                    headers
                        .get(k)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or_default()
                        .to_string()
                };
                let target = h("x-amz-target");
                seen.lock().unwrap().push((
                    target.clone(),
                    h("authorization"),
                    h("x-amz-security-token"),
                    body.clone(),
                ));
                match target.as_str() {
                    "Logs_20140328.FilterLogEvents" if !body.contains("nextToken") => {
                        r#"{"events":[{"logStreamName":"s1","timestamp":1000,"message":"one","eventId":"e1"}],"nextToken":"p2"}"#.to_string()
                    }
                    "Logs_20140328.FilterLogEvents" => {
                        r#"{"events":[{"logStreamName":"s1","timestamp":2000,"message":"two","eventId":"e2"}],"nextToken":"p3"}"#.to_string()
                    }
                    "Logs_20140328.GetQueryResults" => {
                        r#"{"status":"Complete","results":[[{"field":"@message","value":"hit"}]],"statistics":{"recordsMatched":1.0}}"#.to_string()
                    }
                    "AmazonAthena.GetQueryExecution" => {
                        r#"{"QueryExecution":{"Status":{"State":"SUCCEEDED","SubmissionDateTime":1.7e9},"Statistics":{"DataScannedInBytes":42,"TotalExecutionTimeInMillis":7}}}"#.to_string()
                    }
                    "AmazonAthena.GetQueryResults" => {
                        r#"{"ResultSet":{"ResultSetMetadata":{"ColumnInfo":[{"Name":"n","Type":"integer"}]},"Rows":[{"Data":[{"VarCharValue":"n"}]},{"Data":[{"VarCharValue":"1"}]}]},"NextToken":"a2"}"#.to_string()
                    }
                    _ => r#"<DescribeInstancesResponse><reservationSet><item><instancesSet><item><instanceId>i-0abc1234</instanceId><instanceType>t3.micro</instanceType><instanceState><code>16</code><name>running</name></instanceState><tagSet><item><key>Name</key><value>web</value></item></tagSet></item></instancesSet></item></reservationSet></DescribeInstancesResponse>"#.to_string(),
                }
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (format!("http://{addr}"), seen)
}

/// F2d: with static creds, the Logs tail and EC2 lists are signed in-process —
/// no `aws` child at all — and page through like `--max-items`.
#[tokio::test]
async fn logs_tail_and_ec2_list_are_native_with_static_creds() {
    let (url, seen) = mock_aws().await;
    let mut ctx = TestCtx::new().await;
    ctx.native = otto_aws::native::Mode::Endpoint(url);
    let root = seed_user(&ctx.pool, "root", true).await;
    let body = serde_json::json!({
        "name": "native", "auth_mode": "access_keys", "region": "eu-central-1",
        "access_key_id": "AKIANATIVEEXAMPLE001",
        "secret_access_key": "nativeSecretExample00000000000000000000",
        "session_token": "nativeTok"
    });
    let (st, a, _) = call(&ctx, &root, "POST", "/aws/accounts", Some(body)).await;
    assert_eq!(st, StatusCode::CREATED, "{a}");
    let id = a["id"].as_str().unwrap();
    let native_before = otto_aws::cli::stats().native_total;

    let (st, ev, _) = call(
        &ctx,
        &root,
        "GET",
        &format!("/aws/accounts/{id}/logs/events?group=app&max=2&start=500"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{ev}");
    let msgs: Vec<&str> = ev["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["message"].as_str().unwrap())
        .collect();
    assert_eq!(msgs, ["one", "two"], "two API pages collected into max=2");
    assert_eq!(ev["next_token"], "n1:p3", "native tokens are tagged");

    let (st, inst, _) = call(
        &ctx,
        &root,
        "GET",
        &format!("/aws/accounts/{id}/ec2/instances?state=running"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{inst}");
    assert_eq!(inst["instances"][0]["instance_id"], "i-0abc1234");
    assert_eq!(inst["instances"][0]["name"], "web");

    let seen: Vec<_> = seen
        .lock()
        .unwrap()
        .iter()
        .filter(|(target, _, _, body)| {
            !(target.is_empty() && body.contains("Action=GetCallerIdentity"))
        })
        .cloned()
        .collect();
    assert_eq!(seen.len(), 3, "{seen:?}");
    let (target, auth, tok, body) = &seen[0];
    assert_eq!(target, "Logs_20140328.FilterLogEvents");
    assert!(
        auth.starts_with("AWS4-HMAC-SHA256 Credential=AKIANATIVEEXAMPLE001/")
            && auth.contains("/eu-central-1/logs/aws4_request"),
        "{auth}"
    );
    assert_eq!(tok, "nativeTok");
    let b: serde_json::Value = serde_json::from_str(body).unwrap();
    assert_eq!(b["logGroupName"], "app");
    assert_eq!(b["startTime"], 500);
    assert_eq!(b["limit"], 2);
    let b2: serde_json::Value = serde_json::from_str(&seen[1].3).unwrap();
    assert_eq!(
        (b2["nextToken"].as_str(), b2["limit"].as_i64()),
        (Some("p2"), Some(1))
    );
    assert!(seen[2].1.contains("/eu-central-1/ec2/aws4_request"));
    assert!(
        seen[2].3.contains("Action=DescribeInstances")
            && seen[2].3.contains("Filter.1.Value.1=running")
    );
    // Not one `aws` child for any of it (other tests spawn concurrently, so
    // check this account's lines in the fake's log, not the global counter).
    assert!(
        !calls_log()
            .lines()
            .any(|l| l.contains("AKID=AKIANATIVEEXAMPLE001")
                && (l.contains("filter-log-events") || l.contains("describe-instances"))),
        "a CLI child ran for a native call"
    );
    assert!(otto_aws::cli::stats().native_total >= native_before + 3);

    // Status polls: Insights and Athena (state + first page) are native too.
    let (st, ins, _) = call(
        &ctx,
        &root,
        "GET",
        &format!("/aws/accounts/{id}/logs/insights/q-1"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{ins}");
    assert_eq!(ins["status"], "Complete");
    let (st, ath, _) = call(
        &ctx,
        &root,
        "GET",
        &format!("/aws/accounts/{id}/athena/query/qe-1"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{ath}");
    assert_eq!(ath["state"], "SUCCEEDED");
    assert_eq!(ath["next_token"], "n1:a2");
    assert_eq!(
        ath["result"]["rows"].as_array().map(Vec::len),
        Some(1),
        "{ath}"
    );
    assert!(calls_log()
        .lines()
        .all(|l| !(l.contains("AKID=AKIANATIVEEXAMPLE001") && (l.contains("get-query")))));

    // A CLI-minted token cannot be resumed natively: it stays on the CLI path.
    let (st, _, _) = call(
        &ctx,
        &root,
        "GET",
        &format!("/aws/accounts/{id}/logs/events?group=app&token=eyJjbGki"),
        None,
    )
    .await;
    assert_ne!(st, StatusCode::OK, "the fake CLI has no filter-log-events");
    assert!(calls_log().contains("ARGS=logs filter-log-events --log-group-name app"));
}

/// F2d: when something between Otto and AWS answers instead of AWS (a proxy
/// page, a TLS-inspecting middlebox), the call is repeated on the CLI — and
/// that endpoint stays on the CLI for a while instead of failing every tick.
#[tokio::test]
async fn native_transport_failure_falls_back_to_the_cli() {
    let hits = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let h2 = hits.clone();
    let app = axum::Router::new().route(
        "/",
        axum::routing::post(move || {
            let hits = h2.clone();
            async move {
                hits.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                axum::response::Html("<html><body>Proxy login required")
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let mut ctx = TestCtx::new().await;
    ctx.native = otto_aws::native::Mode::Endpoint(format!("http://{addr}"));
    let root = seed_user(&ctx.pool, "root", true).await;
    let body = serde_json::json!({
        "name": "proxied", "auth_mode": "access_keys", "region": "ap-south-1",
        "access_key_id": "AKIAPROXIEDEXAMPLE01",
        "secret_access_key": "proxiedSecretExample000000000000000000000",
    });
    let (st, a, _) = call(&ctx, &root, "POST", "/aws/accounts", Some(body)).await;
    assert_eq!(st, StatusCode::CREATED, "{a}");
    let id = a["id"].as_str().unwrap();
    for _ in 0..2 {
        let (st, r, _) = call(
            &ctx,
            &root,
            "GET",
            &format!("/aws/accounts/{id}/ec2/instances"),
            None,
        )
        .await;
        // The fake CLI's answer (UnauthorizedOperation → 403), not the proxy page.
        assert_eq!(st, StatusCode::FORBIDDEN, "{r}");
    }
    let cli_calls = calls_log()
        .lines()
        .filter(|l| l.contains("AKID=AKIAPROXIEDEXAMPLE01") && l.contains("ec2 describe-instances"))
        .count();
    assert_eq!(cli_calls, 2, "both calls answered by the CLI");
    assert_eq!(
        hits.load(std::sync::atomic::Ordering::SeqCst),
        1,
        "the failing endpoint is not retried natively on the next tick"
    );
}

#[tokio::test]
async fn stale_alias_confirmation_fails_before_dispatch_and_names_current_role() {
    let ctx = TestCtx::new().await;
    let root = seed_user(&ctx.pool, "root", true).await;
    let mut req = profile_req("staging", "alias-guard");
    req["environment"] = "staging".into();
    let (_, a, _) = call(&ctx, &root, "POST", "/aws/accounts", Some(req)).await;
    let id = a["id"].as_str().unwrap();
    let rev = a["target_revision"].as_str().unwrap();
    std::fs::write(fake_aws_dir().join("repointed"), "fixture").unwrap();
    let uri = format!("/aws/accounts/{id}/ec2/instances/i-abc/start?region=eu-west-1");
    let (st, err, _) = call(
        &ctx,
        &root,
        "POST",
        &uri,
        Some(serde_json::json!({"target_revision":rev})),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{err}");
    assert!(err["message"]
        .as_str()
        .unwrap()
        .contains("987654321098:assumed-role/Production"));
    let download = format!(
        "/aws/accounts/{id}/s3/buckets/logs-prod/download?key=orders&target_revision={rev}"
    );
    let (st, err, _) = call(&ctx, &root, "GET", &download, None).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{err}");
    assert!(!calls_log()
        .lines()
        .any(|l| l.contains("PROFILE=alias-guard") && l.contains("ARGS=s3 cp")));
    assert!(!calls_log()
        .lines()
        .any(|l| l.contains("PROFILE=alias-guard") && l.contains("start-instances")));
}

#[tokio::test]
async fn athena_refuses_oversize_before_submit_and_sqs_cancels_only_matching_move() {
    let ctx = TestCtx::new().await;
    let root = seed_user(&ctx.pool, "root", true).await;
    let (_, a, _) = call(
        &ctx,
        &root,
        "POST",
        "/aws/accounts",
        Some(profile_req("operations", "guarded-ops")),
    )
    .await;
    let base = format!("/aws/accounts/{}", a["id"].as_str().unwrap());
    let (st, e, _) = call(
        &ctx,
        &root,
        "POST",
        &format!("{base}/athena/query"),
        Some(serde_json::json!({
            "sql":"SELECT * FROM huge_table", "workgroup":"primary", "max_scan_bytes":10485760
        })),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{e}");
    assert!(e["message"].as_str().unwrap().contains("cutoff"));
    assert!(!calls_log()
        .lines()
        .any(|l| l.contains("PROFILE=guarded-ops") && l.contains("start-query-execution")));
    let source = "arn:aws:sqs:eu-west-1:123456789012:orders";
    let url = format!("{base}/sqs/queues/redrive");
    let human = otto_core::auth::RequestCredential {
        agent: false,
        root_withheld: false,
    };
    let start = || {
        call(
            &ctx,
            &root,
            "POST",
            &url,
            Some(serde_json::json!({"source_arn":source,"rate":2,"confirm_name":"orders"})),
        )
    };
    assert_eq!(start().await.0, StatusCode::FORBIDDEN);
    let (st, r, _) = otto_core::auth::with_request_credential(human, start()).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r["task_handle"], "task-1");
    assert!(calls_log()
        .lines()
        .any(|l| l.contains("PROFILE=guarded-ops")
            && l.contains("--max-number-of-messages-per-second 2")));
    let (st, r, _) = call(
        &ctx,
        &root,
        "GET",
        &format!("{url}?source_arn={source}"),
        None,
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(r[0]["total"], 10);
    assert_eq!(r[0]["moved"], 3);
    for (handle, want) in [("other", StatusCode::CONFLICT), ("task-1", StatusCode::OK)] {
        let (st, moved, _) = otto_core::auth::with_request_credential(
            human,
            call(&ctx, &root, "POST", &format!("{url}/cancel"),
                Some(serde_json::json!({"source_arn":source,"task_handle":handle,"confirm_name":"orders"}))),
        ).await;
        assert_eq!(st, want, "{moved}");
        if want == StatusCode::OK {
            assert_eq!(moved, 3);
        }
    }
    let (_, final_status, _) = call(
        &ctx,
        &root,
        "GET",
        &format!("{url}?source_arn={source}"),
        None,
    )
    .await;
    assert_eq!(final_status[0]["status"], "CANCELLED");
    let failed = std::fs::read_to_string(fake_aws_dir().join("failed")).unwrap();
    assert_eq!(failed.lines().count(), 3);
    let pending = std::fs::read_to_string(fake_aws_dir().join("pending")).unwrap();
    assert_eq!(pending.lines().count(), 7);
    assert_eq!(pending.lines().next(), Some("invalid-4"));
    assert_eq!(final_status[0]["moved"], 3);
    assert_eq!(
        final_status[0]["total"].as_u64().unwrap() - failed.lines().count() as u64,
        7
    );
}

#[tokio::test]
async fn explains_role_failure_before_or_during_final_assume_role() {
    let ctx = TestCtx::new().await;
    let root = seed_user(&ctx.pool, "root", true).await;
    for (profile, step) in [
        ("nested-role", "Source profile"),
        ("base-role", "Final AssumeRole"),
    ] {
        let mut req = profile_req(profile, profile);
        req["role_arn"] = "arn:aws:iam::123456789012:role/Final".into();
        let (_, a, _) = call(&ctx, &root, "POST", "/aws/accounts", Some(req)).await;
        let id = a["id"].as_str().unwrap();
        let (_, r, _) = call(
            &ctx,
            &root,
            "POST",
            &format!("/aws/accounts/{id}/test"),
            None,
        )
        .await;
        assert_eq!(r["ok"], false);
        assert!(r["message"].as_str().unwrap().contains(step), "{r}");
    }
    assert!(!calls_log()
        .lines()
        .any(|l| l.contains("PROFILE=nested-role ") && l.contains("ARGS=sts assume-role")));
}

async fn fixture_account(profile: &str) -> (TestCtx, User, serde_json::Value) {
    let ctx = TestCtx::new().await;
    let root = seed_user(&ctx.pool, "root", true).await;
    let (st, a, _) = call(
        &ctx,
        &root,
        "POST",
        "/aws/accounts",
        Some(profile_req(profile, profile)),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{a}");
    (ctx, root, a)
}

#[tokio::test]
async fn regional_permission_probe_preserves_default_cache() {
    let (ctx, root, account) = fixture_account("compare-probes").await;
    let url = format!(
        "/aws/accounts/{}/permissions",
        account["id"].as_str().unwrap()
    );
    let (st, first, _) = call(&ctx, &root, "GET", &url, None).await;
    assert_eq!(st, StatusCode::OK, "{first}");
    assert_eq!(first["services"]["ec2"], "denied");
    let (st, other, _) = call(&ctx, &root, "GET", &format!("{url}?region=us-east-1"), None).await;
    assert_eq!(st, StatusCode::OK, "{other}");
    assert_eq!(other["services"]["ec2"], "allowed");
    let (_, cached, _) = call(&ctx, &root, "GET", &url, None).await;
    assert_eq!(cached, first);
    let log = calls_log();
    let probes = log
        .lines()
        .filter(|l| {
            l.contains("PROFILE=compare-probes ") && l.contains("ARGS=ec2 describe-instances")
        })
        .collect::<Vec<_>>();
    assert_eq!(probes.len(), 2);
    assert!(probes[0].contains("REGION=eu-west-1"));
    assert!(probes[1].contains("REGION=us-east-1"));
}

#[tokio::test]
async fn fifo_send_validates_group_delay_and_dedup_before_dispatch() {
    let (ctx, root, account) = fixture_account("fifo-guard").await;
    let uri = format!(
        "/aws/accounts/{}/sqs/queues/send",
        account["id"].as_str().unwrap()
    );
    for (queue, group, delay, dedup, expected) in [
        ("content", None, None, None, StatusCode::BAD_REQUEST),
        (
            "content",
            Some("bad group"),
            None,
            None,
            StatusCode::BAD_REQUEST,
        ),
        (
            "content",
            Some("orders"),
            Some(0),
            None,
            StatusCode::BAD_REQUEST,
        ),
        (
            "content",
            Some("orders"),
            None,
            Some("bad dedup"),
            StatusCode::BAD_REQUEST,
        ),
        (
            "explicit",
            Some("orders"),
            None,
            None,
            StatusCode::BAD_REQUEST,
        ),
        (
            "explicit",
            Some("orders"),
            None,
            Some("retry-1"),
            StatusCode::OK,
        ),
        ("content", Some("orders"), None, None, StatusCode::OK),
    ] {
        let url = format!("https://sqs.eu-west-1.amazonaws.com/123456789012/{queue}.fifo");
        let body = serde_json::json!({"url":url,"body":"orders","delay_seconds":delay,"group_id":group,"dedup_id":dedup});
        let (st, reply, _) = call(&ctx, &root, "POST", &uri, Some(body)).await;
        assert_eq!(
            st, expected,
            "{queue} {group:?} {delay:?} {dedup:?} {reply}"
        );
    }
    assert_eq!(
        calls_log()
            .lines()
            .filter(|l| l.contains("PROFILE=fifo-guard ") && l.contains("ARGS=sqs send-message"))
            .count(),
        2
    );
}

#[tokio::test]
async fn instance_checks_survive_denied_termination_protection() {
    let (ctx, root, account) = fixture_account("ec2-detail").await;
    let base = format!(
        "/aws/accounts/{}/ec2/instances/i-1234abcd",
        account["id"].as_str().unwrap()
    );
    for (region, protection) in [("eu-west-1", Some(true)), ("us-east-1", None)] {
        let (st, detail, _) =
            call(&ctx, &root, "GET", &format!("{base}?region={region}"), None).await;
        assert_eq!(st, StatusCode::OK, "{detail}");
        assert_eq!(detail["termination_protection"].as_bool(), protection);
        assert_eq!(detail["instance_check"], "impaired");
        assert_eq!(detail["system_check"], "ok");
    }
}

#[tokio::test]
async fn workgroup_detail_parses_cutoff_and_override_policy() {
    let (ctx, root, account) = fixture_account("wg-read").await;
    let uri = format!(
        "/aws/accounts/{}/athena/workgroups/primary",
        account["id"].as_str().unwrap()
    );
    let (st, wg, _) = call(&ctx, &root, "GET", &uri, None).await;
    assert_eq!(st, StatusCode::OK, "{wg}");
    assert_eq!(wg["cutoff_bytes"], 52428800);
    assert_eq!(wg["enforce_configuration"], true);
}

#[tokio::test]
async fn eks_rejects_context_collision_and_changed_principal_on_refresh() {
    let (ctx, root, account) = fixture_account("eks-collision").await;
    let id = account["id"].as_str().unwrap().to_owned();
    let uri = format!("/aws/accounts/{id}/eks/clusters/orders/import-kubeconfig");
    let body = serde_json::json!({"cluster_name_override":"orders-eu"});
    let (st, cluster, _) = call(&ctx, &root, "POST", &uri, Some(body.clone())).await;
    assert_eq!(st, StatusCode::CREATED, "{cluster}");
    let (st, e, _) = call(&ctx, &root, "POST", &uri, Some(body)).await;
    assert_eq!(st, StatusCode::CONFLICT, "{e}");
    let key = cluster["id"].as_str().unwrap().to_owned();
    let db = otto_state::K8sClustersRepo::new(ctx.pool.clone());
    let row = db.get(&key).await.unwrap();
    assert!(row.params["eks_principal"].is_string());
    assert_eq!(row.params["eks_principal"], account["principal_revision"]);
    otto_state::AwsAccountsRepo::new(ctx.pool.clone()).set_identity(&id,&serde_json::json!({
        "account":"987654321098", "arn":"arn:aws:iam::987654321098:user/Changed", "user_id":"CHANGED"
    })).await.unwrap();
    let result = otto_aws::eks::refresh_kubeconfig(&ctx, &root, &row).await;
    assert!(matches!(result, Err(Error::Conflict(reason)) if reason.contains("identity changed")));
    assert_eq!(
        db.get(&key).await.unwrap().kubeconfig_path,
        row.kubeconfig_path
    );
    assert_eq!(
        calls_log()
            .lines()
            .filter(|l| l.contains("PROFILE=eks-collision ")
                && l.contains("ARGS=eks update-kubeconfig"))
            .count(),
        1
    );
}

/// Interrupt the final range of a real daemon download. The two accounts use
/// the same bucket/key, but only one server returns its pinned version again.
#[tokio::test]
async fn s3_download_retries_last_range_and_publishes_only_one_version() {
    const CHUNK: usize = 8 * 1024 * 1024;
    const TOTAL: usize = CHUNK + 4;
    let mut ctx = TestCtx::new().await;
    let root = seed_user(&ctx.pool, "root", true).await;
    // The host download API intentionally refuses /tmp and hidden folders.
    // Only temporary, exclusively owned directories are used as destinations.
    let home = dirs::home_dir().unwrap();
    for (region, expected, mismatch) in [("eu-west-1", "v-eu", false), ("us-east-1", "v-us", true)]
    {
        let folder = tempfile::Builder::new()
            .prefix("otto-s3-test-")
            .tempdir_in(&home)
            .unwrap();
        ctx.native = otto_aws::native::Mode::Off;
        let key_id = format!("FIXTURE-{region}");
        let payload = serde_json::json!({
            "name":region, "auth_mode":"access_keys", "access_key_id":key_id,
            "secret_access_key":"fixture-only","region":region
        });
        let (st, a, _) = call(&ctx, &root, "POST", "/aws/accounts", Some(payload)).await;
        assert_eq!(st, StatusCode::CREATED, "{a}");
        let id = a["id"].as_str().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        ctx.native =
            otto_aws::native::Mode::Endpoint(format!("http://{}", listener.local_addr().unwrap()));
        let server = tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            for step in 0..4 {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = Vec::new();
                while !buf.ends_with(b"\r\n\r\n") {
                    assert!(buf.len() < 16384 && socket.read_buf(&mut buf).await.unwrap() > 0);
                }
                let request = std::str::from_utf8(&buf).unwrap();
                assert!(request.contains(&format!("Credential={key_id}/")));
                assert!(request.contains(&format!("/{region}/s3/aws4_request")));
                if step == 0 {
                    assert!(request.starts_with("HEAD /orders/records.csv "));
                    let head = format!("HTTP/1.1 200 OK\r\ncontent-length: {TOTAL}\r\nx-amz-version-id: {expected}\r\nconnection: close\r\n\r\n");
                    socket.write_all(head.as_bytes()).await.unwrap();
                    continue;
                }
                assert!(
                    request.starts_with(&format!("GET /orders/records.csv?versionId={expected} "))
                );
                let (start, end) = if step == 1 {
                    (0, CHUNK - 1)
                } else {
                    (CHUNK, TOTAL - 1)
                };
                assert!(request.contains(&format!("range: bytes={start}-{end}")));
                let version = if mismatch && step == 3 {
                    "replacement"
                } else {
                    expected
                };
                let reply = format!("HTTP/1.1 206 Partial Content\r\ncontent-length: {}\r\ncontent-range: bytes {start}-{end}/{TOTAL}\r\nx-amz-version-id: {version}\r\nconnection: close\r\n\r\n",end-start+1);
                socket.write_all(reply.as_bytes()).await.unwrap();
                match step {
                    1 => socket.write_all(&vec![b'x'; CHUNK]).await.unwrap(),
                    2 => socket.write_all(b"!!").await.unwrap(), // short body and disconnect
                    _ => socket.write_all(b"done").await.unwrap(),
                }
            }
        });
        let uri = format!(
            "/aws/accounts/{id}/s3/buckets/orders/download-to?target_revision={}",
            a["target_revision"].as_str().unwrap()
        );
        let req =
            serde_json::json!({"key":"records.csv","region":region,"local_dir":folder.path()});
        let (st, job, _) = otto_core::auth::with_request_credential(
            otto_core::auth::RequestCredential::default(),
            call(&ctx, &root, "POST", &uri, Some(req)),
        )
        .await;
        assert_eq!(st, StatusCode::OK, "{job}");
        assert_eq!(job["version_pinned"], true);
        let url = format!(
            "/aws/accounts/{id}/s3/download-jobs/{}",
            job["id"].as_str().unwrap()
        );
        let result = tokio::time::timeout(std::time::Duration::from_secs(15), async {
            loop {
                let (st, progress, _) = call(&ctx, &root, "GET", &url, None).await;
                assert_eq!(st, StatusCode::OK, "{progress}");
                if progress["state"] != "running" {
                    break progress;
                }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        })
        .await
        .unwrap();
        let output = folder.path().join("records.csv");
        if mismatch {
            assert_eq!(result["state"], "failed", "{result}");
            assert_eq!(result["bytes"], CHUNK);
            assert!(!output.exists());
            assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 0);
        } else {
            assert_eq!(result["state"], "completed", "{result}");
            assert_eq!(result["resumed_ranges"], 1);
            assert_eq!(result["bytes"], TOTAL);
            let assembled = std::fs::read(output).unwrap();
            assert_eq!(assembled.len(), TOTAL);
            assert!(assembled[..CHUNK].iter().all(|&b| b == b'x'));
            assert_eq!(&assembled[CHUNK..], b"done");
            assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 1);
        }
        tokio::time::timeout(std::time::Duration::from_secs(5), server)
            .await
            .unwrap()
            .unwrap();
    }
}
