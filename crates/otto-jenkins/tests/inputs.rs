//! Input steps end to end against a stand-in controller on loopback (design
//! ci-redesign §5): the pending read for every parameter kind, proceed and
//! abort on the URLs Jenkins returned (under a context path), value checks,
//! the production confirmation, the agent-credential refusal and the
//! "Waiting for input" list folded into the status read.

use std::sync::{Arc, Mutex};

use otto_jenkins::console::AGENT_REFUSED;
use otto_jenkins::{controllers, PatchControllerReq};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::routes::{otto, Ctx};

/// A stand-in controller under `/jenkins/` that records each request as
/// `"<request line>\n<body>"`.
async fn jenkins(pending: Value) -> (u16, Arc<Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let seen = Arc::new(Mutex::new(Vec::<String>::new()));
    let log = seen.clone();
    let pending = Arc::new(pending.to_string());
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let (log, pending) = (log.clone(), pending.clone());
            tokio::spawn(async move {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 8192];
                let (head, body) = loop {
                    match s.read(&mut chunk).await {
                        Ok(0) | Err(_) => return,
                        Ok(k) => buf.extend_from_slice(&chunk[..k]),
                    }
                    let text = String::from_utf8_lossy(&buf).to_string();
                    let Some(end) = text.find("\r\n\r\n") else {
                        continue;
                    };
                    let len: usize = text[..end]
                        .lines()
                        .find_map(|l| {
                            l.to_ascii_lowercase()
                                .strip_prefix("content-length:")
                                .map(|v| v.trim().parse().unwrap_or(0))
                        })
                        .unwrap_or(0);
                    if buf.len() >= end + 4 + len {
                        break (
                            text[..end].to_string(),
                            text[end + 4..end + 4 + len].to_string(),
                        );
                    }
                };
                let line = head.lines().next().unwrap_or_default().to_string();
                log.lock().unwrap().push(format!("{line}\n{body}"));
                let path = line.split(' ').nth(1).unwrap_or_default();
                let reply = if path.contains("wfapi/pendingInputActions") {
                    pending.to_string()
                } else if path.contains("api/json?tree=actions") {
                    json!({"actions":[{},{"executions":[{"id":"Deploy1","input":{"submitter":"release-team"}}]}]}).to_string()
                } else if path.contains("stages/tree") {
                    json!({"data":{"stages":[{"id":"6","name":"Build","state":"SUCCESS"},
                        {"id":"9","name":"Release","state":"RUNNING","children":[
                          {"id":"12","name":"Approve production","state":"PAUSED"}]}]}})
                    .to_string()
                } else if path.starts_with("/jenkins/computer/api/json") {
                    json!({"busyExecutors":1,"totalExecutors":2,"computer":[{"displayName":"Built-In Node","offline":false,
                      "oneOffExecutors":[
                        {"currentExecutable":{"url":format!("http://127.0.0.1:{port}/jenkins/job/team/job/app/5/"),
                          "actions":[{},{"waitingForInput":true}]}},
                        {"currentExecutable":{"url":format!("http://127.0.0.1:{port}/jenkins/job/team/job/lib/9/"),
                          "actions":[{},{"waitingForInput":false}]}},
                        {}]}]}).to_string()
                } else if path.starts_with("/jenkins/queue/api/json") {
                    json!({"items":[]}).to_string()
                } else {
                    String::new()
                };
                let out = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                );
                let _ = s.write_all(out.as_bytes()).await;
            });
        }
    });
    (port, seen)
}

/// One step with every parameter kind, as Stage View sends it.
fn step(id: &str, message: &str, proceed: &str) -> Value {
    json!({
        "id": id, "proceedText": "Ship it", "message": message,
        "inputs": [
            {"type":"StringParameterDefinition","name":"VERSION","description":"Version","definition":{"defaultVal":"1.2.3"}},
            {"type":"TextParameterDefinition","name":"NOTES","definition":{"defaultVal":""}},
            {"type":"BooleanParameterDefinition","name":"SMOKE","definition":{"defaultVal":true}},
            {"type":"ChoiceParameterDefinition","name":"REGION","definition":{"choices":["eu","us"],"defaultVal":"eu"}},
            {"type":"PasswordParameterDefinition","name":"PIN","definition":{"defaultVal":"hunter2"}},
            {"type":"PT_MULTI_SELECT","name":"PODS","definition":{"choices":["a","b","c"]}}
        ],
        "proceedUrl": proceed,
        "abortUrl": format!("/jenkins/job/team/job/app/5/input/{id}/abort"),
        "redirectApprovalUrl": "/jenkins/job/team/job/app/5/input/"
    })
}

async fn setup(
    pending: Value,
    pattern: Option<&str>,
) -> (String, String, Ctx, Arc<Mutex<Vec<String>>>, u16) {
    let (port, seen) = jenkins(pending).await;
    let (base, id, ctx) = otto(port).await;
    controllers::update(
        &ctx,
        &id,
        PatchControllerReq {
            url: Some(format!("http://127.0.0.1:{port}/jenkins/")),
            prod_pattern: pattern.map(str::to_string),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    (base, id, ctx, seen, port)
}

fn posts(seen: &Arc<Mutex<Vec<String>>>) -> Vec<String> {
    seen.lock()
        .unwrap()
        .iter()
        .filter(|r| r.starts_with("POST"))
        .cloned()
        .collect()
}

const PROCEED: &str = "/jenkins/job/team/job/app/5/wfapi/inputSubmit?inputId=Deploy1";

#[tokio::test]
async fn the_pending_read_maps_every_kind_and_the_production_rule() {
    let (base, id, _, _, port) = setup(json!([step("Deploy1", "Deploy?", PROCEED)]), None).await;
    let v: Value = reqwest::get(format!(
        "{base}/jenkins/controllers/{id}/input?job=team/app&number=5"
    ))
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(v["as_user"], "otto");
    assert_eq!(v["prod_pattern"], "prod");
    let s = &v["inputs"][0];
    assert_eq!(s["id"], "Deploy1");
    assert_eq!(s["proceed_text"], "Ship it");
    assert_eq!(s["submitter"], "release-team");
    assert_eq!(s["stage"], "Approve production");
    // The controller is dev-tagged; the stage name matches "prod".
    assert_eq!(s["production"], true);
    assert_eq!(s["fillable"], true);
    assert_eq!(
        s["jenkins_url"],
        format!("http://127.0.0.1:{port}/jenkins/job/team/job/app/5/input/")
    );
    let kinds: Vec<&str> = s["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "string",
            "text",
            "boolean",
            "choice",
            "password",
            "multi_select"
        ]
    );
    assert_eq!(s["parameters"][3]["choices"], json!(["eu", "us"]));
    assert!(
        s["parameters"][4].get("default").is_none(),
        "a password default never leaves the daemon"
    );
    assert!(!v.to_string().contains("hunter2"));
    assert!(
        s.get("proceed_url").is_none(),
        "Otto keeps Jenkins' URLs to itself"
    );

    // An empty pattern: only the controller's tag counts.
    let (base, id, _, _, _) = setup(json!([step("Deploy1", "Deploy?", PROCEED)]), Some("")).await;
    let v: Value = reqwest::get(format!(
        "{base}/jenkins/controllers/{id}/input?job=team/app&number=5"
    ))
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(v["inputs"][0]["production"], false);

    // A kind Otto cannot fill sends the person to Jenkins.
    let mut odd = step("Deploy1", "Deploy?", PROCEED);
    odd["inputs"] = json!([{"type":"FileParameterDefinition","name":"F"}]);
    let (base, id, _, seen, _) = setup(json!([odd]), Some("")).await;
    let v: Value = reqwest::get(format!(
        "{base}/jenkins/controllers/{id}/input?job=team/app&number=5"
    ))
    .await
    .unwrap()
    .json()
    .await
    .unwrap();
    assert_eq!(v["inputs"][0]["fillable"], false);
    let r = reqwest::Client::new()
        .post(format!("{base}/jenkins/controllers/{id}/input/proceed"))
        .json(&json!({"job":"team/app","number":5,"confirm_name":"team/app"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    assert!(r.text().await.unwrap().contains("answer it in Jenkins"));
    assert!(posts(&seen).is_empty());
}

#[tokio::test]
async fn proceed_posts_the_values_to_the_url_jenkins_returned() {
    let (base, id, ctx, seen, _) = setup(json!([step("Deploy1", "Deploy?", PROCEED)]), None).await;
    let r = reqwest::Client::new()
        .post(format!("{base}/jenkins/controllers/{id}/input/proceed"))
        .json(
            &json!({"job":"team/app","number":5,"confirm_name":"team/app",
            "values":{"SMOKE":false,"REGION":"us","PODS":["a","c"],"NOTES":"line1\nline2"}}),
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204, "{}", r.text().await.unwrap());
    let posts = posts(&seen);
    assert_eq!(posts.len(), 1, "{posts:?}");
    let (line, body) = posts[0].split_once('\n').unwrap();
    assert_eq!(line, format!("POST {PROCEED} HTTP/1.1"));
    let json_field = body.strip_prefix("json=").unwrap();
    let decoded: String = url_decode(json_field);
    let sent: Value = serde_json::from_str(&decoded).unwrap();
    assert_eq!(
        sent["parameter"],
        json!([
            {"name":"VERSION","value":"1.2.3"},
            {"name":"NOTES","value":"line1\nline2"},
            {"name":"SMOKE","value":false},
            {"name":"REGION","value":"us"},
            {"name":"PIN","value":"hunter2"},
            {"name":"PODS","value":["a","c"]}
        ])
    );
    let (action, detail): (String, String) =
        sqlx::query_as("SELECT action, detail FROM audit_log WHERE action LIKE 'jenkins.input%'")
            .fetch_one(&ctx.pool)
            .await
            .unwrap();
    assert_eq!(action, "jenkins.input_proceed");
    let detail: Value = serde_json::from_str(&detail).unwrap();
    assert_eq!(detail["values"]["PIN"], "set");
    assert_eq!(detail["values"]["REGION"], "us");
    assert_eq!(detail["production"], true);
}

fn url_decode(s: &str) -> String {
    let s = s.replace('+', " ");
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' {
            out.push(u8::from_str_radix(&s[i + 1..i + 3], 16).unwrap());
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).unwrap()
}

#[tokio::test]
async fn bad_values_wrong_confirms_and_agents_never_reach_jenkins() {
    let (base, id, _, seen, _) = setup(json!([step("Deploy1", "Deploy?", PROCEED)]), None).await;
    let web = reqwest::Client::new();
    let ok = json!({"job":"team/app","number":5,"confirm_name":"team/app"});
    let cases = [
        (
            "proceed",
            json!({"values":{"NOPE":"x"}}),
            400,
            "not a field",
        ),
        (
            "proceed",
            json!({"values":{"REGION":"mars"}}),
            400,
            "must be one of",
        ),
        (
            "proceed",
            json!({"values":{"SMOKE":"maybe"}}),
            400,
            "checkbox",
        ),
        ("proceed", json!({"values":{"PODS":["z"]}}), 400, "offers"),
        (
            "proceed",
            json!({"input_id":"Other"}),
            409,
            "no longer waiting",
        ),
        // A production step names itself when the typed name is missing.
        (
            "proceed",
            json!({"confirm_name": null}),
            400,
            "production step",
        ),
        (
            "abort",
            json!({"confirm_name":"team"}),
            400,
            "production step",
        ),
    ];
    for (route, extra, status, text) in cases {
        let mut body = ok.clone();
        for (k, v) in extra.as_object().unwrap() {
            body[k] = v.clone();
        }
        let r = web
            .post(format!("{base}/jenkins/controllers/{id}/input/{route}"))
            .json(&body)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), status, "{route} {extra}");
        let msg = r.text().await.unwrap();
        assert!(msg.contains(text), "{route} {extra}: {msg}");
    }
    // An agent session's credential: refused before any request, both ways.
    seen.lock().unwrap().clear();
    for route in ["proceed", "abort"] {
        let r = web
            .post(format!("{base}/jenkins/controllers/{id}/input/{route}"))
            .header("x-agent", "1")
            .json(&ok)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 403, "{route}");
        assert!(r.text().await.unwrap().contains(AGENT_REFUSED), "{route}");
    }
    assert!(
        seen.lock().unwrap().is_empty(),
        "{:?}",
        seen.lock().unwrap()
    );
    assert!(posts(&seen).is_empty());
}

#[tokio::test]
async fn abort_posts_to_the_abort_url_and_foreign_urls_are_refused() {
    let (base, id, ctx, seen, _) =
        setup(json!([step("Deploy1", "Deploy?", PROCEED)]), Some("")).await;
    let web = reqwest::Client::new();
    let r = web
        .post(format!("{base}/jenkins/controllers/{id}/input/abort"))
        .json(&json!({"job":"team/app","number":5,"input_id":"Deploy1","confirm_name":"team/app"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    assert_eq!(
        posts(&seen),
        ["POST /jenkins/job/team/job/app/5/input/Deploy1/abort HTTP/1.1\n"]
    );
    let n: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM audit_log WHERE action = 'jenkins.input_abort'")
            .fetch_one(&ctx.pool)
            .await
            .unwrap();
    assert_eq!(n, 1);

    // A proceed URL on another host is never followed.
    let (base, id, _, seen, _) = setup(
        json!([step(
            "Deploy1",
            "Deploy?",
            "http://evil.example.com/jenkins/x"
        )]),
        Some(""),
    )
    .await;
    let r = web
        .post(format!("{base}/jenkins/controllers/{id}/input/proceed"))
        .json(&json!({"job":"team/app","number":5,"confirm_name":"team/app"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    assert!(r.text().await.unwrap().contains("outside the controller"));
    assert!(posts(&seen).is_empty());
}

#[tokio::test]
async fn the_status_read_lists_builds_waiting_for_input() {
    let (base, id, _, seen, _) = setup(json!([]), None).await;
    for q in ["", "?summary=true"] {
        let v: Value = reqwest::get(format!("{base}/jenkins/controllers/{id}/status{q}"))
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(
            v["waiting_input"],
            json!([{"job":"team/app","number":5}]),
            "{q}: {v}"
        );
    }
    // No request of its own: the queue and the computer read, per call.
    let reqs = seen.lock().unwrap().len();
    assert_eq!(reqs, 4, "{:?}", seen.lock().unwrap());
}
