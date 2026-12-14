//! Request counts and wall time of the read routes against a stand-in
//! controller that costs what a real one does: a fixed latency per request
//! ([\`RTT\`], a warm round trip), a set-up cost per new connection
//! ([\`CONNECT\`], TCP + TLS) and a Keychain read ([\`KEYCHAIN\`], serialized
//! like the XPC it models). Every claim of the perf work is a number here:
//! \`route_map\` prints the cold / warm table (\`--nocapture\`), the other tests
//! hold the targets.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use axum::extract::{ConnectInfo, Request};
use axum::response::{IntoResponse, Response};
use otto_core::secrets::SecretStore;
use serde_json::{json, Value};

use crate::routes::otto_with;

const RTT: Duration = Duration::from_millis(100);
const CONNECT: Duration = Duration::from_millis(200);
const KEYCHAIN: Duration = Duration::from_millis(100);
/// Builds 1..=FINISHED are done; PAUSED runs, paused on an input step;
/// RUNNING runs a stage. [`Stand::done`] finishes both.
const FINISHED: u64 = 41;
const PAUSED: u64 = FINISHED + 1;
const RUNNING: u64 = PAUSED + 1;

/// A Keychain stand-in: every read takes [\`KEYCHAIN\`], one at a time.
#[derive(Default)]
pub(crate) struct SlowSecrets {
    map: Mutex<HashMap<String, String>>,
    pub(crate) reads: AtomicUsize,
}

impl SecretStore for SlowSecrets {
    fn put(&self, key: &str, value: &str) -> otto_core::Result<()> {
        self.map.lock().unwrap().insert(key.into(), value.into());
        Ok(())
    }
    fn get(&self, key: &str) -> otto_core::Result<Option<String>> {
        let map = self.map.lock().unwrap();
        std::thread::sleep(KEYCHAIN);
        self.reads.fetch_add(1, Ordering::SeqCst);
        Ok(map.get(key).cloned())
    }
    fn delete(&self, key: &str) -> otto_core::Result<()> {
        self.map.lock().unwrap().remove(key);
        Ok(())
    }
}

/// The stand-in controller: what it was asked and how many connections it took.
#[derive(Default)]
pub(crate) struct Stand {
    pub(crate) seen: Mutex<Vec<String>>,
    peers: Mutex<Vec<SocketAddr>>,
    pub(crate) connects: AtomicUsize,
    /// The running builds have finished.
    pub(crate) done: AtomicBool,
    /// Latency per request in ms instead of [`RTT`] (0 = [`RTT`]).
    pub(crate) rtt_ms: std::sync::atomic::AtomicU64,
    /// Lines RUNNING's console has written past its usual text.
    pub(crate) grown: AtomicUsize,
}

impl Stand {
    pub(crate) fn count(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
}

fn log_of(n: u64, done: bool, grown: usize) -> String {
    let mut s = String::from("Started by user someone\n[Pipeline] Start of Pipeline\n[Pipeline] stage\n[Pipeline] { (Build)\n");
    for i in 0..200 {
        s.push_str(&format!("+ make step {i}\nok {i}\n"));
    }
    s.push_str("[Pipeline] }\n[Pipeline] // stage\n");
    if n == PAUSED && !done {
        s.push_str("[Pipeline] stage\n[Pipeline] { (Approve)\n[Pipeline] input\nDeploy to prod?\nProceed or Abort\n");
    } else {
        s.push_str("[Pipeline] End of Pipeline\nFinished: SUCCESS\n");
    }
    if n == RUNNING && !done {
        (0..grown).for_each(|i| s.push_str(&format!("grown line {i}\n")));
    }
    s
}

fn build_json(n: u64, done: bool) -> Value {
    let running = n >= PAUSED && !done;
    json!({
        "_class": "org.jenkinsci.plugins.workflow.job.WorkflowRun",
        "number": n, "building": running,
        "result": if running { Value::Null } else { json!("SUCCESS") },
        "timestamp": n * 1000, "duration": if running { 0 } else { n * 100 },
        "estimatedDuration": 5000, "displayName": format!("#{n}"),
        "actions": [{"_class": "hudson.model.CauseAction", "causes": [{"shortDescription": "Started by user someone"}]}],
        "artifacts": [{"fileName": "app.txt", "relativePath": "out/app.txt"}],
        "changeSets": [{"items": [{"commitId": "abc", "msg": "fix", "author": {"fullName": "Someone"}}]}]
    })
}

fn ok(body: String) -> Response {
    ([("content-type", "application/json")], body).into_response()
}

fn answer(method: &str, path: &str, query: &str, done: bool, grown: usize) -> Response {
    let build_json = |n| build_json(n, done);
    let not_found = || (axum::http::StatusCode::NOT_FOUND, "").into_response();
    let job = |name: &str| {
        json!({"_class": "org.jenkinsci.plugins.workflow.job.WorkflowJob", "name": name,
        "color": if done { "blue" } else { "blue_anime" }, "lastBuild": {"number": PAUSED, "building": !done, "timestamp": 1, "duration": 0}})
    };
    match path {
        "/api/json" => {
            return ok(json!({"jobs": [{"_class": "com.cloudbees.hudson.plugins.folder.Folder", "name": "team",
                "jobs": (0..40).map(|i| job(&if i == 0 { "app".to_string() } else { format!("svc{i}") })).collect::<Vec<_>>()}]})
            .to_string())
        }
        "/queue/api/json" => return ok(json!({"items": []}).to_string()),
        "/computer/api/json" => {
            return ok(json!({"busyExecutors": 1, "totalExecutors": 2, "computer": [
                {"displayName": "built-in", "offline": false, "numExecutors": 2, "idle": false, "assignedLabels": [], "executors": [], "oneOffExecutors": []}]})
            .to_string())
        }
        "/job/team/job/app/" => {
            return ([("content-type", "text/html")], "<html><a href=\"build?delay=0sec\">Build Now</a>".repeat(200)).into_response()
        }
        _ => {}
    }
    let Some(tail) = path.strip_prefix("/job/team/job/app/") else {
        return not_found();
    };
    if tail == "api/json" {
        if query.contains("tree=builds") {
            let list: Vec<Value> = (1..=RUNNING).rev().take(30).map(build_json).collect();
            return ok(json!({"builds": list}).to_string());
        }
        if query.contains("tree=property") {
            return ok(json!({"property": [{"parameterDefinitions": [{"name": "TARGET", "type": "StringParameterDefinition", "description": "", "defaultParameterValue": {"value": "dev"}}]}]}).to_string());
        }
        if query.contains("tree=lastBuild") {
            return ok(json!({"lastBuild": build_json(RUNNING)}).to_string());
        }
        if query.contains("tree=allBuilds") {
            let r = query
                .split('{')
                .nth(1)
                .and_then(|s| s.split('}').next())
                .unwrap_or("0,0");
            let (a, b) = r.split_once(',').unwrap();
            let (a, b): (usize, usize) = (a.parse().unwrap(), b.parse().unwrap());
            let list: Vec<Value> = (1..=RUNNING)
                .rev()
                .skip(a)
                .take(b - a)
                .map(build_json)
                .collect();
            return ok(json!({"allBuilds": list}).to_string());
        }
        return not_found();
    }
    let Some((n, what)) = tail.split_once('/') else {
        return not_found();
    };
    let Ok(n) = n.parse::<u64>() else {
        return not_found();
    };
    if n > RUNNING {
        return not_found();
    }
    let running = n >= PAUSED && !done;
    match what {
        "api/json" => ok(build_json(n).to_string()),
        "stages/tree" => {
            let mut stages = vec![
                json!({"id": "3", "name": "Build", "state": "SUCCESS", "startTimeMillis": 1, "totalDurationMillis": 5}),
            ];
            let state = match (running, n) {
                (false, _) => "SUCCESS",
                (true, PAUSED) => "PAUSED",
                _ => "RUNNING",
            };
            stages.push(json!({"id": "9", "name": "Deploy", "state": state, "startTimeMillis": 6, "totalDurationMillis": 7}));
            ok(json!({"data": {"stages": stages, "complete": !running}}).to_string())
        }
        "testReport/api/json" => {
            if query.contains("suites") {
                ok(json!({"suites": [{"cases": [{"className": "a.T", "name": "t", "status": "FAILED", "errorDetails": "boom"}]}]}).to_string())
            } else {
                ok(json!({"failCount": 1, "passCount": 9, "skipCount": 0}).to_string())
            }
        }
        "wfapi/pendingInputActions" => ok(if running && n == PAUSED {
            json!([{"id": "Approve1", "proceedText": "Proceed", "message": "Deploy to prod?", "inputs": [],
                "proceedUrl": format!("/job/team/job/app/{n}/wfapi/inputSubmit?inputId=Approve1"),
                "abortUrl": format!("/job/team/job/app/{n}/input/Approve1/abort")}])
        } else {
            json!([])
        }
        .to_string()),
        "logText/progressiveText" => {
            let log = log_of(n, done, grown);
            let start: usize = query.trim_start_matches("start=").parse().unwrap_or(0);
            let more = if running { "true" } else { "false" };
            let body = if method == "HEAD" {
                String::new()
            } else {
                log.get(start.min(log.len())..).unwrap_or("").to_string()
            };
            (
                [
                    ("x-text-size", log.len().to_string()),
                    ("x-more-data", more.to_string()),
                ],
                body,
            )
                .into_response()
        }
        _ => not_found(),
    }
}

/// Serve the stand-in on loopback; returns its port.
pub(crate) async fn stand(st: Arc<Stand>) -> u16 {
    let app = axum::Router::new().fallback(
        move |ConnectInfo(peer): ConnectInfo<SocketAddr>, req: Request| {
            let st = st.clone();
            async move {
                let fresh = {
                    let mut peers = st.peers.lock().unwrap();
                    let fresh = !peers.contains(&peer);
                    if fresh {
                        peers.push(peer);
                    }
                    fresh
                };
                if fresh {
                    st.connects.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(CONNECT).await;
                }
                let rtt = st.rtt_ms.load(Ordering::SeqCst);
                tokio::time::sleep(if rtt == 0 {
                    RTT
                } else {
                    Duration::from_millis(rtt)
                })
                .await;
                let (method, path, query) = (
                    req.method().to_string(),
                    req.uri().path().to_string(),
                    req.uri().query().unwrap_or("").to_string(),
                );
                st.seen
                    .lock()
                    .unwrap()
                    .push(format!("{method} {path}?{query}"));
                answer(
                    &method,
                    &path,
                    &query,
                    st.done.load(Ordering::SeqCst),
                    st.grown.load(Ordering::SeqCst),
                )
            }
        },
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
        .unwrap()
    });
    port
}

pub(crate) struct Rig {
    pub(crate) st: Arc<Stand>,
    pub(crate) keychain: Arc<SlowSecrets>,
    pub(crate) base: String,
    pub(crate) id: String,
    pub(crate) web: reqwest::Client,
}

pub(crate) async fn rig() -> Rig {
    let st = Arc::new(Stand::default());
    let port = stand(st.clone()).await;
    let keychain = Arc::new(SlowSecrets::default());
    let (base, id, _) = otto_with(port, keychain.clone()).await;
    let web = reqwest::Client::new();
    let r = web
        .post(format!("{base}/jenkins/pins"))
        .json(&json!({"controller": id, "job": "team/app"}))
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success());
    keychain.reads.store(0, Ordering::SeqCst);
    Rig {
        st,
        keychain,
        base,
        id,
        web,
    }
}

impl Rig {
    pub(crate) fn url(&self, route: &str) -> String {
        if route.starts_with('/') {
            format!("{}{route}", self.base)
        } else {
            format!("{}/jenkins/controllers/{}/{route}", self.base, self.id)
        }
    }

    /// GET a route: (ms, upstream requests, new connections, Keychain reads).
    pub(crate) async fn time(&self, route: &str) -> (u128, usize, usize, usize) {
        let (n0, c0, k0) = (
            self.st.count(),
            self.st.connects.load(Ordering::SeqCst),
            self.keychain.reads.load(Ordering::SeqCst),
        );
        let t = Instant::now();
        let r = self.web.get(self.url(route)).send().await.unwrap();
        assert!(r.status().is_success(), "{route}: {}", r.status());
        r.bytes().await.unwrap();
        (
            t.elapsed().as_millis(),
            self.st.count() - n0,
            self.st.connects.load(Ordering::SeqCst) - c0,
            self.keychain.reads.load(Ordering::SeqCst) - k0,
        )
    }
}

fn routes() -> Vec<(&'static str, String)> {
    let b = |n: u64, rest: &str| format!("build?job=team/app&number={n}{rest}");
    vec![
        ("pins tick", "/jenkins/pins?refresh=true".into()),
        ("jobs", "jobs".into()),
        ("status (strip)", "status?summary=true".into()),
        ("status (popover)", "status".into()),
        ("job", "job?job=team/app".into()),
        ("history (picker)", "history?job=team/app&limit=30".into()),
        (
            "history (tab)",
            "history?job=team/app&limit=50&stages=true".into(),
        ),
        (
            "build header (finished)",
            b(FINISHED, "&mode=header&tests=counts"),
        ),
        ("build stages (finished)", b(FINISHED, "&mode=stages")),
        ("build tests (finished)", b(FINISHED, "&mode=tests")),
        ("build extras (finished)", b(FINISHED, "&mode=extras")),
        ("build full (finished)", b(FINISHED, "")),
        ("build live (paused)", b(PAUSED, "&mode=live")),
        (
            "log outline (finished)",
            format!("log/outline?job=team/app&number={FINISHED}"),
        ),
        (
            "log lines (finished)",
            format!("log/lines?job=team/app&number={FINISHED}&tail=100"),
        ),
        (
            "log outline (paused)",
            format!("log/outline?job=team/app&number={PAUSED}"),
        ),
        (
            "log (legacy, finished)",
            format!("log?job=team/app&number={FINISHED}"),
        ),
    ]
}

/// The map: every read route cold (first call on a fresh daemon and
/// connection) and warm (the same call again), in ms and upstream requests.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn route_map() {
    let rig = rig().await;
    let mut out = String::from(
        "| route | cold ms | cold reqs | warm ms | warm reqs |\n|---|---|---|---|---|\n",
    );
    for (name, route) in routes() {
        let cold = rig.time(&route).await;
        let warm = rig.time(&route).await;
        out.push_str(&format!(
            "| {name} | {} | {} (+{} conn, {} keychain) | {} | {} |\n",
            cold.0, cold.1, cold.2, cold.3, warm.0, warm.1
        ));
    }
    // The page opening: the requests the UI sends at once on a cold daemon.
    let fresh = self::rig().await;
    let rig = fresh;
    let t = Instant::now();
    let open = [
        "jobs",
        "status?summary=true",
        "/jenkins/pins?refresh=true",
        "job?job=team/app",
        "history?job=team/app&limit=30",
    ];
    futures_util::future::join_all(open.iter().map(|r| rig.time(r))).await;
    out.push_str(&format!(
        "\npage open (5 concurrent reads, cold): {} ms, {} requests, {} connections, {} keychain reads\n",
        t.elapsed().as_millis(), rig.st.count(), rig.st.connects.load(Ordering::SeqCst), rig.keychain.reads.load(Ordering::SeqCst)
    ));
    eprintln!("{out}");
}

/// (1) The cold penalty: a page opening sends 5 reads at once; they read
/// the Keychain once, not once each (it was 5, serialized: +500 ms).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_page_opening_reads_the_keychain_once() {
    let rig = rig().await;
    let open = [
        "jobs",
        "status?summary=true",
        "/jenkins/pins?refresh=true",
        "job?job=team/app",
        "history?job=team/app&limit=30",
    ];
    futures_util::future::join_all(open.iter().map(|r| rig.time(r))).await;
    assert_eq!(rig.keychain.reads.load(Ordering::SeqCst), 1);
}

/// (3) A finished build, once read, is answered from memory: no request,
/// whatever view asks again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_finished_build_is_answered_from_memory() {
    let rig = rig().await;
    // The job view lists the build finished; every read after that is kept.
    rig.time("job?job=team/app").await;
    let b = |rest: &str| format!("build?job=team/app&number={FINISHED}{rest}");
    let views = [
        b("&mode=header&tests=counts"),
        b("&mode=stages"),
        b("&mode=tests"),
        b("&mode=extras"),
        b(""),
    ];
    for v in &views {
        rig.time(v).await;
    }
    for v in &views {
        let (ms, reqs, _, _) = rig.time(v).await;
        assert_eq!(reqs, 0, "{v}");
        assert!(ms <= 25, "{v}: {ms} ms");
    }
}

/// Identical reads in flight share one request (10 pages polling a build).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_reads_share_one_request() {
    let rig = rig().await;
    let live = format!("build?job=team/app&number={RUNNING}&mode=live");
    futures_util::future::join_all((0..10).map(|_| rig.time(&live))).await;
    assert_eq!(
        rig.st.count(),
        2,
        "detail + stages once: {:?}",
        rig.st.seen.lock().unwrap()
    );
}

/// (2) A build paused on input, its page open for 12 s (outline every
/// second, the live poll every 3 s): Jenkins is asked 6-7 times (the first
/// reads, the console's catch-up, and the live pair once its stages said
/// `paused`), not 20 as before.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paused_build_page_costs_jenkins_almost_nothing() {
    let rig = rig().await;
    let live = format!("build?job=team/app&number={PAUSED}&mode=live");
    let outline = format!("log/outline?job=team/app&number={PAUSED}");
    let t = Instant::now();
    for s in 0..12u64 {
        if s % 3 == 0 {
            rig.time(&live).await;
        }
        rig.time(&outline).await;
        tokio::time::sleep(Duration::from_secs(s + 1).saturating_sub(t.elapsed())).await;
    }
    let n = rig.st.count();
    assert!(n <= 8, "{n} requests: {:?}", rig.st.seen.lock().unwrap());
    let v: Value = rig
        .web
        .get(rig.url(&outline))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["poll_after_ms"], 15_000, "{v}");
}

/// A cached answer never hides a state change past its bound: a running
/// build that finishes shows finished within LIVE_TTL (1 s); its stages
/// and log too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_finished_run_shows_within_a_second() {
    let rig = rig().await;
    // The page's live poll reads with `fresh=1` (a plain read may be the saved copy).
    let live = format!("build?job=team/app&number={RUNNING}&mode=live&fresh=1");
    let v: Value = rig
        .web
        .get(rig.url(&live))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["detail"]["building"], true);
    rig.st.done.store(true, Ordering::SeqCst);
    tokio::time::sleep(Duration::from_millis(1100)).await;
    let v: Value = rig
        .web
        .get(rig.url(&live))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v["detail"]["building"], false, "{v}");
    assert_eq!(v["stages"]["stages"][1]["status"], "success", "{v}");
}

/// The answered inputs of a finished build are read from Jenkins once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_finished_builds_answered_inputs_are_read_once() {
    let rig = rig().await;
    rig.time("job?job=team/app").await; // lists #FINISHED as finished
    let route = format!("input/answered?job=team/app&number={FINISHED}");
    assert!(rig.time(&route).await.1 >= 1);
    assert_eq!(rig.time(&route).await.1, 0);
}

/// The pins tick answers what is cached without waiting for Jenkins; the
/// refresh it starts shows on the next tick.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_pins_tick_does_not_wait_for_jenkins() {
    let rig = rig().await;
    rig.time("job?job=team/app").await; // warm the client
    let (ms, _, _, _) = rig.time("/jenkins/pins?refresh=true").await;
    assert!(ms <= 25, "{ms} ms");
    tokio::time::sleep(Duration::from_millis(800)).await;
    let v: Value = rig
        .web
        .get(rig.url("/jenkins/pins?refresh=true"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v[0]["last_build"]["number"], RUNNING, "{v}");
}

/// The reads a page sends, each once the daemon has read it before: from
/// the saved copy (`otto_jenkins::kept`) at once, in this run and after a
/// restart. Delays per request are the owner's measured route p50s.
fn kept_routes() -> Vec<(&'static str, String, u64)> {
    let b = |rest: &str| format!("build?job=team/app&number={FINISHED}{rest}&kept=1");
    vec![
        ("jobs", "jobs?kept=1".into(), 318),
        ("job", "job?job=team/app&kept=1".into(), 311),
        ("status (strip)", "status?summary=true&kept=1".into(), 98),
        ("status (popover)", "status?kept=1".into(), 98),
        ("build header", b("&mode=header&tests=counts"), 99),
        ("build stages", b("&mode=stages"), 99),
        ("build tests", b("&mode=tests"), 99),
        ("build changes", b("&mode=extras"), 99),
        ("build full", b(""), 99),
        (
            "log outline",
            format!("log/outline?job=team/app&number={FINISHED}&kept=1"),
            85,
        ),
        (
            "input answered",
            format!("input/answered?job=team/app&number={FINISHED}&kept=1"),
            114,
        ),
        ("pins", "/jenkins/pins?refresh=true&kept=1".into(), 254),
    ]
}

/// GET `route`: (ms, upstream requests until the answer, the
/// `X-Otto-Refreshing` header was set, body).
async fn read(rig: &Rig, route: &str) -> (u128, usize, bool, Value) {
    let n0 = rig.st.count();
    let t = Instant::now();
    let r = rig.web.get(rig.url(route)).send().await.unwrap();
    assert!(r.status().is_success(), "{route}: {}", r.status());
    let refreshing = r.headers().get("x-otto-refreshing").is_some();
    let v: Value = r.json().await.unwrap();
    (t.elapsed().as_millis(), rig.st.count() - n0, refreshing, v)
}

/// Every read route, read once, answers in under 20 ms without asking
/// Jenkins on the request path: again in this run (past the memo's TTL),
/// and after a restart (all memory dropped). A finished build's reads ask
/// Jenkins nothing at all, not even behind. `--nocapture` prints the table.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_view_read_before_answers_at_once_even_after_a_restart() {
    if !crate::cache_reset_child("perf::a_view_read_before_answers_at_once_even_after_a_restart") {
        return;
    }
    let rig = rig().await;
    // The page opens on the job first (its list says #FINISHED is finished).
    read(&rig, "job?job=team/app").await;
    let mut table = String::from(
        "| route | delay ms | first read ms (reqs) | again ms (reqs) | after restart ms (reqs) |\n|---|---|---|---|---|\n",
    );
    let mut cold = Vec::new();
    for (name, route, delay) in kept_routes() {
        rig.st.rtt_ms.store(delay, Ordering::SeqCst);
        cold.push((name, read(&rig, &route).await));
    }
    // Past every memo TTL (the job tree's is 5 s), refreshes landed.
    tokio::time::sleep(Duration::from_millis(5_500)).await;
    let mut again = Vec::new();
    for (_, route, delay) in kept_routes() {
        rig.st.rtt_ms.store(delay, Ordering::SeqCst);
        again.push(read(&rig, &route).await);
    }
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    otto_jenkins::forget_memory();
    // A restart reads the token from the Keychain once (not Jenkins).
    rig.keychain.reads.store(0, Ordering::SeqCst);
    let n0 = rig.st.count();
    let mut failed = Vec::new();
    for (i, (name, route, delay)) in kept_routes().into_iter().enumerate() {
        rig.st.rtt_ms.store(delay, Ordering::SeqCst);
        let after = read(&rig, &route).await;
        let (c, a) = (&cold[i].1, &again[i]);
        table.push_str(&format!(
            "| {name} | {delay} | {} ({}) | {} ({}) | {} ({}) |\n",
            c.0, c.1, a.0, a.1, after.0, after.1
        ));
        // The first read after a restart also waits for the Keychain.
        let budget = if i == 0 {
            20 + KEYCHAIN.as_millis()
        } else {
            20
        };
        for (when, (ms, reqs, _, _)) in [("again", a), ("after restart", &after)] {
            if *reqs != 0 || *ms >= budget {
                failed.push(format!("{name} {when}: {ms} ms, {reqs} requests"));
            }
        }
    }
    tokio::time::sleep(Duration::from_millis(1_000)).await;
    eprintln!("{table}");
    assert!(failed.is_empty(), "{failed:#?}\n{table}");
    assert_eq!(rig.keychain.reads.load(Ordering::SeqCst), 1);
    // Behind the answers only the changing reads (tree, list, status) were
    // refreshed; nothing of the finished build was asked again.
    let seen = rig.st.seen.lock().unwrap()[n0..].to_vec();
    assert!(
        seen.iter().all(|s| !s.contains(&format!("/{FINISHED}/"))),
        "{seen:#?}"
    );
}

/// `fresh=1` waits for Jenkins and returns what changed; the `kept=1` read
/// answered the saved copy and said a refresh runs behind.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fresh_waits_for_jenkins_and_returns_the_new_answer() {
    if !crate::cache_reset_child("perf::fresh_waits_for_jenkins_and_returns_the_new_answer") {
        return;
    }
    let rig = rig().await;
    let (_, _, _, v) = read(&rig, "jobs").await;
    assert_eq!(v[0]["children"][0]["color"], "blue_anime", "{v}");
    // The copy is saved behind the answer: let it land before the restart.
    tokio::time::sleep(Duration::from_millis(300)).await;
    rig.st.done.store(true, Ordering::SeqCst);
    otto_jenkins::forget_memory();
    let (ms, reqs, refreshing, v) = read(&rig, "jobs?kept=1").await;
    assert!(
        refreshing && reqs == 0 && ms < 20 + KEYCHAIN.as_millis(),
        "{ms} ms {reqs}"
    );
    assert_eq!(v[0]["children"][0]["color"], "blue_anime", "the saved copy");
    let (ms, _, refreshing, v) = read(&rig, "jobs?fresh=1").await;
    assert!(!refreshing && ms >= RTT.as_millis(), "{ms} ms");
    assert_eq!(v[0]["children"][0]["color"], "blue", "{v}");
}

/// The page the owner lands on: a build waiting for input. After a restart
/// its header, input card and answered inputs answer from the saved copy at
/// once (refreshed behind); `fresh=1` returns what Jenkins says now; and a
/// stale copy saying "waiting" can never submit: the action reads live.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_paused_build_answers_at_once_after_a_restart_and_acts_only_live() {
    if !crate::cache_reset_child(
        "perf::a_paused_build_answers_at_once_after_a_restart_and_acts_only_live",
    ) {
        return;
    }
    let rig = rig().await;
    let header = format!("build?job=team/app&number={PAUSED}&mode=header&tests=counts&kept=1");
    let views = [
        header.clone(),
        format!("input?job=team/app&number={PAUSED}&kept=1"),
        format!("input/answered?job=team/app&number={PAUSED}&kept=1"),
    ];
    for v in &views {
        read(&rig, v).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    otto_jenkins::forget_memory();
    let mut card = Value::Null;
    for (i, v) in views.iter().enumerate() {
        let (ms, reqs, refreshing, body) = read(&rig, v).await;
        // The first read after a restart also waits for the Keychain.
        let budget = if i == 0 {
            20 + KEYCHAIN.as_millis()
        } else {
            20
        };
        assert!(reqs == 0 && ms < budget, "{v}: {ms} ms, {reqs} requests");
        assert!(
            refreshing,
            "{v}: a running build's copy is refreshed behind"
        );
        if i == 1 {
            card = body;
        }
    }
    assert_eq!(card["inputs"][0]["id"], "Approve1", "{card}");
    // Jenkins moves on (the step was answered there, the build finished),
    // past the memo's bound on the refreshes behind (`LIVE_TTL`).
    tokio::time::sleep(Duration::from_millis(1_100)).await;
    rig.st.done.store(true, Ordering::SeqCst);
    let (ms, _, refreshing, v) = read(&rig, &format!("{header}&fresh=1")).await;
    assert!(!refreshing && ms >= RTT.as_millis(), "{ms} ms");
    assert_eq!(v["detail"]["building"], false, "{v}");
    // The card's `kept=1` read may still be the copy; Approve acts on Jenkins' own read.
    let r = rig
        .web
        .post(rig.url("input/proceed"))
        .json(&json!({"job": "team/app", "number": PAUSED, "input_id": "Approve1", "confirm_name": "team/app"}))
        .send()
        .await
        .unwrap();
    assert!(!r.status().is_success(), "{}", r.status());
    let seen = rig.st.seen.lock().unwrap().clone();
    assert!(seen.iter().all(|s| !s.starts_with("POST")), "{seen:#?}");
}

/// A saved answer is only served to the identity that read it: another
/// user (another token) on the same controller URL asks Jenkins itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_saved_answer_is_never_served_to_another_identity() {
    if !crate::cache_reset_child("perf::a_saved_answer_is_never_served_to_another_identity") {
        return;
    }
    let st = Arc::new(Stand::default());
    let port = stand(st.clone()).await;
    let (base, id, ctx) = otto_with(port, Arc::new(SlowSecrets::default())).await;
    let other = otto_jenkins::controllers::create(
        &ctx,
        &"u1".to_string(),
        otto_jenkins::CreateControllerReq {
            name: "ci-other".into(),
            url: format!("http://127.0.0.1:{port}/"),
            username: "someone-else".into(),
            token: "other-token".into(),
            allow_private: Some(true),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let web = reqwest::Client::new();
    let get = |cid: String| {
        let (web, base) = (web.clone(), base.clone());
        async move {
            let r = web
                .get(format!("{base}/jenkins/controllers/{cid}/jobs?kept=1"))
                .send()
                .await
                .unwrap();
            let refreshing = r.headers().get("x-otto-refreshing").is_some();
            assert!(r.status().is_success());
            refreshing
        }
    };
    get(id.clone()).await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    otto_jenkins::forget_memory();
    let n0 = st.count();
    assert!(
        !get(other.id.clone()).await,
        "no saved copy for another identity"
    );
    assert_eq!(st.count() - n0, 1, "the other identity asked Jenkins");
    otto_jenkins::forget_memory();
    let n0 = st.count();
    assert!(get(id).await, "the reader's own copy");
    assert_eq!(st.count() - n0, 0);
}

/// A saved copy that may be old goes only to a client that asks for it
/// (`kept=1`, the UI's paint reads). Once Jenkins moved on (the running and
/// the paused build finished), a plain read of the jobs tree, the job, the
/// paused build's header, its pending input and the agent tool
/// `otto.jenkins_get_build`'s self-call asks Jenkins and shows the new state;
/// `kept=1` answers the copy at once, marked; `kept=1&fresh=1` asks Jenkins.
/// A finished build's copy can't be old: a plain read gets it with no request.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_a_kept_read_gets_a_copy_that_may_be_old() {
    if !crate::cache_reset_child("perf::only_a_kept_read_gets_a_copy_that_may_be_old") {
        return;
    }
    type State = fn(&Value) -> Value;
    let rig = rig().await;
    // The exact path `otto_mcp::outward::jenkins::route_for("jenkins_get_build")`
    // builds (asserted in otto-mcp), `/api/v1` stripped: no `kept=1` on it.
    let tool = format!(
        "/jenkins/controllers/{}/build?job=team%2Fapp&number={PAUSED}",
        rig.id
    );
    let views: [(&str, String, State); 5] = [
        ("jobs", "jobs?".into(), |v| {
            v[0]["children"][0]["color"].clone()
        }),
        ("job", "job?job=team/app".into(), |v| {
            v["builds"][0]["building"].clone()
        }),
        (
            "header",
            format!("build?job=team/app&number={PAUSED}&mode=header&tests=counts"),
            |v| v["detail"]["building"].clone(),
        ),
        (
            "input",
            format!("input?job=team/app&number={PAUSED}"),
            |v| v["inputs"].clone(),
        ),
        ("agent tool", tool, |v| v["detail"]["building"].clone()),
    ];
    let with = |route: &str, flags: &str| match flags {
        "" => route.to_string(),
        _ => format!("{route}&{flags}"),
    };
    let sealed = format!("build?job=team/app&number={FINISHED}&mode=header&tests=counts");
    // The job list says #FINISHED is finished: its header is kept immutable.
    read(&rig, "job?job=team/app").await;
    read(&rig, &sealed).await;
    let mut old = Vec::new();
    for (_, route, state) in &views {
        old.push(state(&read(&rig, route).await.3));
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    rig.st.done.store(true, Ordering::SeqCst);

    // `kept=1`: the copy at once, marked (the first read also waits for the Keychain).
    otto_jenkins::forget_memory();
    for (i, ((name, route, state), was)) in views.iter().zip(&old).enumerate() {
        let (ms, reqs, refreshing, v) = read(&rig, &with(route, "kept=1")).await;
        let budget = 20 + if i == 0 { KEYCHAIN.as_millis() } else { 0 };
        assert!(
            refreshing && reqs == 0 && ms < budget,
            "{name}: {ms} ms, {reqs} requests"
        );
        assert_eq!(&state(&v), was, "{name}: the copy");
    }
    tokio::time::sleep(Duration::from_millis(300)).await;

    // Plain and `kept=1&fresh=1`: Jenkins, now.
    for flags in ["", "kept=1&fresh=1"] {
        otto_jenkins::forget_memory();
        for ((name, route, state), was) in views.iter().zip(&old) {
            let (ms, reqs, refreshing, v) = read(&rig, &with(route, flags)).await;
            assert!(
                !refreshing && reqs > 0 && ms >= RTT.as_millis(),
                "{name} [{flags}]: {ms} ms, {reqs} requests"
            );
            assert_ne!(&state(&v), was, "{name} [{flags}]: Jenkins' answer {v}");
        }
    }

    otto_jenkins::forget_memory();
    let (_, reqs, refreshing, v) = read(&rig, &sealed).await;
    assert!(reqs == 0 && !refreshing, "a sealed build: {reqs} requests");
    assert_eq!(v["detail"]["building"], false, "{v}");
}

/// A running build's log, held in memory with its read due: the build
/// page's first outline read (`kept=1`) answers what it has without asking
/// Jenkins, which is read once behind it; a plain read waits for Jenkins as
/// before, and the new line is in the next poll after the paint.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_kept_outline_answers_at_once_and_reads_jenkins_behind() {
    let rig = rig().await;
    let outline = format!("log/outline?job=team/app&number={RUNNING}");
    let kept = format!("{outline}&kept=1");
    let (_, reqs, _, first) = read(&rig, &outline).await;
    assert_eq!(reqs, 1, "the first read waits for Jenkins");
    // The console grew: the read is due (the last one brought new bytes).
    rig.st.grown.store(1, Ordering::SeqCst);
    let n0 = rig.st.count();
    let (ms, reqs, refreshing, painted) = read(&rig, &kept).await;
    assert!(
        refreshing && reqs == 0 && ms < RTT.as_millis(),
        "kept=1: {ms} ms, {reqs} requests"
    );
    assert_eq!(painted["lines"], first["lines"], "what it had");
    tokio::time::sleep(RTT * 4).await;
    assert_eq!(rig.st.count() - n0, 1, "one read behind");
    // The next poll is plain: it waits for Jenkins as before, with the new line.
    rig.st.grown.store(2, Ordering::SeqCst);
    let (ms, reqs, refreshing, next) = read(&rig, &outline).await;
    assert!(
        !refreshing && reqs == 1 && ms >= RTT.as_millis(),
        "plain: {ms} ms, {reqs} requests"
    );
    let lines = |v: &Value| v["lines"].as_u64().unwrap();
    assert_eq!(lines(&next), lines(&first) + 2, "{next}");
}
