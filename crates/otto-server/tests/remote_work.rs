//! Remote work through the REAL daemon router (docs/features/remote-work.md):
//! another Mac's token runs commands here and opens nothing else, no other
//! credential opens the worker's routes, and only the person decides about
//! computers and runs. Two Ottos running commands for each other are
//! otto-remote-work's own suite.

use otto_remote_work::ident::{new_token, sha256_hex};
use reqwest::Method as M;
use serde_json::{json, Value};

use super::phone_pairing::{boot, Daemon, Via};

/// This Mac runs work, and a computer was paired with it: its token.
async fn computer(d: &Daemon) -> String {
    sqlx::query("INSERT INTO remote_work_host (id, enabled, updated_at) VALUES (1, 1, ?1)")
        .bind(chrono::Utc::now().to_rfc3339())
        .execute(&d.pool)
        .await
        .unwrap();
    let token = new_token();
    sqlx::query(
        "INSERT INTO remote_work_clients (id, name, token_hash, created_at, last_seen_at) \
         VALUES ('c1', 'Laptop', ?1, ?2, ?2)",
    )
    .bind(sha256_hex(token.as_bytes()))
    .bind(chrono::Utc::now().to_rfc3339())
    .execute(&d.pool)
    .await
    .unwrap();
    token
}

#[tokio::test]
async fn another_macs_token_opens_no_other_route() {
    let d = boot().await;
    let token = computer(&d).await;
    let (s, v) = d
        .send(
            Via::Mac,
            M::GET,
            "/remote-work/worker/status",
            Some(&token),
            None,
        )
        .await;
    // Only a Mac runs work; elsewhere a token that is known still gets a no.
    let known = if cfg!(target_os = "macos") { 200 } else { 403 };
    assert_eq!(s, known, "{v}");

    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    let mut asked = 0;
    let mut open = Vec::new();
    for template in super::policy_coverage::registered_routes(&root) {
        if template.starts_with("/remote-work/worker/")
            || template.starts_with("/ws/")
            || template.starts_with("/browser/proxy")
            || template.starts_with("/browser/file/")
        {
            continue;
        }
        let path = template.replace(['{', '}', '*'], "");
        for m in [M::GET, M::POST, M::PUT, M::PATCH, M::DELETE] {
            // The token must not count: the answer is the one a stranger gets.
            let with = d
                .send(Via::Mac, m.clone(), &path, Some(&token), None)
                .await
                .0;
            asked += 1;
            if with >= 400 {
                continue;
            }
            let without = d.send(Via::Mac, m.clone(), &path, None, None).await.0;
            if without >= 400 {
                open.push(format!("{m} {path}: {with}, without a token {without}"));
            }
        }
    }
    assert!(asked > 500, "scanner likely broke: {asked}");
    assert!(open.is_empty(), "{open:#?}");
}

#[tokio::test]
async fn a_workers_route_takes_no_other_credential_and_no_proxy() {
    let d = boot().await;
    let token = computer(&d).await;
    let (phone, _) = d.paired_phone().await;
    let path = "/remote-work/worker/status";
    for other in [&d.human, &d.agent, &phone] {
        let (s, v) = d.send(Via::Mac, M::GET, path, Some(other), None).await;
        assert_eq!(s, 401, "{v}");
    }
    assert_eq!(d.send(Via::Mac, M::GET, path, None, None).await.0, 401);
    // The right token through Tailscale's proxy: not the pinned connection.
    let (s, v) = d.send(Via::Tailnet, M::GET, path, Some(&token), None).await;
    assert_eq!(s, 403, "{v}");
    let (s, _) = d
        .send(
            Via::Tailnet,
            M::POST,
            "/remote-work/worker/pair/start",
            None,
            Some(json!({})),
        )
        .await;
    assert_eq!(s, 403);
}

#[tokio::test]
async fn agents_and_phones_do_not_decide_about_computers_or_runs() {
    let d = boot().await;
    let (phone, _) = d.paired_phone().await;
    let run = json!({"folder": "/tmp", "command": "true", "results": []});
    let refused: Vec<(M, &str, Option<Value>)> = vec![
        (M::PUT, "/remote-work/host", Some(json!({"enabled": true}))),
        (M::POST, "/remote-work/host/pairings/p1/approve", None),
        (M::POST, "/remote-work/host/clean", Some(json!({}))),
        (M::DELETE, "/remote-work/host/clients/c1", None),
        (
            M::PUT,
            "/remote-work/host",
            Some(json!({"control_enabled": true})),
        ),
        (
            M::PATCH,
            "/remote-work/host/clients/c1",
            Some(json!({"can_control": true})),
        ),
        (M::POST, "/remote-work/host/control/allow", None),
        (
            M::POST,
            "/remote-work/host/control/ask",
            Some(json!({"what": "capture"})),
        ),
        (
            M::POST,
            "/remote-work/computers/c1/screen",
            Some(json!({"take_over": true})),
        ),
        (M::DELETE, "/remote-work/computers/c1/screen/s1", None),
        (
            M::POST,
            "/remote-work/computers",
            Some(json!({"address": "192.168.1.9"})),
        ),
        (M::DELETE, "/remote-work/computers/c1", None),
        (
            M::POST,
            "/remote-work/computers/pairings/p1/confirm",
            Some(json!({"matches": true})),
        ),
        (M::POST, "/remote-work/runs", Some(run)),
    ];
    for (m, path, body) in refused {
        for (via, token) in [(Via::Mac, &d.agent), (Via::Tailnet, &phone)] {
            let (s, v) = d
                .send(via, m.clone(), path, Some(token), body.clone())
                .await;
            assert_eq!(s, 403, "{m} {path}: {v}");
        }
    }
    // The owner's own sign-in, but not at this Mac: may look, may not open it.
    let (s, v) = d
        .send(
            Via::Tailnet,
            M::PUT,
            "/remote-work/host",
            Some(&d.human),
            Some(json!({"enabled": true})),
        )
        .await;
    assert_eq!(s, 403, "{v}");
    let (s, v) = d
        .send(Via::Mac, M::GET, "/remote-work/host", Some(&d.human), None)
        .await;
    assert_eq!((s, &v["enabled"]), (200, &json!(false)), "{v}");
}

/// Stop is for every person, also on their phone. Letting others control this
/// Mac takes more than a sign-in: Otto's app must ask macOS, and is not here.
#[tokio::test]
async fn a_sign_in_can_stop_the_control_of_this_mac_and_not_allow_it() {
    let d = boot().await;
    let (phone, _) = d.paired_phone().await;
    let (stop, host) = ("/remote-work/host/control/stop", "/remote-work/host");
    let (s, v) = d.send(Via::Mac, M::POST, stop, Some(&d.agent), None).await;
    assert_eq!(s, 403, "{v}");
    let (s, v) = d
        .send(Via::Tailnet, M::POST, stop, Some(&phone), None)
        .await;
    assert_eq!((s, &v["control"]["stopped"]), (200, &json!(true)), "{v}");

    let on = json!({"control_enabled": true});
    for (m, path, body) in [
        (M::PUT, host, Some(on)),
        (M::POST, "/remote-work/host/control/allow", None),
    ] {
        let (s, v) = d.send(Via::Mac, m, path, Some(&d.human), body).await;
        assert_eq!(s, 502, "{path}: {v}");
    }
    let (_, v) = d.send(Via::Mac, M::GET, host, Some(&d.human), None).await;
    assert_eq!(v["control"]["enabled"], json!(false), "{v}");
    assert_eq!(v["control"]["stopped"], json!(true), "{v}");
}

/// Two rights: a computer that may run commands gets no screen.
#[tokio::test]
async fn a_token_for_commands_does_not_open_the_screen() {
    let d = boot().await;
    let token = computer(&d).await;
    sqlx::query("UPDATE remote_work_host SET control_enabled = 1")
        .execute(&d.pool)
        .await
        .unwrap();
    let path = "/remote-work/worker/screen";
    let ask = json!({"protocol": 1, "take_over": true});
    let (s, v) = d
        .send(Via::Mac, M::POST, path, Some(&token), Some(ask))
        .await;
    assert_eq!(s, 403, "{v}");
    if cfg!(target_os = "macos") {
        let text = v.to_string();
        assert!(text.contains("does not let this Mac control it"), "{text}");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_agents_run_waits_for_a_person_then_runs_as_that_person() {
    let d = boot().await;
    let send = |m: M, path: &'static str, token: &str, body: Value| {
        let (d, token) = (&d, token.to_string());
        async move { d.send(Via::Mac, m, path, Some(&token), Some(body)).await }
    };
    let (s, v) = send(
        M::PATCH,
        "/mcp/otto-server",
        &d.human,
        json!({"enabled": true, "tools": ["remote_computers", "remote_run", "remote_run_output"]}),
    )
    .await;
    assert_eq!(s, 200, "{v}");
    let invoke = |tool: &str, args: Value| {
        let body = json!({"tool": format!("otto.{tool}"), "arguments": args, "wait_seconds": 0});
        send(M::POST, "/mcp/otto-tools/invoke", &d.agent, body)
    };
    let (_, env) = invoke("remote_computers", json!({})).await;
    assert_eq!(env["executed"], true, "a read asks no one: {env}");

    // What is no repository by itself gets no card: there is nothing true to say.
    let tmp = tempfile::tempdir().unwrap();
    let top = tmp.path().canonicalize().unwrap();
    let (shop, src) = (top.join("shop"), top.join("shop/src"));
    let git = |dir: &std::path::Path, args: &[&str]| {
        let mut cmd = otto_git::hardened_std_command();
        assert!(cmd
            .arg("-C")
            .arg(dir)
            .args(args)
            .status()
            .unwrap()
            .success());
    };
    std::fs::create_dir_all(&src).unwrap();
    std::fs::write(src.join("main.sh"), "echo hello\n").unwrap();
    std::fs::write(shop.join("notes.txt"), "a note\n").unwrap();
    let args = json!({"folder": src, "command": "make test", "computer": "Studio"});
    let (_, env) = invoke("remote_run", args.clone()).await;
    assert_eq!(env["decision"], "denied", "{env}");
    git(&shop, &["init", "-q"]);
    git(&shop, &["config", "core.worktree", top.to_str().unwrap()]);
    let (_, env) = invoke("remote_run", args.clone()).await;
    assert_eq!(env["decision"], "denied", "{env}");
    assert!(env.to_string().contains("point to another folder"), "{env}");
    git(&shop, &["config", "--unset", "core.worktree"]);

    let (_, env) = invoke("remote_run", args.clone()).await;
    assert_eq!(env["decision"], "pending_approval", "{env}");
    let (_, pending) = d
        .send(
            Via::Mac,
            M::GET,
            "/mcp/approvals?status=pending",
            Some(&d.human),
            None,
        )
        .await;
    let detail = pending[0]["detail"].as_str().unwrap_or_default();
    assert!(
        detail.contains("make test") && detail.contains("'Studio'"),
        "{detail}"
    );
    let names = format!("\nRepository: {} (2 files, 18 bytes)", shop.display());
    assert!(detail.ends_with(&names), "{detail}");

    let id = env["approval_id"].as_str().unwrap();
    let (s, v) = d
        .send(
            Via::Mac,
            M::POST,
            &format!("/mcp/approvals/{id}/decide"),
            Some(&d.human),
            Some(json!({"approved": true})),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    // The folder becomes another repository after the yes. The run is made as the
    // person, is held to the card, and sends nothing.
    git(&src, &["init", "-q"]);
    sqlx::query(
        "INSERT INTO remote_work_computers (id, name, address, cert_pin, key_pin, token_ref, \
         created_by, created_at) VALUES ('m1', 'Studio', 'https://127.0.0.1:9', 'x', 'x', 'x', 'x', 'x')",
    )
    .execute(&d.pool)
    .await
    .unwrap();
    let (_, env) = invoke("remote_run", args).await;
    assert_eq!(env["executed"], true, "{env}");
    for _ in 0..100 {
        let (_, runs) = d
            .send(Via::Mac, M::GET, "/remote-work/runs", Some(&d.human), None)
            .await;
        if runs[0]["state"] == "failed" {
            assert_eq!(runs[0]["by_agent"], true);
            let why = runs[0]["error"].as_str().unwrap_or_default();
            assert!(why.contains("Nothing was sent"), "{why}");
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("the run did not end");
}
