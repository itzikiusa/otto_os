//! Build facts, history, search, pins and the "search all jobs" fill against
//! a stand-in controller (`routes.rs`'s harness): the version pattern on real
//! shapes, the refresh rule (a finished build is fetched once), paging,
//! search and request counts.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::routes::{fake, http, otto, Fake};

/// One stand-in job: builds 1..=`newest`, the `running` ones still building.
#[derive(Default)]
struct Job {
    newest: u64,
    running: Vec<u64>,
    /// How often each build's facts were served.
    served: HashMap<u64, usize>,
}

fn build_json(n: u64, running: bool) -> Value {
    json!({
        "_class": "org.jenkinsci.plugins.workflow.job.WorkflowRun",
        "number": n,
        "result": if running { Value::Null } else if n.is_multiple_of(5) { json!("FAILURE") } else { json!("SUCCESS") },
        "building": running,
        "timestamp": n * 1000,
        "duration": n * 100,
        "displayName": format!("#{n} - release/1.0.{} [abc{n:04}] by someone", n % 3),
        "actions": [
            {"_class": "hudson.model.CauseAction", "causes": [
                {"shortDescription": "Started by user", "userId": format!("p{}", n % 2), "userName": format!("Person {}", n % 2)}]},
            {"_class": "hudson.model.ParametersAction", "parameters": [
                {"_class": "hudson.model.StringParameterValue", "name": "TARGET", "value": format!("env-{n}")}]}
        ]
    })
}

/// The `{from,to}` of a tree query.
fn range(line: &str) -> (usize, usize) {
    let r = line
        .split('{')
        .nth(1)
        .and_then(|s| s.split('}').next())
        .unwrap_or("0,0");
    let (a, b) = r.split_once(',').unwrap();
    (a.parse().unwrap(), b.parse().unwrap())
}

/// Requests in flight now and at most, and answered; each answer takes `delay`.
#[derive(Default)]
struct Meter {
    live: AtomicUsize,
    peak: AtomicUsize,
    done: AtomicUsize,
    delay: Duration,
}

async fn jenkins(jobs: Arc<Mutex<HashMap<String, Job>>>) -> Fake {
    jenkins_metered(jobs, Arc::default()).await
}

/// A controller with the given jobs (name → job), answering lastBuild,
/// allBuilds ranges, single builds, Graph View stages and the job tree.
async fn jenkins_metered(jobs: Arc<Mutex<HashMap<String, Job>>>, meter: Arc<Meter>) -> Fake {
    crate::routes::fake_async(move |line| {
        let (jobs, meter) = (jobs.clone(), meter.clone());
        async move {
            let now = meter.live.fetch_add(1, Ordering::SeqCst) + 1;
            meter.peak.fetch_max(now, Ordering::SeqCst);
            // Model network delay without blocking the runtime serving Otto.
            if !meter.delay.is_zero() {
                tokio::time::sleep(meter.delay).await;
            }
            let reply = answer(&jobs, &line);
            meter.live.fetch_sub(1, Ordering::SeqCst);
            meter.done.fetch_add(1, Ordering::SeqCst);
            reply
        }
    })
    .await
}

fn answer(jobs: &Mutex<HashMap<String, Job>>, line: &str) -> Vec<u8> {
    {
        let path = line.split_whitespace().nth(1).unwrap_or_default();
        let mut jobs = jobs.lock().unwrap();
        if path.starts_with("/api/json?tree=jobs") {
            let list: Vec<Value> = jobs
                .iter()
                .map(|(name, j)| {
                    json!({"_class": "org.jenkinsci.plugins.workflow.job.WorkflowJob", "name": name,
                    "lastBuild": {"number": j.newest, "building": j.running.contains(&j.newest)}})
                })
                .collect();
            return http("200 OK", "", json!({"jobs": list}).to_string().as_bytes());
        }
        let Some(rest) = path.strip_prefix("/job/") else {
            return http("404 Not Found", "", b"");
        };
        let (name, tail) = rest.split_once('/').unwrap();
        let Some(job) = jobs.get_mut(name) else {
            return http("404 Not Found", "", b"");
        };
        if tail.starts_with("api/json?tree=lastBuild") {
            return http(
                "200 OK",
                "",
                json!({"lastBuild": build_json(job.newest, job.running.contains(&job.newest))})
                    .to_string()
                    .as_bytes(),
            );
        }
        if tail.starts_with("api/json?tree=allBuilds") {
            let (from, to) = range(tail);
            let numbers: Vec<u64> = (1..=job.newest).rev().skip(from).take(to - from).collect();
            let list: Vec<Value> = numbers
                .iter()
                .map(|n| {
                    *job.served.entry(*n).or_default() += 1;
                    build_json(*n, job.running.contains(n))
                })
                .collect();
            return http(
                "200 OK",
                "",
                json!({"allBuilds": list}).to_string().as_bytes(),
            );
        }
        let (number, what) = tail.split_once('/').unwrap();
        let n: u64 = number.parse().unwrap();
        if what.starts_with("api/json") {
            *job.served.entry(n).or_default() += 1;
            return http(
                "200 OK",
                "",
                build_json(n, job.running.contains(&n))
                    .to_string()
                    .as_bytes(),
            );
        }
        if what.starts_with("stages/tree") {
            let failed = n.is_multiple_of(5);
            let body = json!({"data": {"stages": [
                {"id": "1", "name": "Build", "state": "SUCCESS", "startTimeMillis": 1, "totalDurationMillis": 5},
                {"id": "2", "name": "Test", "state": if failed { "FAILED" } else { "SUCCESS" }, "startTimeMillis": 6, "totalDurationMillis": 7}]}});
            return http("200 OK", "", body.to_string().as_bytes());
        }
        http("404 Not Found", "", b"")
    }
}

fn jobs_with(list: &[(&str, u64, &[u64])]) -> Arc<Mutex<HashMap<String, Job>>> {
    Arc::new(Mutex::new(
        list.iter()
            .map(|(name, newest, running)| {
                (
                    name.to_string(),
                    Job {
                        newest: *newest,
                        running: running.to_vec(),
                        ..Job::default()
                    },
                )
            })
            .collect(),
    ))
}

async fn get(url: String) -> Value {
    let r = reqwest::get(&url).await.unwrap();
    assert!(r.status().is_success(), "{url}: {}", r.status());
    r.json().await.unwrap()
}

/// Requests the controller saw since the last call.
fn take(j: &Fake) -> Vec<String> {
    std::mem::take(&mut *j.seen.lock().unwrap())
}

#[tokio::test]
async fn a_finished_build_is_fetched_once_and_a_quiet_refresh_costs_one_request() {
    let jobs = jobs_with(&[("api", 70, &[70])]);
    let j = jenkins(jobs.clone()).await;
    let (base, _id, _) = otto(j.port).await;
    // Addressed by name: "ci" is the controller's name.
    let h = format!("{base}/jenkins/controllers/ci/history?job=api");

    let v = get(format!("{h}&refresh=true")).await;
    let seen = take(&j);
    assert_eq!(seen.len(), 1, "one page: {seen:?}");
    assert!(
        seen[0].contains("allBuilds[") && seen[0].contains("{0,50}"),
        "{seen:?}"
    );
    assert_eq!(v["rows"].as_array().unwrap().len(), 30);
    assert_eq!(v["rows"][0]["number"], 70);
    assert_eq!(v["rows"][0]["building"], true);
    assert_eq!(v["rows"][1]["version"], "1.0.0", "#69 - release/1.0.0");
    assert_eq!(v["rows"][1]["commit"], "abc0069");
    assert_eq!(v["rows"][1]["started_by"], "Person 1");
    assert_eq!(v["total"], 50);
    assert_eq!(v["more_in_jenkins"], true);
    assert_eq!(v["summary"]["builds"], 30);

    // Within 15 s and not forced: answered from the cache.
    get(h.clone()).await;
    assert!(take(&j).is_empty());

    // Forced, nothing new: lastBuild alone (it reads the running #70 whole).
    get(format!("{h}&refresh=true&fresh=1")).await;
    let seen = take(&j);
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert!(
        seen[0].contains("lastBuild[number,result,building"),
        "{seen:?}"
    );

    // #70 finished, #71 started: lastBuild + one page back to #70.
    {
        let mut js = jobs.lock().unwrap();
        let a = js.get_mut("api").unwrap();
        a.newest = 71;
        a.running = vec![71];
    }
    let v = get(format!("{h}&refresh=true&fresh=1")).await;
    let seen = take(&j);
    assert_eq!(seen.len(), 2, "{seen:?}");
    assert!(seen[1].contains("{0,2}"), "{seen:?}");
    assert_eq!(v["rows"][0]["number"], 71);
    assert_eq!(
        (
            v["rows"][1]["result"].as_str(),
            v["rows"][1]["building"].as_bool()
        ),
        (Some("FAILURE"), Some(false))
    );
    jobs.lock().unwrap().get_mut("api").unwrap().running.clear();
    get(format!("{h}&refresh=true&fresh=1")).await;
    assert_eq!(take(&j).len(), 1, "lastBuild alone: it carries #71");
    get(format!("{h}&refresh=true&fresh=1")).await;
    assert_eq!(take(&j).len(), 1, "everything finished: one request");

    // Paging past the cache reads the older builds once, then Jenkins is out.
    let v = get(format!("{h}&offset=50&limit=30")).await;
    assert_eq!(take(&j).len(), 1);
    let rows = v["rows"].as_array().unwrap();
    assert_eq!(
        (
            rows.len(),
            rows[0]["number"].as_u64(),
            rows[20]["number"].as_u64()
        ),
        (21, Some(21), Some(1))
    );
    assert_eq!(v["total"], 71);
    assert_eq!(v["more_in_jenkins"], false);
    get(format!("{h}&offset=50&limit=30")).await;
    assert!(
        take(&j).is_empty(),
        "the cache holds every build Jenkins kept"
    );

    // Every finished build was served exactly once; the running ones until they finished.
    let served = jobs.lock().unwrap().get("api").unwrap().served.clone();
    for n in 1..=69 {
        assert_eq!(served.get(&n), Some(&1), "#{n}: {served:?}");
    }
    assert_eq!(served.get(&70), Some(&2));

    // Filters and paging run on the cache.
    let v = get(format!("{h}&result=failure&limit=3")).await;
    assert_eq!(v["total"], 14, "#5, #10, … #70");
    assert_eq!(v["next_offset"], 3);
    assert_eq!(v["rows"][0]["number"], 70);
    let v = get(format!("{h}&q=env-69")).await;
    assert_eq!(v["total"], 1);
    assert!(take(&j).is_empty(), "filters never fetch older pages");
}

/// GET `url`: (ms, the answer, whether a refresh runs behind it).
async fn timed(url: &str) -> (u128, Value, bool) {
    let t = Instant::now();
    let r = reqwest::get(url).await.unwrap();
    assert!(r.status().is_success(), "{url}: {}", r.status());
    let behind = r.headers().get("x-otto-refreshing").is_some();
    let v = r.json().await.unwrap();
    (t.elapsed().as_millis(), v, behind)
}

/// The History tab against a controller that takes 100 ms an answer and a
/// Keychain that takes 100 ms a read: a job Otto never read shows after one
/// request; a job it read answers from the cache without waiting on either,
/// also after its in-memory state is gone; one new build costs one build's
/// read; rows read under another Jenkins user are never served.
#[tokio::test]
async fn history_opens_at_once_and_reads_only_what_is_new() {
    if !crate::cache_reset_child("facts::history_opens_at_once_and_reads_only_what_is_new") {
        return;
    }
    let jobs = jobs_with(&[("api", 60, &[])]);
    let meter = Arc::new(Meter {
        delay: Duration::from_millis(100),
        ..Meter::default()
    });
    let j = jenkins_metered(jobs.clone(), meter.clone()).await;
    let keychain = Arc::new(crate::perf::SlowSecrets::default());
    let (base, id, _) = crate::routes::otto_with(j.port, keychain.clone()).await;
    // The UI's reads (`getKept`): only they may get the kept rows at once.
    let h = format!("{base}/jenkins/controllers/{id}/history?job=api&kept=1");
    let tab = format!("{h}&limit=50&stages=true");
    let picker = format!("{h}&limit=30&refresh=true");
    let lists = |seen: &[String]| {
        seen.iter()
            .filter(|l| !l.contains("stages/tree"))
            .cloned()
            .collect::<Vec<_>>()
    };

    // First open (the picker and the tab at once): one request before the rows show.
    let (a, b) = tokio::join!(timed(&picker), timed(&tab));
    let done = meter.done.load(Ordering::SeqCst);
    eprintln!(
        "first open: picker {} ms, tab {} ms, {done} upstream request(s) answered",
        a.0, b.0
    );
    assert_eq!(done, 1, "{:?}", take(&j));
    assert_eq!(lists(&take(&j)).len(), 1);
    assert_eq!(b.1["rows"].as_array().unwrap().len(), 50);
    assert!(b.2, "the stage ticks are read behind");
    let v = get(format!("{tab}&fresh=1")).await;
    assert_eq!(
        v["rows"][49]["stages"][0]["name"], "Build",
        "fresh waits for them"
    );
    take(&j);

    // A re-open: the cache answers without waiting on the 100 ms upstream or
    // 100 ms Keychain; the forced refresh runs behind.
    let (ms, v, behind) = timed(&picker).await;
    eprintln!("re-open: {ms} ms");
    assert!(ms < 80 && behind, "{ms} ms");
    assert_eq!(v["rows"][0]["number"], 60);
    let (ms, _, _) = timed(&tab).await;
    assert!(ms < 80, "{ms} ms");
    get(format!("{picker}&fresh=1")).await;
    let seen = lists(&take(&j));
    assert!(
        seen.len() == 1 && seen[0].contains("lastBuild["),
        "{seen:?}"
    );

    // One new build finished upstream: the refresh reads that build alone.
    jobs.lock().unwrap().get_mut("api").unwrap().newest = 61;
    let (ms, v, behind) = timed(&picker).await;
    assert!(ms < 80 && behind, "{ms} ms");
    assert_eq!(v["rows"][0]["number"], 60, "the kept rows at once");
    let v = get(format!("{tab}&fresh=1")).await;
    assert_eq!(v["rows"][0]["number"], 61);
    let seen = take(&j);
    assert_eq!(lists(&seen).len(), 1, "the probe carries #61: {seen:?}");
    assert!(lists(&seen)[0].contains("lastBuild["), "{seen:?}");
    assert_eq!(served(&jobs, 61), 0, "no page read for it");

    // In-memory state gone (token, HTTP client and answer caches): still no wait.
    let web = reqwest::Client::new();
    let patch = |body: Value| {
        web.patch(format!("{base}/jenkins/controllers/{id}"))
            .json(&body)
            .send()
    };
    assert!(patch(json!({"color": "blue"}))
        .await
        .unwrap()
        .status()
        .is_success());
    otto_jenkins::client::forget_changing("");
    let k0 = keychain.reads.load(Ordering::SeqCst);
    let (ms, v, _) = timed(&picker).await;
    eprintln!("after dropping in-memory state: {ms} ms");
    assert!(ms < 80, "{ms} ms");
    assert_eq!(v["rows"][0]["number"], 61);
    let (ms, _, behind) = timed(&tab).await;
    assert!(ms < 80 && behind, "{ms} ms: joins the picker's refresh");
    assert_eq!(
        keychain.reads.load(Ordering::SeqCst),
        k0,
        "the request path read no token"
    );
    get(format!("{picker}&fresh=1")).await;
    take(&j);

    // Another Jenkins user on the controller: the kept rows are not theirs.
    assert!(patch(json!({"username": "someone-else"}))
        .await
        .unwrap()
        .status()
        .is_success());
    let v = get(format!("{base}/jenkins/search?q=env-60")).await;
    assert_eq!(v["total"], 0, "{v}");
    let p = get(format!("{base}/jenkins/pins")).await;
    assert_eq!(p, json!([]));
    meter.done.store(0, Ordering::SeqCst);
    let (_, v, _) = timed(&picker).await;
    assert_eq!(
        meter.done.load(Ordering::SeqCst),
        1,
        "read again, as a first open"
    );
    assert_eq!(v["rows"][0]["number"], 61);
    assert_eq!(
        get(format!("{base}/jenkins/search?q=env-60")).await["total"],
        1
    );
}

/// The before/after table of the History tab (`--nocapture`, no
/// assertions, so it runs on old code too): ms until the rows show, and the
/// upstream requests answered by then / in all once the work behind settled.
#[tokio::test(flavor = "multi_thread", worker_threads = 16)]
async fn history_route_map() {
    if !crate::cache_reset_child("facts::history_route_map") {
        return;
    }
    let jobs = jobs_with(&[("api", 60, &[])]);
    let meter = Arc::new(Meter {
        delay: Duration::from_millis(100),
        ..Meter::default()
    });
    let j = jenkins_metered(jobs.clone(), meter.clone()).await;
    let keychain = Arc::new(crate::perf::SlowSecrets::default());
    let (base, id, _) = crate::routes::otto_with(j.port, keychain.clone()).await;
    let h = format!("{base}/jenkins/controllers/{id}/history?job=api&kept=1");
    let (tab, picker) = (
        format!("{h}&limit=50&stages=true"),
        format!("{h}&limit=30&refresh=true"),
    );
    let mut out = String::from("| step | ms until rows | upstream before rows | upstream in all | Keychain reads before rows |\n|---|---|---|---|---|\n");
    let mut row = |step: &str, ms: u128, k0: usize| {
        let before = meter.done.load(Ordering::SeqCst);
        let kc = keychain.reads.load(Ordering::SeqCst) - k0;
        std::thread::sleep(Duration::from_millis(1500));
        let all = take(&j).len();
        meter.done.store(0, Ordering::SeqCst);
        out.push_str(&format!("| {step} | {ms} | {before} | {all} | {kc} |\n"));
    };
    let t = Instant::now();
    tokio::join!(timed(&picker), timed(&tab));
    row("first open (picker + tab)", t.elapsed().as_millis(), 0);
    let k0 = keychain.reads.load(Ordering::SeqCst);
    let t = Instant::now();
    tokio::join!(timed(&picker), timed(&tab));
    row("re-open", t.elapsed().as_millis(), k0);
    jobs.lock().unwrap().get_mut("api").unwrap().newest = 61;
    tokio::time::sleep(FRESH).await;
    let k0 = keychain.reads.load(Ordering::SeqCst);
    let t = Instant::now();
    tokio::join!(timed(&picker), timed(&tab));
    row("re-open, one new build", t.elapsed().as_millis(), k0);
    let web = reqwest::Client::new();
    web.patch(format!("{base}/jenkins/controllers/{id}"))
        .json(&json!({"color": "blue"}))
        .send()
        .await
        .unwrap();
    otto_jenkins::client::forget_changing("");
    let k0 = keychain.reads.load(Ordering::SeqCst);
    let t = Instant::now();
    tokio::join!(timed(&picker), timed(&tab));
    row(
        "re-open after dropping in-memory state",
        t.elapsed().as_millis(),
        k0,
    );
    eprintln!("{out}");
}

/// Not used: the forced `refresh=true` of the picker skips the 15 s window.
const FRESH: Duration = Duration::ZERO;

/// Live, against `dev/jenkins-sandbox` (skips without it): a counting proxy
/// in front of the real Jenkins (as the reader) shows a first History open
/// of `acme/shop-build` is ONE request, and its rows carry what the
/// per-build reads gave (version, branch, commit, parameters, who).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sandbox_a_first_open_is_one_call_to_a_real_jenkins() {
    let path = std::env::var("OTTO_JENKINS_SANDBOX_ENV").unwrap_or_else(|_| {
        let tmp = std::env::var("TMPDIR").unwrap_or("/tmp".into());
        format!("{}/otto-jenkins-sandbox.env", tmp.trim_end_matches('/'))
    });
    let Ok(text) = std::fs::read_to_string(&path) else {
        eprintln!("SKIP: no Jenkins sandbox env file at {path}");
        return;
    };
    let env: HashMap<&str, &str> = text.lines().filter_map(|l| l.split_once('=')).collect();
    let auth = b64(format!("otto-reader:{}", env["OTTO_JS_READER_TOKEN"]).as_bytes());
    let j = fake(move |line| {
        use std::io::{Read, Write};
        let path = line.split_whitespace().nth(1).unwrap_or("/");
        let mut s = std::net::TcpStream::connect("127.0.0.1:18080").unwrap();
        write!(s, "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:18080\r\nAuthorization: Basic {auth}\r\nConnection: close\r\n\r\n").unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).unwrap();
        out
    })
    .await;
    let (base, id, _) = otto(j.port).await;
    let h = format!("{base}/jenkins/controllers/{id}/history?job=acme/shop-build&limit=50");
    let v = get(h.clone()).await;
    let seen = take(&j);
    eprintln!("first open: {} request(s): {seen:?}", seen.len());
    assert_eq!(seen.len(), 1, "{seen:?}");
    let rows = v["rows"].as_array().unwrap();
    assert!(rows.len() >= 45, "{}", rows.len());
    let r = rows.iter().find(|r| r["number"] == 45).unwrap();
    eprintln!("#45: {r}");
    assert_eq!(r["version"], "2.0.45");
    assert_eq!(r["commit"], "abc1045");
    assert_eq!(r["started_by"], "Ada Admin");
    assert!(r["parameters"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p["name"] == "NOTE"));
    let v = get(format!("{h}&stages=true&fresh=1")).await;
    let ticks = take(&j).len();
    eprintln!(
        "stage ticks behind: {ticks} request(s); #45: {}",
        v["rows"][0]["stages"]
    );
    assert!(v["rows"][0]["stages"].is_array());
}

fn b64(bytes: &[u8]) -> String {
    const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    bytes
        .chunks(3)
        .flat_map(|c| {
            let n = (c[0] as u32) << 16
                | (*c.get(1).unwrap_or(&0) as u32) << 8
                | *c.get(2).unwrap_or(&0) as u32;
            (0..4).map(move |i| {
                if i <= c.len() {
                    A[(n >> (18 - 6 * i) & 63) as usize] as char
                } else {
                    '='
                }
            })
        })
        .collect()
}

fn served(jobs: &Mutex<HashMap<String, Job>>, n: u64) -> usize {
    jobs.lock().unwrap()["api"]
        .served
        .get(&n)
        .copied()
        .unwrap_or(0)
}

#[tokio::test]
async fn a_job_keeps_its_newest_builds_once_new_ones_arrive() {
    let keep = otto_jenkins::facts::KEEP as u64;
    let newest = keep + 200;
    let jobs = jobs_with(&[("api", newest, &[]), ("web", 3, &[])]);
    let j = jenkins(jobs.clone()).await;
    let (base, id, ctx) = otto(j.port).await;
    let h = format!("{base}/jenkins/controllers/{id}/history?job=api");
    let cached = |job: &'static str| {
        let pool = ctx.pool.clone();
        async move {
            sqlx::query_as::<_, (i64, i64)>(
                "SELECT COUNT(*), MIN(number) FROM jenkins_build_facts WHERE job = ?",
            )
            .bind(job)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    get(format!("{base}/jenkins/controllers/{id}/history?job=web")).await;
    // Paging back caches past the cap: paging alone never drops a build.
    let mut offset = 0;
    while offset < keep + 100 {
        get(format!("{h}&offset={offset}&limit=100")).await;
        offset += 100;
    }
    assert_eq!(
        cached("api").await,
        ((keep + 100) as i64, (newest - keep - 99) as i64)
    );

    // A refresh with nothing new keeps them; a new build drops all past the newest KEEP.
    get(format!("{h}&refresh=true&fresh=1")).await;
    assert_eq!(cached("api").await.0, (keep + 100) as i64);
    jobs.lock().unwrap().get_mut("api").unwrap().newest = newest + 1;
    let v = get(format!("{h}&refresh=true&fresh=1")).await;
    assert_eq!(
        cached("api").await,
        (keep as i64, (newest + 2 - keep) as i64)
    );
    assert_eq!(v["total"], keep);
    assert_eq!(
        v["more_in_jenkins"], true,
        "the cache no longer reaches the oldest"
    );
    assert_eq!(cached("web").await, (3, 1), "other jobs untouched");

    // Paging past the cap reads the dropped builds from Jenkins again.
    take(&j);
    let v = get(format!("{h}&offset={keep}&limit=30")).await;
    assert_eq!(take(&j).len(), 1);
    assert_eq!(v["rows"][0]["number"], newest + 1 - keep);
}

#[tokio::test]
async fn stage_ticks_are_fetched_lazily_and_kept_for_finished_builds() {
    let jobs = jobs_with(&[("api", 12, &[12])]);
    let j = jenkins(jobs).await;
    let (base, id, _) = otto(j.port).await;
    let h = format!("{base}/jenkins/controllers/{id}/history?job=api");
    get(format!("{h}&refresh=true")).await;
    take(&j);
    let (_, _, behind) = timed(&format!("{h}&limit=3&stages=true&kept=1")).await;
    assert!(behind, "read behind the `kept=1` answer");
    let v = get(format!("{h}&limit=3&stages=true&fresh=1")).await;
    let seen = take(&j);
    // Rows #12, #11, #10 plus the failed #5 of the summary window.
    assert_eq!(
        seen.iter().filter(|l| l.contains("stages/tree")).count(),
        4,
        "{seen:?}"
    );
    assert_eq!(
        v["rows"][2]["stages"][1],
        json!({"name": "Test", "status": "failed", "duration_ms": 7})
    );
    assert_eq!(
        v["summary"]["failing_stage"],
        json!({"name": "Test", "failures": 2, "of_failures": 2})
    );
    // Again within a second: the running #12's stages are shared too.
    get(format!("{h}&limit=3&stages=true&fresh=1")).await;
    assert!(!take(&j).iter().any(|l| l.contains("stages/tree")));
    // Later: only the running #12 is asked.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    get(format!("{h}&limit=3&stages=true&fresh=1")).await;
    let seen = take(&j);
    assert_eq!(
        seen.iter().filter(|l| l.contains("stages/tree")).count(),
        1,
        "{seen:?}"
    );
    assert!(seen.iter().any(|l| l.contains("/12/stages/tree")));
}

#[tokio::test]
async fn search_finds_builds_by_version_commit_person_parameter_and_tag() {
    let jobs = jobs_with(&[("api", 9, &[]), ("web", 6, &[])]);
    let j = jenkins(jobs).await;
    let (base, id, _) = otto(j.port).await;
    for job in ["api", "web"] {
        get(format!("{base}/jenkins/controllers/{id}/history?job={job}")).await;
    }
    let s = |q: &str| get(format!("{base}/jenkins/search?{q}"));
    let v = s("q=1.0.2").await;
    // n % 3 == 2: api #8, #5, #2 and web #5, #2.
    assert_eq!(v["total"], 5);
    assert_eq!(v["jobs_searched"], 2);
    assert_eq!(v["rows"][0]["controller_name"], "ci");
    assert_eq!(v["rows"][0]["matched"], json!(["version", "name"]));
    let numbers = |v: &Value| {
        v["rows"]
            .as_array()
            .unwrap()
            .iter()
            .map(|r| {
                (
                    r["job"].as_str().unwrap().to_string(),
                    r["number"].as_u64().unwrap(),
                )
            })
            .collect::<Vec<_>>()
    };
    let v = s("q=abc0007").await;
    assert_eq!(numbers(&v), [("api".to_string(), 7)]);
    assert_eq!(v["rows"][0]["matched"], json!(["commit", "name"]));
    let v = s("q=person%201&controller=ci&limit=2").await;
    assert_eq!(v["total"], 8, "odd builds: api 5, web 3");
    assert_eq!(v["rows"].as_array().unwrap().len(), 2);
    assert_eq!(v["next_offset"], 2);
    assert_eq!(s("q=ENV-6").await["total"], 2);
    assert_eq!(s("q=env-6&result=success").await["total"], 2);
    assert_eq!(
        s("q=1.0.0&result=failure").await["total"],
        0,
        "#3, #6, #9 all succeeded"
    );
    // An image tag: exactly that build.
    let v = s("q=1.0.1-7-abc0007").await;
    assert_eq!(numbers(&v), [("api".to_string(), 7)]);
    assert_eq!(v["rows"][0]["matched"], json!(["version"]));
    // No q is 400; nothing was asked of Jenkins.
    assert_eq!(
        reqwest::get(format!("{base}/jenkins/search?q=%20"))
            .await
            .unwrap()
            .status(),
        400
    );
    take(&j);
    s("q=1.0").await;
    assert!(take(&j).is_empty());
}

#[tokio::test]
async fn a_new_version_pattern_rereads_the_cached_versions() {
    let jobs = jobs_with(&[("api", 4, &[])]);
    let j = jenkins(jobs).await;
    let (base, id, _) = otto(j.port).await;
    get(format!("{base}/jenkins/controllers/{id}/history?job=api")).await;
    let web = reqwest::Client::new();
    let patch = |body: Value| {
        web.patch(format!("{base}/jenkins/controllers/{id}"))
            .json(&body)
            .send()
    };
    assert_eq!(
        patch(json!({"version_pattern": "(unclosed"}))
            .await
            .unwrap()
            .status(),
        400
    );
    let r = patch(json!({"version_pattern": r"env-(\d+)"}))
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(
        r.json::<Value>().await.unwrap()["version_pattern"],
        r"env-(\d+)"
    );
    let v = get(format!("{base}/jenkins/search?q=env-3")).await;
    assert_eq!(v["rows"][0]["version"], "3");
    // "" is the default again.
    patch(json!({"version_pattern": ""})).await.unwrap();
    let v = get(format!("{base}/jenkins/search?q=env-3")).await;
    assert_eq!(v["rows"][0]["version"], "1.0.0");
}

#[tokio::test]
async fn pins_are_per_person_idempotent_and_refresh_on_the_tick() {
    let jobs = jobs_with(&[("api", 3, &[])]);
    let j = jenkins(jobs.clone()).await;
    let (base, id, ctx) = otto(j.port).await;
    let web = reqwest::Client::new();
    let pin = || {
        web.post(format!("{base}/jenkins/pins"))
            .json(&json!({"controller": "CI", "job": "api"}))
            .send()
    };
    let r = pin().await.unwrap();
    assert_eq!(r.status(), 201);
    let p: Value = r.json().await.unwrap();
    assert_eq!(
        (p["controller_id"].as_str(), p["controller_name"].as_str()),
        (Some(id.as_str()), Some("ci"))
    );
    assert!(
        p.get("last_build").is_none(),
        "nothing cached, nothing asked"
    );
    assert_eq!(pin().await.unwrap().status(), 201);
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM jenkins_pins WHERE user_id = 'u1'")
        .fetch_one(&ctx.pool)
        .await
        .unwrap();
    assert_eq!(rows, 1);
    assert!(take(&j).is_empty(), "pinning sends nothing to Jenkins");

    // The tick answers what is cached at once and refreshes behind it.
    let list = get(format!("{base}/jenkins/pins?refresh=true")).await;
    assert!(list[0].get("last_build").is_none(), "{list}");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(take(&j).len(), 1, "one page");
    let list = get(format!("{base}/jenkins/pins")).await;
    assert_eq!(list[0]["last_build"]["number"], 3);
    // The next tick within 15 s asks nothing.
    get(format!("{base}/jenkins/pins?refresh=true&controller={id}")).await;
    assert!(take(&j).is_empty());

    let r = web
        .delete(format!("{base}/jenkins/pins?controller=ci&job=api"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    assert_eq!(get(format!("{base}/jenkins/pins")).await, json!([]));
}

#[tokio::test]
async fn a_name_two_controllers_share_is_refused_with_their_ids() {
    let (base, id, _) = otto(1).await;
    let web = reqwest::Client::new();
    let r = web
        .post(format!("{base}/jenkins/controllers"))
        .json(&json!({"name": "CI", "url": "http://127.0.0.1:2/", "username": "u", "token": "t", "allow_private": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let other = r.json::<Value>().await.unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let r = reqwest::get(format!("{base}/jenkins/controllers/ci"))
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    let msg = r.json::<Value>().await.unwrap()["message"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(msg.contains(&id) && msg.contains(&other), "{msg}");
    // By id it still answers; an unknown name is 404.
    assert_eq!(
        reqwest::get(format!("{base}/jenkins/controllers/{other}"))
            .await
            .unwrap()
            .status(),
        200
    );
    assert_eq!(
        reqwest::get(format!("{base}/jenkins/controllers/nope"))
            .await
            .unwrap()
            .status(),
        404
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 8)]
async fn the_fill_reads_only_stale_jobs_four_at_a_time_and_can_be_cancelled() {
    let names: Vec<String> = (0..10).map(|i| format!("svc{i}")).collect();
    let spec: Vec<(&str, u64, &[u64])> = names.iter().map(|n| (n.as_str(), 5, &[][..])).collect();
    let jobs = jobs_with(&spec);
    let meter = Arc::new(Meter {
        delay: Duration::from_millis(60),
        ..Meter::default()
    });
    let j = jenkins_metered(jobs.clone(), meter.clone()).await;
    let (base, id, _) = otto(j.port).await;
    // svc0 is already cached and finished: the fill skips it.
    get(format!("{base}/jenkins/controllers/{id}/history?job=svc0")).await;
    take(&j);
    meter.peak.store(0, Ordering::SeqCst);
    let web = reqwest::Client::new();
    let f = format!("{base}/jenkins/controllers/{id}/facts/fill");
    assert_eq!(get(f.clone()).await["state"], "idle");
    let r = web.post(&f).send().await.unwrap();
    assert_eq!(r.status(), 202);
    let mut state = Value::Null;
    for _ in 0..200 {
        state = get(f.clone()).await;
        if state["state"] != "running" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(state["state"], "done", "{state}");
    assert_eq!(
        (state["jobs_total"].as_u64(), state["jobs_done"].as_u64()),
        (Some(10), Some(10))
    );
    assert_eq!(state["builds_added"], 45);
    let seen = take(&j);
    // The tree, then one page for each of the 9 stale jobs (the tree names their newest build).
    assert_eq!(seen.len(), 10, "{seen:?}");
    assert!(
        !seen.iter().any(|l| l.contains("lastBuild[number]")),
        "{seen:?}"
    );
    let peak = meter.peak.load(Ordering::SeqCst);
    assert!((2..=4).contains(&peak), "in flight at once: {peak}");
    assert_eq!(
        get(format!("{base}/jenkins/search?q=env-5")).await["total"],
        10
    );

    // Every job has a new build: a cancel stops the fill before it reads them.
    jobs.lock().unwrap().values_mut().for_each(|j| j.newest = 6);
    web.post(&f).send().await.unwrap();
    let c: Value = web.delete(&f).send().await.unwrap().json().await.unwrap();
    assert_eq!(c["state"], "cancelled");
    tokio::time::sleep(Duration::from_millis(400)).await;
    let after = get(f.clone()).await;
    assert_eq!(after["state"], "cancelled");
    assert!(after["jobs_done"].as_u64().unwrap() < 10, "{after}");
}

/// Only `kept=1` gets the kept rows while a refresh runs behind. A plain
/// read (an agent's, a script's) waits for Jenkins and shows the build that
/// finished meanwhile; `kept=1&fresh=1` waits too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_a_kept_history_read_gets_rows_a_refresh_may_change() {
    let jobs = jobs_with(&[("api", 10, &[10])]);
    let meter = Arc::new(Meter {
        delay: Duration::from_millis(100),
        ..Meter::default()
    });
    let j = jenkins_metered(jobs.clone(), meter.clone()).await;
    let (base, id, _) = otto(j.port).await;
    let h = format!("{base}/jenkins/controllers/{id}/history?job=api&refresh=true");
    let (_, v, _) = timed(&h).await;
    assert_eq!(v["rows"][0]["building"], true, "{v}");

    // #10 finished upstream: the plain read waits for it.
    jobs.lock().unwrap().get_mut("api").unwrap().running.clear();
    let (ms, v, behind) = timed(&h).await;
    assert!(!behind && ms >= 100, "{ms} ms");
    assert_eq!(v["rows"][0]["building"], false, "{v}");

    // #11 finished upstream: `kept=1` answers the rows at once, marked.
    jobs.lock().unwrap().get_mut("api").unwrap().newest = 11;
    let (ms, v, behind) = timed(&format!("{h}&kept=1")).await;
    assert!(behind && ms < 100, "{ms} ms");
    assert_eq!(v["rows"][0]["number"], 10, "the kept rows");
    let (_, v, behind) = timed(&format!("{h}&kept=1&fresh=1")).await;
    assert!(!behind);
    assert_eq!(v["rows"][0]["number"], 11, "{v}");
}
