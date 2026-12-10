//! Parser, detector and cache tests: synthetic fixtures modelled on real
//! consoles (every name replaced), invariants checked as property tests
//! over generated logs, a benchmark with a threshold, a 100 MB scale test
//! (ignored) and a local-only run over real samples.

use std::time::{Duration, Instant};

use super::cache::clean_prefix;
use super::detect::{parts, Part};
use super::parse::{parse_all, Parser};
use super::*;

/// Every invariant the routes rely on.
pub(crate) fn check_invariants(text: &[u8], o: &Outline) {
    let lines = text.split(|&b| b == b'\n').count() as u32
        - u32::from(text.ends_with(b"\n") || text.is_empty());
    assert_eq!(o.lines, lines, "line count in = line count out");
    assert_eq!(o.bytes, text.len() as u64, "every byte is covered");
    // Leaf blocks cover every line exactly once, in order, bytes too.
    let mut next = 0u32;
    let mut next_b = 0u64;
    for b in o.blocks.iter().filter(|b| b.kind != Kind::Loop) {
        assert_eq!(
            b.lines[0], next,
            "leaf {} starts where the last ended",
            b.id
        );
        assert_eq!(b.bytes[0], next_b, "leaf {} bytes", b.id);
        assert!(b.lines[1] > b.lines[0], "leaf {} has a line", b.id);
        next = b.lines[1];
        next_b = b.bytes[1];
        let s = &o.stages[b.stage as usize];
        assert!(
            s.lines[0] <= b.lines[0] && b.lines[1] <= s.lines[1],
            "leaf {} in stage {}",
            b.id,
            s.id
        );
        assert_eq!(o.leaf_at(b.lines[0]).map(|l| l.id), Some(b.id));
        assert_eq!(o.leaf_at(b.lines[1] - 1).map(|l| l.id), Some(b.id));
    }
    assert_eq!(next, o.lines);
    assert_eq!(next_b, o.bytes);
    // Loops hold consecutive top-level members of one stage.
    for l in o.blocks.iter().filter(|b| b.kind == Kind::Loop) {
        let members: Vec<&Block> = o.blocks.iter().filter(|b| b.parent == Some(l.id)).collect();
        assert!(members.len() >= 3);
        assert_eq!(members[0].lines[0], l.lines[0]);
        assert_eq!(members[members.len() - 1].lines[1], l.lines[1]);
        assert!(members.iter().all(|m| m.stage == l.stage));
    }
    for s in &o.stages {
        assert_eq!(
            s.blocks as usize,
            o.stage_blocks(s.id).len(),
            "stage {} block count",
            s.id
        );
        if let Some(p) = s.parent {
            let p = &o.stages[p as usize];
            assert!(
                p.lines[0] <= s.lines[0] && s.lines[1] <= p.lines[1],
                "stage {} in its parent",
                s.id
            );
            assert_eq!(s.depth, p.depth + 1);
        }
    }
    assert_eq!(o.checkpoints.len() as u32, o.lines.div_ceil(CHECKPOINT));
    for (k, &cp) in o.checkpoints.iter().enumerate() {
        let line = k as u32 * CHECKPOINT;
        let leaf = o.leaf_at(line).unwrap();
        assert!(leaf.bytes[0] <= cp && cp < leaf.bytes[1].max(leaf.bytes[0] + 1));
    }
}

/// Lines with Jenkins' timestamp prefix, one second apart.
fn stamped(lines: &[&str]) -> String {
    lines
        .iter()
        .enumerate()
        .map(|(i, l)| {
            format!(
                "[2026-01-02T03:{:02}:{:02}.000Z] {l}\n",
                i / 60 % 60,
                i % 60
            )
        })
        .collect()
}

const SETUP_AND_BUILD: &[&str] = &[
    "Started by user dev",
    "[JTE] -- file path: pipeline_templates/service.Jenkinsfile",
    "Loading library shared@v1.2.3",
    " > git --version # timeout=10",
    "[Pipeline] Start of Pipeline",
    "[Pipeline] node",
    "Running on agent-1 in /work/svc-gateway",
    "[Pipeline] {",
    "[Pipeline] stage",
    "[Pipeline] { (Checkout)",
    "[Pipeline] checkout",
    " > git config remote.origin.url https://ci:t0ken@example.com/acme/svc-gateway.git # timeout=10",
    " > git fetch --no-tags --force --progress -- git@example.com:acme/svc-gateway.git",
    "Checking out Revision 89abcdef0123456789abcdef0123456789abcdef (refs/remotes/origin/release/1.2)",
    "Commit message: \"Add the shop endpoint\"",
    "[Pipeline] }",
    "[Pipeline] // stage",
    "[Pipeline] stage",
    "[Pipeline] { (Build)",
    "[Pipeline] sh",
    "+ docker build -t registry.example.com/svc-gateway:1.2.3 .",
    "#1 [internal] load build definition from Dockerfile",
    "#1 DONE 0.0s",
    "#2 [build 1/3] FROM golang:1.22",
    "#2 CACHED",
    "#3 [build 2/3] RUN go build ./...",
    "#3 DONE 12.5s",
    "#4 naming to registry.example.com/svc-gateway:1.2.3 done",
    "[Pipeline] sh",
    "+ docker push registry.example.com/svc-gateway:1.2.3",
    "The push refers to repository [registry.example.com/svc-gateway]",
    "aae373e1143e: Preparing",
    "ac12dc9708de: Preparing",
    "aae373e1143e: Pushed",
    "ac12dc9708de: Layer already exists",
    "1.2.3: digest: sha256:abc123 size: 1234",
    "[Pipeline] }",
    "[Pipeline] // stage",
];

const DEPLOY: &[&str] = &[
    "[Pipeline] stage",
    "[Pipeline] { (Deploy)",
    "[Pipeline] withCredentials",
    "Masking supported pattern matches of $TOKEN",
    "[Pipeline] {",
    "[Pipeline] httpRequest",
    "HttpMethod: POST",
    "URL: https://argocd.example.com/api/v1/applications/svc-gateway/sync",
    "Content-Type: application/json",
    "Authorization: [redacted]",
    "Sending request to url: https://argocd.example.com/api/v1/applications/svc-gateway/sync",
    "Response Code: HTTP/1.1 200 OK",
    "Success: Status code 200 is in the accepted range: 100:599",
    "[Pipeline] }",
    "[Pipeline] // withCredentials",
];

fn poll(i: usize) -> Vec<String> {
    vec![
        "[Pipeline] echo".into(),
        "URL: https://argocd.example.com/api/v1/applications/svc-gateway".into(),
        "[Pipeline] httpRequest".into(),
        "[Pipeline] echo".into(),
        "GET URL response code: 200".into(),
        format!(
            "[INFO] App state: sync.status=Synced app.health={} revision=r{i}",
            if i < 3 { "Progressing" } else { "Healthy" }
        ),
        "[Pipeline] sleep".into(),
        format!("Sleeping for {} sec", 5 + i),
    ]
}

/// A running build: built, deployed (with a poll loop), waiting on input.
fn running_fixture() -> String {
    let mut l: Vec<String> = SETUP_AND_BUILD
        .iter()
        .chain(DEPLOY)
        .map(|s| s.to_string())
        .collect();
    for i in 0..4 {
        l.extend(poll(i));
    }
    l.extend(
        [
            "[Pipeline] }",
            "[Pipeline] // stage",
            "[Pipeline] stage",
            "[Pipeline] { (Approve)",
            "[Pipeline] input",
            "Deploy to production?",
            "Proceed or Abort",
        ]
        .map(String::from),
    );
    let refs: Vec<&str> = l.iter().map(String::as_str).collect();
    stamped(&refs)
}

/// A failed build: a failing test step, a skipped stage, Jenkins' trace.
fn failed_fixture() -> String {
    let mut l: Vec<&str> = SETUP_AND_BUILD.to_vec();
    l.extend([
        "[Pipeline] stage",
        "[Pipeline] { (Test)",
        "[Pipeline] sh",
        "+ go test ./...",
        "=== RUN   TestShop",
        "--- PASS: TestShop (0.01s)",
        "=== RUN   TestCart",
        "    cart_test.go:12: want 2, got 3",
        "--- FAIL: TestCart (0.02s)",
        "FAIL",
        "FAIL\texample.com/acme/shop\t0.123s",
        "ok  \texample.com/acme/gateway\t0.050s\tcoverage: 81.2% of statements",
        "[Pipeline] }",
        "[Pipeline] // stage",
        "[Pipeline] stage",
        "[Pipeline] { (Deploy)",
        "Stage \"Deploy\" skipped due to earlier failure(s)",
        "[Pipeline] }",
        "[Pipeline] // stage",
        "[Pipeline] }",
        "[Pipeline] // node",
        "[Pipeline] End of Pipeline",
        "hudson.AbortException: script returned exit code 1",
        "\tat org.jenkinsci.plugins.workflow.steps.durable_task.DurableTaskStep$Execution.handleExit(DurableTaskStep.java:668)",
        "\tat com.acme.shop.Deploy.run(Deploy.java:12)",
        "ERROR: script returned exit code 1",
        "Finished: FAILURE",
    ]);
    stamped(&l)
}

fn stage<'a>(o: &'a Outline, name: &str) -> &'a Stage {
    o.stages
        .iter()
        .find(|s| s.name == name)
        .unwrap_or_else(|| panic!("no stage {name}"))
}

#[test]
fn a_running_build_has_its_stages_blocks_loop_and_waiting_input() {
    let text = running_fixture();
    let mut p = Parser::new();
    p.feed(text.as_bytes());
    let o = p.outline();
    check_invariants(text.as_bytes(), &o);
    let names: Vec<&str> = o.stages.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(names, ["", "Checkout", "Build", "Deploy", "Approve"]);
    assert_eq!(o.stages[0].status, StageStatus::Running);
    assert_eq!(stage(&o, "Build").status, StageStatus::Success);
    assert_eq!(stage(&o, "Approve").status, StageStatus::Waiting);
    assert_eq!(
        o.stages[0].start_ms,
        Some(1_767_322_800_000),
        "2026-01-02T03:00:00Z"
    );

    let setup = &o.blocks[0];
    assert_eq!(setup.kind, Kind::Setup);
    assert_eq!(setup.fields["template"], "service.Jenkinsfile");
    assert_eq!(setup.fields["libraries"], 1);

    let checkout = o.stage_blocks(stage(&o, "Checkout").id)[0];
    assert_eq!(checkout.kind, Kind::Git);
    assert_eq!(checkout.fields["branch"], "release/1.2");
    assert_eq!(checkout.fields["subject"], "Add the shop endpoint");
    // Its remote, without the token (the page matches it to an open project).
    assert_eq!(
        checkout.fields["remote"],
        "https://example.com/acme/svc-gateway.git"
    );

    let build = o.stage_blocks(stage(&o, "Build").id);
    assert_eq!(build[0].kind, Kind::DockerBuild);
    assert_eq!(
        build[0].title,
        "docker build -t registry.example.com/svc-gateway:1.2.3 ."
    );
    assert_eq!(build[0].fields["cached"], 1);
    assert_eq!(build[1].kind, Kind::DockerPush);
    assert_eq!(build[1].fields["digest"], "sha256:abc123");
    assert_eq!(build[1].fields["pushed"], 1);

    let deploy = o.stage_blocks(stage(&o, "Deploy").id);
    let http = deploy.iter().find(|b| b.kind == Kind::Http).unwrap();
    assert_eq!(
        http.title,
        "POST https://argocd.example.com/api/v1/applications/svc-gateway/sync"
    );
    assert_eq!(http.fields["status"], 200);
    let lp = deploy
        .iter()
        .find(|b| b.kind == Kind::Loop)
        .expect("the poll folds into a loop");
    assert_eq!(lp.fields["checks"], 4);
    assert_eq!(lp.fields["period"], 4);
    assert!(
        lp.fields["last"]
            .as_str()
            .unwrap()
            .contains("app.health=Healthy"),
        "{:?}",
        lp.fields
    );
    assert_eq!(lp.duration_ms, Some(32_000), "to the next line's time");

    let input = o.stage_blocks(stage(&o, "Approve").id)[0];
    assert_eq!(input.kind, Kind::Input);
    assert_eq!(input.status, BlockStatus::Waiting);
    assert_eq!(input.title, "Deploy to production?");
}

#[test]
fn a_failed_build_names_its_failing_step_stage_and_skipped_stage() {
    let text = failed_fixture();
    let o = parse_all(text.as_bytes());
    check_invariants(text.as_bytes(), &o);
    assert_eq!(o.result.as_deref(), Some("FAILURE"));
    assert_eq!(o.stages[0].status, StageStatus::Failed);
    let test = stage(&o, "Test");
    assert_eq!(test.status, StageStatus::Failed);
    assert_eq!(stage(&o, "Deploy").status, StageStatus::Skipped);
    assert_eq!(stage(&o, "Build").status, StageStatus::Success);
    let t = o.stage_blocks(test.id)[0];
    assert_eq!(t.kind, Kind::Tests);
    assert_eq!(t.status, BlockStatus::Failed);
    assert_eq!(t.fields["failed"], 1);
    assert_eq!(
        t.fields["exit_code"], 1,
        "the late exit code names the step"
    );
    assert_eq!(t.summary.as_deref(), Some("exit 1"));
    let first = o.first_error.unwrap();
    assert_eq!(o.stages[first.stage as usize].name, "Test");
    assert!(o.errors >= 3);
}

#[test]
fn an_aborted_build_ends_on_its_result_not_on_jenkins_error_id() {
    let text = [
        "Started by user otto-builder",
        "[Pipeline] stage",
        "[Pipeline] { (Build)",
        "[Pipeline] sh",
        "+ sleep 120",
        "Sending interrupt signal to process",
        "[Pipeline] }",
        "[Pipeline] // stage",
        "[Pipeline] End of Pipeline",
        "org.jenkinsci.plugins.workflow.actions.ErrorAction$ErrorId: d715af42-a33a-4db6-92ef-99b6b1ea70ae",
        "Finished: ABORTED",
        "",
    ]
    .join("\n");
    let o = parse_all(text.as_bytes());
    check_invariants(text.as_bytes(), &o);
    assert_eq!(o.result.as_deref(), Some("ABORTED"));
    assert_eq!(o.blocks.last().unwrap().title, "Finished: ABORTED");
}

#[test]
fn unbalanced_markers_close_at_the_end_and_keep_every_line() {
    let text = stamped(&[
        "[Pipeline] stage",
        "[Pipeline] { (Outer)",
        "[Pipeline] stage",
        "[Pipeline] { (Inner)",
        "[Pipeline] sh",
        "+ make",
        "[Pipeline] }",
        "[Pipeline] }",
        "[Pipeline] }",
        "[Pipeline] }",
        "trailing",
    ]);
    let o = parse_all(text.as_bytes());
    check_invariants(text.as_bytes(), &o);
    assert_eq!(stage(&o, "Inner").parent, Some(stage(&o, "Outer").id));
    // A stage never closed is closed at the end of the log.
    let open = stamped(&["[Pipeline] { (A)", "[Pipeline] { (B)", "x"]);
    let o = parse_all(open.as_bytes());
    check_invariants(open.as_bytes(), &o);
    assert_eq!(stage(&o, "B").lines[1], 3);
    assert_eq!(stage(&o, "A").lines[1], 3);
    // Openers that never close nest only so deep.
    let deep: Vec<String> = (0..100)
        .flat_map(|i| [format!("[Pipeline] {{ (S{i})"), "ERROR: x".to_string()])
        .collect();
    let deep = stamped(&deep.iter().map(String::as_str).collect::<Vec<_>>());
    let o = parse_all(deep.as_bytes());
    check_invariants(deep.as_bytes(), &o);
    assert_eq!(
        o.stages.iter().map(|s| s.depth).max(),
        Some(super::parse::MAX_DEPTH as u32)
    );
}

#[test]
fn parallel_branches_are_siblings() {
    let text = stamped(&[
        "[Pipeline] stage",
        "[Pipeline] { (Checks)",
        "[Pipeline] parallel",
        "[Pipeline] { (Branch: lint)",
        "[Pipeline] { (Branch: unit)",
        "[Pipeline] stage",
        "[Pipeline] { (lint)",
        "[Pipeline] sh",
        "+ lint",
        "[Pipeline] }",
        "[Pipeline] // stage",
        "[Pipeline] }",
        "[Pipeline] }",
        "[Pipeline] // parallel",
        "[Pipeline] }",
        "[Pipeline] // stage",
    ]);
    let o = parse_all(text.as_bytes());
    check_invariants(text.as_bytes(), &o);
    let checks = stage(&o, "Checks").id;
    let lint = o
        .stages
        .iter()
        .find(|s| s.name == "lint" && s.kind == StageKind::Branch)
        .unwrap();
    let unit = o.stages.iter().find(|s| s.name == "unit").unwrap();
    assert_eq!(lint.parent, Some(checks));
    assert_eq!(unit.parent, Some(checks));
}

#[test]
fn a_freestyle_log_without_markers_is_one_setup_block() {
    let text = "Started by timer\nBuilding in workspace /w\n$ /bin/sh -xe /tmp/x.sh\n+ echo hi\nhi\nFinished: SUCCESS\n";
    let o = parse_all(text.as_bytes());
    check_invariants(text.as_bytes(), &o);
    assert_eq!(o.blocks.len(), 1);
    assert_eq!(o.stages[0].status, StageStatus::Success);
    // No timestamps, no trailing newline, CR inside a line, non-UTF-8 bytes.
    let odd = b"a\r progress\nb \xff\xfe\nlast";
    let o = parse_all(odd);
    check_invariants(odd, &o);
    assert_eq!(o.lines, 3);
}

/// Tiny deterministic generator (no extra crates): xorshift64*.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

const POOL: &[&str] = &[
    "[Pipeline] stage",
    "[Pipeline] { (Build)",
    "[Pipeline] { (Branch: a)",
    "[Pipeline] { (Branch: b)",
    "[Pipeline] {",
    "[Pipeline] }",
    "[Pipeline] // stage",
    "[Pipeline] sh",
    "[Pipeline] echo",
    "[Pipeline] httpRequest",
    "[Pipeline] sleep",
    "[Pipeline] input",
    "[Pipeline] withEnv",
    "[Pipeline] readYaml",
    "[Pipeline] error",
    "[Pipeline] End of Pipeline",
    "+ make build",
    "ok",
    "ERROR: boom",
    "#1 [a 1/2] RUN x",
    "#1 DONE 0.1s",
    "--- FAIL: TestX (0.1s)",
    "--- PASS: TestY (0s)",
    "abcdef123456: Pushed",
    "Approved by dev",
    "Aborted by dev",
    "Finished: FAILURE",
    "Finished: SUCCESS",
    "Stage \"Build\" skipped due to earlier failure(s)",
    "a=1 b=2 c=3",
    "script returned exit code 2",
    "HttpMethod: GET",
    "URL: https://example.com/x",
    "Response Code: HTTP/1.1 404 Not Found",
    "Sleeping for 5 sec",
    "",
    "   ",
    "ü ünïcode ✓",
    "\u{1b}[31mred\u{1b}[0m",
    "{\"a\": [1, 2]}",
    "{",
    "}",
    "WARNING: careful",
    "\tat com.acme.X.y(X.java:1)",
    "Checking out Revision 0123456789ab (main)",
];

fn random_log(rng: &mut Rng) -> Vec<u8> {
    let n = rng.below(400);
    let mut out = Vec::new();
    for _ in 0..n {
        if rng.below(3) == 0 {
            out.extend_from_slice(
                format!(
                    "[2026-01-02T03:04:{:02}.{:03}Z] ",
                    rng.below(60),
                    rng.below(1000)
                )
                .as_bytes(),
            );
        }
        match rng.below(20) {
            0 => out.extend(std::iter::repeat_n(b'x', rng.below(5000))),
            1 => out.extend_from_slice(b"\xff\xfe broken utf8"),
            2 => out.extend_from_slice(b"crlf\r"),
            _ => out.extend_from_slice(POOL[rng.below(POOL.len())].as_bytes()),
        }
        out.push(b'\n');
    }
    if rng.below(2) == 0 {
        out.extend_from_slice(b"no newline at the end");
    }
    out
}

fn chunked(text: &[u8], rng: &mut Rng) -> Outline {
    let mut p = Parser::new();
    let mut i = 0;
    while i < text.len() {
        let small = rng.below(4) == 0;
        let step = 1 + rng.below(if small { 4 } else { 700 });
        let end = (i + step).min(text.len());
        p.feed(&text[i..end]);
        // A snapshot taken mid-way stays consistent too.
        if rng.below(8) == 0 {
            let snap = p.outline();
            assert!(snap.lines <= text[..end].iter().filter(|&&b| b == b'\n').count() as u32);
        }
        i = end;
    }
    p.finish();
    std::sync::Arc::unwrap_or_clone(p.outline())
}

/// Property: on any log — markers balanced or not, any bytes — the line
/// count is kept, leaf blocks cover it exactly in order, and parsing in
/// arbitrary chunks gives the same outline as one pass.
#[test]
fn any_log_keeps_every_line_and_chunking_does_not_matter() {
    let mut rng = Rng(0x5eed_1234_abcd_0001);
    for case in 0..300 {
        let text = random_log(&mut rng);
        let once = parse_all(&text);
        check_invariants(&text, &once);
        let pieces = chunked(&text, &mut rng);
        assert_eq!(once, pieces, "case {case}: chunked parse differs");
    }
    for text in [running_fixture(), failed_fixture()] {
        let once = parse_all(text.as_bytes());
        for _ in 0..20 {
            assert_eq!(once, chunked(text.as_bytes(), &mut rng));
        }
    }
}

/// Feeding the rest of a running build does work for the new bytes only and
/// ends where a one-shot parse ends.
#[test]
fn a_running_build_continues_from_its_offset() {
    let text = failed_fixture();
    let cut = text.len() / 2;
    let mut p = Parser::new();
    p.feed(&text.as_bytes()[..cut]);
    let mid = p.outline();
    assert!(mid.lines > 0 && !mid.finished);
    assert!(mid.stages.iter().any(|s| s.status == StageStatus::Running));
    p.feed(&text.as_bytes()[cut..]);
    p.finish();
    assert_eq!(*p.outline(), parse_all(text.as_bytes()));
}

// --- Detectors --------------------------------------------------------------

fn body(text: &str) -> Vec<Part> {
    let lines: Vec<String> = text.lines().map(String::from).collect();
    let ps = parts(&lines, 10, Instant::now() + Duration::from_secs(5));
    // Parts cover the lines exactly, in order.
    let mut next = 10;
    for p in &ps {
        assert_eq!(p.lines[0], next, "{ps:?}");
        assert!(p.lines[1] > p.lines[0]);
        next = p.lines[1];
    }
    assert_eq!(next, 10 + lines.len() as u32);
    ps
}

fn only(text: &str, kind: Kind) -> Part {
    let ps = body(text);
    ps.iter()
        .find(|p| p.kind == kind)
        .cloned()
        .unwrap_or_else(|| panic!("no {kind:?} in {ps:?}"))
}

fn all_plain(text: &str) {
    let ps = body(text);
    assert!(ps.iter().all(|p| p.kind == Kind::Plain), "{ps:?}");
}

#[test]
fn detector_command() {
    let p = only("+ make build\nok", Kind::Command);
    assert_eq!(p.data.unwrap()["command"], "make build");
    all_plain("+make\n++");
}

#[test]
fn detector_http_plugin_and_curl() {
    let p = only(&DEPLOY[6..13].join("\n"), Kind::Http);
    let d = p.data.unwrap();
    assert_eq!(d["method"], "POST");
    assert_eq!(d["status"], 200);
    assert_eq!(d["request_headers"][0][0], "Content-Type");
    let c = only("> GET /v1/items HTTP/1.1\n> Host: api.example.com\n> Accept: */*\n< HTTP/1.1 404 Not Found\n< Content-Length: 0\n* Connection #0 left intact", Kind::Http);
    let d = c.data.unwrap();
    assert_eq!(d["url"], "api.example.com/v1/items");
    assert_eq!(d["status"], 404);
    assert_eq!(d["response_headers"][0][0], "Content-Length");
    all_plain("> not a request\n< nor an answer");
}

#[test]
fn detector_json() {
    let p = only(
        "{\n  \"name\": \"svc-gateway\",\n  \"tags\": [\"a\", \"b}\"]\n}\nafter",
        Kind::Json,
    );
    assert_eq!(p.lines, [10, 14]);
    assert_eq!(p.data.unwrap()["value"]["tags"][1], "b}");
    // Unbalanced, trailing text, or not JSON: plain.
    all_plain("{\n  \"open\": 1\n");
    all_plain("{\"a\": 1} trailing");
    all_plain("[INFO] not json]");
}

#[test]
fn detector_docker_build() {
    let p = only(&SETUP_AND_BUILD[21..28].join("\n"), Kind::DockerBuild);
    let d = p.data.unwrap();
    let steps = d["steps"].as_array().unwrap();
    assert_eq!(steps.len(), 4);
    assert_eq!(steps[1]["name"], "build 1/3");
    assert_eq!(steps[1]["cached"], true);
    assert_eq!(steps[2]["seconds"], 12.5);
    assert_eq!(d["image"], "registry.example.com/svc-gateway:1.2.3");
    let classic = only("Step 1/2 : FROM alpine\n ---> abc\nStep 2/2 : RUN true\n ---> Using cache\nSuccessfully tagged shop:1", Kind::DockerBuild);
    assert_eq!(classic.data.unwrap()["steps"][1]["cached"], true);
    all_plain("#1 alone");
}

/// A pull says what it pulled, not "0 pushed" (block summary and body).
#[test]
fn a_docker_pull_says_pulled() {
    let text = [
        "[Pipeline] sh",
        "+ docker pull registry.example.com/shop:1.2",
        "1.2: Pulling from shop",
        "aae373e1143e: Pulling fs layer",
        "ac12dc9708de: Pulling fs layer",
        "bd34ee1a2b3c: Already exists",
        "aae373e1143e: Pull complete",
        "ac12dc9708de: Pull complete",
        "Digest: sha256:abc123",
        "Status: Downloaded newer image for registry.example.com/shop:1.2",
        "",
    ]
    .join("\n");
    let o = parse_all(text.as_bytes());
    let b = o
        .blocks
        .iter()
        .find(|b| b.kind == Kind::DockerPush)
        .unwrap();
    assert_eq!(b.summary.as_deref(), Some("2 pulled · 1 existed"));
    assert_eq!(b.fields["pulled"], 2);
    let p = only(
        &text.lines().skip(2).collect::<Vec<_>>().join("\n"),
        Kind::DockerPush,
    );
    let d = p.data.unwrap();
    assert_eq!(
        (
            d["pulled"].as_u64(),
            d["pushed"].as_u64(),
            d["existed"].as_u64()
        ),
        (Some(2), Some(0), Some(1))
    );
}

#[test]
fn detector_docker_push() {
    let p = only(&SETUP_AND_BUILD[30..36].join("\n"), Kind::DockerPush);
    let d = p.data.unwrap();
    assert_eq!(
        (
            d["layers"].as_u64(),
            d["pushed"].as_u64(),
            d["existed"].as_u64()
        ),
        (Some(2), Some(1), Some(1))
    );
    assert_eq!(d["digest"], "sha256:abc123");
    all_plain("aae373e1143e: Preparing");
}

#[test]
fn detector_tests() {
    let go = only("=== RUN   TestA\n--- PASS: TestA (0.01s)\nlog line\n--- FAIL: TestB (0.20s)\nFAIL\tacme/shop\t0.3s\nok  \tacme/cart\t0.1s\tcoverage: 80.0% of statements", Kind::Tests);
    let d = go.data.unwrap();
    assert_eq!(d["framework"], "go");
    assert_eq!(d["rows"][0]["result"], "fail", "failures first");
    assert_eq!(d["coverage"], "80.0%");
    let mvn = only("[INFO] Tests run: 3, Failures: 1, Errors: 0, Skipped: 0, Time elapsed: 0.5 s - in com.acme.ShopTest\n[ERROR] testCart(com.acme.ShopTest)  Time elapsed: 0.1 s  <<< FAILURE!\n[ERROR] Tests run: 3, Failures: 1, Errors: 0, Skipped: 1", Kind::Tests);
    let d = mvn.data.unwrap();
    assert_eq!(d["framework"], "maven");
    assert_eq!(
        (
            d["passed"].as_u64(),
            d["failed"].as_u64(),
            d["skipped"].as_u64()
        ),
        (Some(1), Some(1), Some(1))
    );
    let jest = only(
        "  ✓ adds items (5 ms)\n  ✕ removes items (2 ms)\nTests:       1 failed, 1 passed, 2 total",
        Kind::Tests,
    );
    assert_eq!(jest.data.unwrap()["framework"], "jest");
    let pw = only("  ✓  1 [chromium] › cart.spec.ts:3:5 › opens (1.2s)\n  ✘  2 [chromium] › cart.spec.ts:9:5 › pays (3.0s)", Kind::Tests);
    assert_eq!(pw.data.unwrap()["framework"], "playwright");
    let karma = only("Chrome Headless: Executed 5 of 6 (1 FAILED) (skipped 1) (0.4 secs / 0.3 secs)\nChrome Headless: Executed 6 of 6 (1 FAILED) (skipped 1) (0.5 secs / 0.3 secs)", Kind::Tests);
    assert_eq!(karma.data.unwrap()["failed"], 1);
    let gradle = only(
        "com.acme.CartTest > adds() PASSED\ncom.acme.CartTest > pays() FAILED",
        Kind::Tests,
    );
    assert_eq!(gradle.data.unwrap()["framework"], "gradle");
    all_plain("--- PASS: TestOnlyOne (0.01s)");
}

/// A Java exception whose message runs over more than one line keeps its header.
#[test]
fn a_java_stack_keeps_a_multi_line_message() {
    let p = only("com.example.shop.CartException: bad body\nSee https://example.com/troubleshooting#malformed\n\tat com.example.shop.Cart.parse(Cart.java:45)\n\tat java.base/java.lang.reflect.Method.invoke(Method.java:580)", Kind::Stack);
    assert_eq!(p.lines[1] - p.lines[0], 4);
    let d = p.data.unwrap();
    assert_eq!(d["message"], "com.example.shop.CartException: bad body");
    assert_eq!(d["frames"], 2);
}

#[test]
fn detector_stack_traces() {
    let java = only("java.lang.IllegalStateException: no cart\n\tat java.util.Objects.requireNonNull(Objects.java:1)\n\tat com.acme.shop.Cart.pay(Cart.java:42)\nCaused by: java.io.IOException: gone\n\t... 3 more", Kind::Stack);
    let d = java.data.unwrap();
    assert_eq!(d["language"], "java");
    assert_eq!(d["frames"], 2);
    assert_eq!(
        d["app_frames"],
        serde_json::json!([12]),
        "the JDK frame is a library frame"
    );
    let go = only("panic: runtime error: index out of range\n\ngoroutine 1 [running]:\nmain.main()\n\t/src/acme/main.go:12 +0x1d\nexit status 2", Kind::Stack);
    assert_eq!(go.data.unwrap()["language"], "go");
    let py = only("Traceback (most recent call last):\n  File \"/app/shop.py\", line 3, in <module>\n    pay()\nValueError: no cart", Kind::Stack);
    assert_eq!(py.data.unwrap()["message"], "ValueError: no cart");
    let node = only("TypeError: x is undefined\n    at pay (/app/src/cart.js:3:9)\n    at Object.<anonymous> (/app/node_modules/m/index.js:1:1)", Kind::Stack);
    assert_eq!(node.data.unwrap()["language"], "node");
    all_plain("java.lang.IllegalStateException: no frames follow");
}

#[test]
fn detector_frontend() {
    let ng = only("Initial chunk files | Names | Raw size | Estimated transfer size\nmain.js | main | 1.20 MB | 300.00 kB\nstyles.css | styles | 10.00 kB | 2.00 kB", Kind::Frontend);
    assert_eq!(ng.data.unwrap()["chunks"][0]["name"], "main.js");
    let diag = only("Error: src/app/cart.ts:12:5 - error TS2322: Type 'string' is not assignable.\n✘ [ERROR] Could not resolve \"x\"", Kind::Frontend);
    let d = diag.data.unwrap();
    assert_eq!(d["diagnostics"][0]["file"], "src/app/cart.ts");
    assert_eq!(d["diagnostics"][0]["line"], 12);
    let vite = only(
        "dist/assets/index-abc.js   12.34 kB │ gzip: 4.10 kB",
        Kind::Frontend,
    );
    assert_eq!(vite.data.unwrap()["chunks"][0]["size"], "12.34 kB");
    all_plain("Initial build done");
}

#[test]
fn detector_table() {
    let p = only("NAME                READY   STATUS    RESTARTS   AGE\nsvc-gateway-1       1/1     Running   0          2d\nshop-2              0/1     Pending   3          1h\n\nafter", Kind::Table);
    let d = p.data.unwrap();
    assert_eq!(
        d["header"],
        serde_json::json!(["NAME", "READY", "STATUS", "RESTARTS", "AGE"])
    );
    assert_eq!(d["rows"][1][2], "Pending");
    all_plain("Name   Ready   Status\nshop   1/1     Running");
}

#[test]
fn detector_files() {
    let df = only(
        "FROM alpine:3\nRUN apk add curl \\\n  && rm -rf /var/cache\nCOPY app /app\nCMD [\"/app\"]",
        Kind::File,
    );
    assert_eq!(df.data.unwrap()["language"], "dockerfile");
    let xml = only(
        "<?xml version=\"1.0\"?>\n<project>\n  <name>shop</name>\n</project>",
        Kind::File,
    );
    assert_eq!(xml.data.unwrap()["language"], "xml");
    let env = only("APP_NAME=shop\nAPP_PORT=8080\nLOG_LEVEL=info", Kind::File);
    assert_eq!(env.data.unwrap()["language"], "env");
    let sql = only("SELECT id, name\nFROM carts\nWHERE id = 1;", Kind::File);
    assert_eq!(sql.data.unwrap()["language"], "sql");
    all_plain("<open>\nnever closed");
}

#[test]
fn detector_yaml() {
    let p = only(
        "service_name: svc-gateway\nproject_name: shop\ncustom_subdomains:\n- api\n",
        Kind::Yaml,
    );
    assert_eq!(p.lines, [10, 14]);
    all_plain("Service name is: shop\nURL: https://example.com/x");
}

#[test]
fn detector_fields_marks_changed_values() {
    let p = only("state busy=false health=Progressing revision=r1\nstate busy=false health=Healthy revision=r1", Kind::Fields);
    let rows = p.data.unwrap()["rows"].clone();
    assert_eq!(rows[0]["changed"], serde_json::json!([]));
    assert_eq!(rows[1]["changed"], serde_json::json!(["health"]));
    all_plain("only=two pairs=here");
}

#[test]
fn detector_app_log() {
    let p = only("12:00:01.123 [main] INFO com.acme.Shop -- started\n12:00:02.456 [main] ERROR com.acme.Cart -- failed to pay", Kind::AppLog);
    let d = p.data.unwrap();
    assert_eq!(d["rows"][1]["level"], "ERROR");
    assert_eq!(d["rows"][1]["logger"], "com.acme.Cart");
    let j = only("{\"level\":\"info\",\"msg\":\"up\",\"time\":\"t1\"}\n{\"level\":\"warn\",\"msg\":\"slow\"}", Kind::AppLog);
    assert_eq!(j.data.unwrap()["rows"][1]["level"], "WARN");
    let bracket = only("[INFO] one\n[WARN] two", Kind::AppLog);
    assert_eq!(bracket.data.unwrap()["rows"][0]["message"], "one");
    all_plain("12:00:01.123 [main] NOTALEVEL x");
}

#[test]
fn detector_git() {
    let p = only(" > git fetch --no-tags -- git@example.com:acme/shop.git\nChecking out Revision 0123456789abcdef (main)\nCommit message: \"Fix the cart\"", Kind::Git);
    let d = p.data.unwrap();
    assert_eq!(d["branch"], "main");
    assert_eq!(d["subject"], "Fix the cart");
    all_plain(" > git status");
}

#[test]
fn detector_input() {
    let p = only(
        "Deploy to production?\nProceed or Abort\nApproved by dev",
        Kind::Input,
    );
    let d = p.data.unwrap();
    assert_eq!(
        (d["outcome"].as_str(), d["by"].as_str()),
        (Some("approved"), Some("dev"))
    );
    let w = only("Input requested\nProceed or Abort", Kind::Input);
    assert_eq!(w.data.unwrap()["outcome"], "waiting");
    all_plain("Deploy to production?");
}

#[test]
fn detector_k8s() {
    let p = only("deployment.apps/svc-gateway configured\nservice/svc-gateway unchanged\ndeployment \"svc-gateway\" successfully rolled out", Kind::K8s);
    let d = p.data.unwrap();
    assert_eq!(d["rows"][0]["resource"], "deployment.apps/svc-gateway");
    assert_eq!(d["rows"][2]["outcome"], "rolled out");
    let helm = only(
        "Release \"shop\" has been upgraded. Happy Helming!\nNAME: shop\nSTATUS: deployed",
        Kind::K8s,
    );
    assert_eq!(helm.data.unwrap()["rows"][0]["outcome"], "upgraded");
    all_plain("https://example.com/a configured");
}

#[test]
fn detector_fold_markers_of_other_tools() {
    let gh = only("::group::Install\nnpm ci\n::endgroup::\nafter", Kind::Group);
    assert_eq!(gh.lines, [10, 13]);
    assert_eq!(gh.data.unwrap()["tool"], "github");
    // Unbalanced: closes at the block's end.
    let open = only("##[group]Build\nmake\nmake test", Kind::Group);
    assert_eq!(open.lines, [10, 13]);
    let tc = only(
        "##teamcity[blockOpened name='compile']\nx\n##teamcity[blockClosed name='compile']",
        Kind::Group,
    );
    assert_eq!(tc.title.as_deref(), Some("compile"));
    let gl = only("section_start:1700000000:build[collapsed=true]\r\u{1b}[0KBuild it\nmake\nsection_end:1700000000:build", Kind::Group);
    assert_eq!(gl.data.unwrap()["tool"], "gitlab");
    let tr = only(
        "travis_fold:start:install\nx\ntravis_fold:end:install",
        Kind::Group,
    );
    assert_eq!(tr.title.as_deref(), Some("install"));
}

#[test]
fn a_past_deadline_leaves_plain_text() {
    let lines: Vec<String> = ["+ make", "{\"a\": 1}", "ok"].map(String::from).to_vec();
    let ps = parts(&lines, 0, Instant::now() - Duration::from_secs(1));
    assert_eq!(ps.len(), 1);
    assert_eq!(ps[0].kind, Kind::Plain);
    assert_eq!(ps[0].lines, [0, 3]);
}

/// Property: detectors cover any input exactly (random pool lines).
#[test]
fn parts_cover_any_body() {
    let mut rng = Rng(0xfeed_beef_0042);
    for _ in 0..300 {
        let text = String::from_utf8_lossy(&random_log(&mut rng)).into_owned();
        let _ = body(&text);
    }
}

// --- Cache --------------------------------------------------------------------

#[test]
fn console_notes_are_stripped_across_any_chunk_boundary() {
    let raw = b"Started by user \x1b[8mha:////4AmC+LCAA=\x1b[0mdev\r\nline two\r\n\x1b[8mha:AAAA\x1b[0m[Pipeline] sh\r\n+ ls\n";
    let (n, once) = clean_prefix(raw, true);
    assert_eq!(n, raw.len());
    assert_eq!(
        once,
        b"Started by user dev\nline two\n[Pipeline] sh\n+ ls\n"
    );
    for cut in 0..raw.len() {
        let mut carry = raw[..cut].to_vec();
        let (used, mut out) = clean_prefix(&carry, false);
        carry.drain(..used);
        carry.extend_from_slice(&raw[cut..]);
        let (_, rest) = clean_prefix(&carry, true);
        out.extend_from_slice(&rest);
        assert_eq!(out, once, "cut at {cut}");
    }
}

#[test]
fn the_cache_lists_clears_and_evicts_oldest_finished_first() {
    use super::cache::{clear, evict, usage};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let ctl = root.join("c1");
    std::fs::create_dir_all(&ctl).unwrap();
    for (i, finished) in [(1, true), (2, true), (3, false)] {
        std::fs::write(ctl.join(format!("aa-{i}.log")), vec![b'x'; 1000]).unwrap();
        if finished {
            std::fs::write(ctl.join(format!("aa-{i}.outline.json")), b"{}").unwrap();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let u = usage(root);
    assert_eq!((u.bytes, u.builds), (3004, 3));
    // Over a 2,100-byte cap: the oldest finished build goes; the running one stays.
    evict(root, 2_100, &ctl.join("aa-2.log"));
    assert!(!ctl.join("aa-1.log").exists());
    assert!(ctl.join("aa-2.log").exists() && ctl.join("aa-3.log").exists());
    // Under any cap the running one is never removed.
    evict(root, 0, &ctl.join("zz.log"));
    assert!(ctl.join("aa-3.log").exists());
    let c = clear(root);
    assert_eq!(c.removed_builds, 1);
    assert_eq!(usage(root).builds, 0);
}

/// A finished build's saved outline is used only while its log file is the
/// size it was parsed at.
#[tokio::test]
async fn a_saved_outline_is_used_only_for_the_same_log_size() {
    let dir = tempfile::tempdir().unwrap();
    let text = failed_fixture();
    let o = parse_all(text.as_bytes());
    let stem = super::cache::stem(dir.path(), "c1", "team/app", 7).unwrap();
    std::fs::create_dir_all(stem.parent().unwrap()).unwrap();
    let log = stem.with_extension("log");
    std::fs::write(&log, &text).unwrap();
    let saved = serde_json::json!({ "fetched": 99, "outline": o });
    std::fs::write(stem.with_extension("outline.json"), saved.to_string()).unwrap();
    let e = super::cache::entry(dir.path(), "c1", "team/app", 7)
        .await
        .unwrap();
    let e = e.lock().await;
    assert!(e.complete);
    assert_eq!(e.fetched, 99);
    assert_eq!(*e.outline(), o);
    // Another build whose log changed size is fetched again from the start.
    let stem2 = super::cache::stem(dir.path(), "c1", "team/app", 8).unwrap();
    std::fs::write(stem2.with_extension("log"), format!("{text}more\n")).unwrap();
    std::fs::write(stem2.with_extension("outline.json"), saved.to_string()).unwrap();
    let e2 = super::cache::entry(dir.path(), "c1", "team/app", 8)
        .await
        .unwrap();
    let e2 = e2.lock().await;
    assert!(!e2.complete);
    assert_eq!(
        std::fs::metadata(stem2.with_extension("log"))
            .unwrap()
            .len(),
        0
    );
}

// --- Performance ----------------------------------------------------------------

fn big_log(target: usize) -> Vec<u8> {
    // A whole build each time: the running one closed, then the failed one.
    let closed = stamped(&[
        "[Pipeline] }",
        "[Pipeline] // stage",
        "[Pipeline] }",
        "[Pipeline] // node",
    ]);
    let one = format!("{}{closed}{}", running_fixture(), failed_fixture());
    let mut out = Vec::with_capacity(target + one.len());
    while out.len() < target {
        out.extend_from_slice(one.as_bytes());
    }
    out
}

/// The scan's speed in this (unoptimised test) build, with a threshold that
/// fails on a regression of several times; the design's budget is for the
/// optimised daemon (8 MB in ≈ 115 ms).
#[test]
fn benchmark_structure_scan() {
    let text = big_log(4 * 1024 * 1024);
    let t = Instant::now();
    let o = parse_all(&text);
    let el = t.elapsed();
    let mb_s = text.len() as f64 / 1e6 / el.as_secs_f64();
    eprintln!(
        "structure scan: {} bytes, {} lines in {el:?} = {mb_s:.1} MB/s; {} stages, {} blocks",
        text.len(),
        o.lines,
        o.stages.len(),
        o.blocks.len()
    );
    assert!(mb_s > 4.0, "scan regressed to {mb_s:.1} MB/s");
}

#[allow(clippy::disallowed_methods)]
fn rss_kb() -> Option<u64> {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .ok()?;
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

/// 100 MB fed in 1 MiB chunks: time and the process's resident memory growth
/// stay bounded (the parser keeps the outline, never the text). Measured
/// with the otto-jenkins crate optimised (`--config
/// 'profile.test.package.otto-jenkins.opt-level=2'`): ≈ 0.5 s, +260 MB for
/// 414k blocks; the limits here also hold for an unoptimised run.
#[test]
#[ignore = "scale gate: cargo test -p otto-jenkins --lib -- --ignored hundred_mb"]
fn hundred_mb_log_scan_is_bounded() {
    let chunk = big_log(1024 * 1024);
    let before = rss_kb().unwrap_or(0);
    let t = Instant::now();
    let mut p = Parser::new();
    let mut fed = 0usize;
    while fed < 100 * 1024 * 1024 {
        p.feed(&chunk);
        fed += chunk.len();
    }
    p.finish();
    let el = t.elapsed();
    let after = rss_kb().unwrap_or(0);
    let o = p.outline();
    eprintln!(
        "100 MB: {} lines, {} blocks in {el:?}; RSS +{} MB",
        o.lines,
        o.blocks.len(),
        after.saturating_sub(before) / 1024
    );
    assert!(el < Duration::from_secs(15), "{el:?}");
    assert!(
        after.saturating_sub(before) < 400 * 1024,
        "RSS grew by {} KB",
        after - before
    );
}

#[test]
#[allow(clippy::disallowed_methods)]
fn samples_local_measurement() {
    let Ok(dir) = std::env::var("OTTO_JENKINS_SAMPLES_DIR") else {
        return;
    };
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "log"))
        .collect();
    files.sort();
    let texts: Vec<Vec<u8>> = files.iter().map(|p| std::fs::read(p).unwrap()).collect();
    let total: usize = texts.iter().map(Vec::len).sum();
    let t = Instant::now();
    let outs: Vec<Outline> = texts.iter().map(|t| parse_all(t)).collect();
    let el = t.elapsed();
    let (mut lines, mut blocks, mut top, mut stages) = (0, 0, 0, 0);
    for (i, (text, o)) in texts.iter().zip(&outs).enumerate() {
        check_invariants(text, o);
        let mut rng = Rng(i as u64 + 7);
        assert_eq!(
            *o,
            chunked(text, &mut rng),
            "sample #{i}: chunked parse differs"
        );
        lines += o.lines;
        blocks += o.blocks.len();
        top += o.blocks.iter().filter(|b| b.parent.is_none()).count();
        stages += o.stages.len();
        let failed = o
            .stages
            .iter()
            .filter(|s| s.status == StageStatus::Failed)
            .count();
        eprintln!(
            "#{i}: {} lines, {} stages, {} blocks ({} top), result {:?}, errors {}, failed stages {failed}",
            o.lines, o.stages.len(), o.blocks.len(), o.blocks.iter().filter(|b| b.parent.is_none()).count(), o.result, o.errors
        );
    }
    let saved: usize = outs
        .iter()
        .map(|o| serde_json::to_vec(o).unwrap().len())
        .sum();
    eprintln!("ALL: {} files, {total} bytes, {lines} lines, {stages} stages, {blocks} blocks ({top} top-level), parse {el:?}, outlines {saved} bytes", files.len());
}
