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
}

impl Stand {
    pub(crate) fn count(&self) -> usize {
        self.seen.lock().unwrap().len()
    }
}

fn log_of(n: u64, done: bool) -> String {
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

fn answer(method: &str, path: &str, query: &str, done: bool) -> Response {
    let build_json = |n| build_json(n, done);
    let not_found = || (axum::http::StatusCode::NOT_FOUND, "").into_response();
    let job = |name: &str| {
        json!({"_class": "org.jenkinsci.plugins.workflow.job.WorkflowJob", "name": name,
        "color": "blue_anime", "lastBuild": {"number": PAUSED, "building": true, "timestamp": 1, "duration": 0}})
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
        "logText/progressiveText" => {
            let log = log_of(n, done);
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
                tokio::time::sleep(RTT).await;
                let (method, path, query) = (
                    req.method().to_string(),
                    req.uri().path().to_string(),
                    req.uri().query().unwrap_or("").to_string(),
                );
                st.seen
                    .lock()
                    .unwrap()
                    .push(format!("{method} {path}?{query}"));
                answer(&method, &path, &query, st.done.load(Ordering::SeqCst))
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
    let live = format!("build?job=team/app&number={RUNNING}&mode=live");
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
