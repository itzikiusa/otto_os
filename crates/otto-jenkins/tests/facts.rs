//! Build facts, history, search, pins and the "search all jobs" fill against
//! a stand-in controller (`routes.rs`'s harness): the version pattern on real
//! shapes, the refresh rule (a finished build is fetched once), paging,
//! search and request counts.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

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

/// Requests in flight now and at most; each answer takes `delay`.
#[derive(Default)]
struct Meter {
    live: AtomicUsize,
    peak: AtomicUsize,
    delay: Duration,
}

async fn jenkins(jobs: Arc<Mutex<HashMap<String, Job>>>) -> Fake {
    jenkins_metered(jobs, Arc::default()).await
}

/// A controller with the given jobs (name → job), answering lastBuild,
/// allBuilds ranges, single builds, Graph View stages and the job tree.
async fn jenkins_metered(jobs: Arc<Mutex<HashMap<String, Job>>>, meter: Arc<Meter>) -> Fake {
    fake(move |line| {
        let now = meter.live.fetch_add(1, Ordering::SeqCst) + 1;
        meter.peak.fetch_max(now, Ordering::SeqCst);
        std::thread::sleep(meter.delay);
        let reply = answer(&jobs, line);
        meter.live.fetch_sub(1, Ordering::SeqCst);
        reply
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
    let jobs = jobs_with(&[("api", 40, &[40])]);
    let j = jenkins(jobs.clone()).await;
    let (base, _id, _) = otto(j.port).await;
    // Addressed by name: "ci" is the controller's name.
    let h = format!("{base}/jenkins/controllers/ci/history?job=api");

    let v = get(format!("{h}&refresh=true")).await;
    assert_eq!(take(&j).len(), 2, "lastBuild + one page");
    assert_eq!(v["rows"].as_array().unwrap().len(), 30);
    assert_eq!(v["rows"][0]["number"], 40);
    assert_eq!(v["rows"][0]["building"], true);
    assert_eq!(v["rows"][1]["version"], "1.0.0", "#39 - release/1.0.0");
    assert_eq!(v["rows"][1]["commit"], "abc0039");
    assert_eq!(v["rows"][1]["started_by"], "Person 1");
    assert_eq!(v["total"], 30);
    assert_eq!(v["more_in_jenkins"], true);
    assert_eq!(v["summary"]["builds"], 30);

    // Within 15 s and not forced: answered from the cache.
    get(h.clone()).await;
    assert!(take(&j).is_empty());

    // Forced, nothing new: lastBuild alone (it reads the running #40 whole).
    get(format!("{h}&refresh=true")).await;
    let seen = take(&j);
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert!(
        seen[0].contains("lastBuild[number,result,building"),
        "{seen:?}"
    );

    // #40 finished, #41 started: lastBuild + a one-build page + #40.
    {
        let mut js = jobs.lock().unwrap();
        let a = js.get_mut("api").unwrap();
        a.newest = 41;
        a.running = vec![41];
    }
    let v = get(format!("{h}&refresh=true")).await;
    assert_eq!(take(&j).len(), 3);
    assert_eq!(v["rows"][0]["number"], 41);
    assert_eq!(
        (
            v["rows"][1]["result"].as_str(),
            v["rows"][1]["building"].as_bool()
        ),
        (Some("FAILURE"), Some(false))
    );
    jobs.lock().unwrap().get_mut("api").unwrap().running.clear();
    get(format!("{h}&refresh=true")).await;
    assert_eq!(take(&j).len(), 1, "lastBuild alone: it carries #41");
    get(format!("{h}&refresh=true")).await;
    assert_eq!(take(&j).len(), 1, "everything finished: one request");

    // Paging past the cache reads the older builds once, then Jenkins is out.
    let v = get(format!("{h}&offset=30&limit=30")).await;
    assert_eq!(take(&j).len(), 1);
    let rows = v["rows"].as_array().unwrap();
    assert_eq!(
        (
            rows.len(),
            rows[0]["number"].as_u64(),
            rows[10]["number"].as_u64()
        ),
        (11, Some(11), Some(1))
    );
    assert_eq!(v["total"], 41);
    assert_eq!(v["more_in_jenkins"], false);
    get(format!("{h}&offset=30&limit=30")).await;
    assert!(
        take(&j).is_empty(),
        "the cache holds every build Jenkins kept"
    );

    // Every finished build was served exactly once; the running ones until they finished.
    let served = jobs.lock().unwrap().get("api").unwrap().served.clone();
    for n in 1..=39 {
        assert_eq!(served.get(&n), Some(&1), "#{n}: {served:?}");
    }
    // (The forced refresh read the running #40 through the lastBuild probe.)
    assert_eq!(served.get(&40), Some(&2));

    // Filters and paging run on the cache.
    let v = get(format!("{h}&result=failure&limit=3")).await;
    assert_eq!(v["total"], 8, "#5, #10, … #40");
    assert_eq!(v["next_offset"], 3);
    assert_eq!(v["rows"][0]["number"], 40);
    let v = get(format!("{h}&q=env-7")).await;
    assert_eq!(v["total"], 1);
    assert!(take(&j).is_empty(), "filters never fetch older pages");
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
    get(format!("{h}&refresh=true")).await;
    assert_eq!(cached("api").await.0, (keep + 100) as i64);
    jobs.lock().unwrap().get_mut("api").unwrap().newest = newest + 1;
    let v = get(format!("{h}&refresh=true")).await;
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
    let v = get(format!("{h}&limit=3&stages=true")).await;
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
    get(format!("{h}&limit=3&stages=true")).await;
    assert!(!take(&j).iter().any(|l| l.contains("stages/tree")));
    // Later: only the running #12 is asked.
    tokio::time::sleep(Duration::from_millis(1100)).await;
    get(format!("{h}&limit=3&stages=true")).await;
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
    assert_eq!(take(&j).len(), 2, "lastBuild + one page");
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
