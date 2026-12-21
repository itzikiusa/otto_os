//! Skill evaluation scoring, deterministic verification and benchmark analysis.
//! The host owns publication and supplies the latest ratings and validator
//! results after the worktree commands have finished.

use std::collections::{BTreeMap, BTreeSet};

use otto_core::domain::{
    DiffScore, EvalFinding, EvalIteration, EvalScore, GoldenTask, ScoreWeights, SignalScore,
    SkillEval,
};
use otto_core::eval_score::{
    compute_composite, diff_score, human_score, signal_from_cmd, signal_score,
};
use otto_core::Result;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Wall-clock cap per test/lint command during iteration scoring.
const CMD_TIMEOUT_SECS: u64 = 600;

/// Dropping a command future terminates its owned process group.
pub async fn cancellable<T>(
    cancel: &std::sync::atomic::AtomicBool,
    future: impl std::future::Future<Output = Result<T>>,
) -> Result<T> {
    tokio::select! {
        biased;
        _ = async {
            while !cancel.load(std::sync::atomic::Ordering::SeqCst) {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        } => Err(otto_core::Error::Conflict("evaluation cancelled".into())),
        result = future => result,
    }
}

/// Worktree evidence gathered outside the host's score publication lock.
pub struct IterationSignals {
    diff: DiffScore,
    tests: SignalScore,
    lint: SignalScore,
}

/// Run configured checks in order, stopping on cancellation before later checks.
pub async fn collect_iteration_signals(
    eval: &SkillEval,
    worktree: &str,
    golden: Option<&GoldenTask>,
    diff_base: Option<&str>,
    test_cmd: Option<&str>,
    lint_cmd: Option<&str>,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<IterationSignals> {
    // 1. Diff-quality signal over the iteration's changes.
    let diff = score_worktree_diff(worktree, diff_base).await;

    // 2. Tests + lint + optional build / required fixture command signals.
    let mut tests = cancellable(cancel, run_cmd_signal(worktree, test_cmd, cancel)).await?;
    let lint = cancellable(cancel, run_cmd_signal(worktree, lint_cmd, cancel)).await?;

    // Run any golden `build_cmd` and `eval.config["required_checks"]` deterministic
    // fixture commands; any failure marks the deterministic test signal failed
    // with the exact failing check name so an LLM judge can never override it.
    let extra_checks = collect_required_fixture_checks(eval, golden);
    if !extra_checks.is_empty() {
        let outcomes = cancellable(
            cancel,
            run_required_fixture_checks(worktree, &extra_checks, cancel),
        )
        .await?;
        apply_fixture_outcomes(&mut tests, &outcomes);
    }

    Ok(IterationSignals { diff, tests, lint })
}

impl IterationSignals {
    /// Combine the worktree results with the freshly read iteration.
    pub fn into_score(self, iter: &EvalIteration, weights: &ScoreWeights) -> EvalScore {
        let Self { diff, tests, lint } = self;
        // 3. Review signal from the iteration's validator findings.
        let (review, review_passed) = review_signal(iter);

        // 4. Human rating signal (when present).
        let human = human_score(iter.human_rating, &iter.human_note, &iter.human_rater);

        let mut score = EvalScore {
            tests,
            lint,
            diff,
            review,
            human,
            weights: weights.clone(),
            composite: 0.0,
            proof_status: String::new(),
            done_score: 0,
        };
        finalize_eval_score(&mut score, review_passed);

        score
    }
}

/// Re-derive an iteration's score after a human rating change WITHOUT re-running
/// commands: re-reads the persisted signals, updates the human signal,
/// recomputes the verification status, and recomputes the composite.
/// Deterministic and cheap — a star rating never re-runs tests.
pub fn rescore_with_human(iter: &EvalIteration, rating: u8, note: &str, rater: &str) -> EvalScore {
    // A recorded zero weight is intentional (e.g. lint-only scoring). Only an
    // absent score needs defaults; EvalScore::default already supplies them.
    let mut score = iter.scoring.clone().unwrap_or_default();
    let (_, review_passed) = review_signal(iter);
    score.human = human_score(Some(rating), note, rater);
    finalize_eval_score(&mut score, review_passed);
    score
}

/// Refresh only validator evidence after retry; original test/lint commands
/// are not re-run. Admission cleared the published score until this succeeds.
pub fn rescore_validation(iter: &EvalIteration, previous: Option<EvalScore>) -> EvalScore {
    let mut score = previous.unwrap_or_default();
    let (review, review_passed) = review_signal(iter);
    score.review = review;
    score.human = human_score(iter.human_rating, &iter.human_note, &iter.human_rater);
    finalize_eval_score(&mut score, review_passed);
    score
}

fn finalize_eval_score(score: &mut EvalScore, review_passed: bool) {
    score.composite = compute_composite(score);
    let any_failed = (score.tests.ran && score.tests.score < 100.0)
        || (score.lint.ran && score.lint.score < 100.0)
        || (score.review.ran && !review_passed);
    let status = if any_failed {
        "failed"
    } else if score.diff.ran
        && score.tests.ran
        && score.tests.score >= 100.0
        && looks_like_test_command(&score.tests.detail)
    {
        "passed"
    } else if score.tests.ran
        || score.lint.ran
        || score.diff.ran
        || score.review.ran
        || score.human.rating.is_some()
    {
        "partial"
    } else {
        "missing"
    };
    score.proof_status = status.to_string();
    score.done_score = score.composite.round().clamp(0.0, 100.0) as u8;
}

/// True if `cmd` looks like a recognized test/quality runner (not a trivial `true`).
fn looks_like_test_command(cmd: &str) -> bool {
    let c = cmd.to_lowercase();
    const NEEDLES: &[&str] = &[
        "cargo test",
        "cargo nextest",
        "go test",
        "npm test",
        "npm run test",
        "npm run check",
        "yarn test",
        "pnpm test",
        "jest",
        "vitest",
        "playwright test",
        "pytest",
        "python -m pytest",
        "go vet",
        "cargo clippy",
        "svelte-check",
        "ctest",
        "gradle test",
        "mvn test",
        "rspec",
        "phpunit",
    ];
    NEEDLES.iter().any(|n| c.contains(n))
}

fn is_risky_file(path: &str) -> bool {
    let p = path.to_lowercase();
    if p.contains("migrations/")
        || p.ends_with(".sql")
        || p.starts_with(".github/workflows/")
        || p == "cargo.toml"
        || p.ends_with("/cargo.toml")
        || p == "package.json"
        || p.ends_with("/package.json")
    {
        return true;
    }
    let base = p.rsplit('/').next().unwrap_or(&p);
    const RISKY_WORDS: &[&str] = &[
        "auth",
        "rbac",
        "policy",
        "secret",
        "secrets",
        "keychain",
        "sandbox",
        "netguard",
        "permission",
        "permissions",
        "password",
        "passwords",
        "crypto",
        "token",
        "tokens",
        "credential",
        "credentials",
    ];
    base.split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| !w.is_empty())
        .any(|w| RISKY_WORDS.contains(&w))
}

async fn score_worktree_diff(cwd: &str, base: Option<&str>) -> DiffScore {
    let git = otto_git::LocalGit::new(cwd);
    if git.rev_parse("HEAD").await.is_err() {
        return DiffScore::default();
    }
    let target = match base {
        Some(b) => otto_git::DiffTarget::Range(b.to_string(), "HEAD".to_string()),
        None => otto_git::DiffTarget::Working,
    };
    let opts = otto_git::DiffOpts {
        summary: true,
        ..otto_git::DiffOpts::default()
    };
    let Ok(resp) = git.diff_with(&target, &opts).await else {
        return DiffScore::default();
    };
    if resp.files.is_empty() {
        return DiffScore::default();
    }
    let files = resp.files.len() as u32;
    let additions: u32 = resp.files.iter().filter_map(|f| f.added).sum();
    let deletions: u32 = resp.files.iter().filter_map(|f| f.deleted).sum();
    let risky_files: Vec<&str> = resp
        .files
        .iter()
        .map(|f| f.path.as_str())
        .filter(|p| is_risky_file(p))
        .collect();
    let migration_touched = risky_files
        .iter()
        .any(|s| s.contains("migrations/") || s.ends_with(".sql"));
    let loc = (additions + deletions) as usize;
    // Diff-alone risk (excludes test/review failure penalties so signals are not double-counted).
    let mut risk: i32 = ((loc / 20) as i32).min(40) + ((risky_files.len() as i32) * 8).min(32) + 10;
    if migration_touched {
        risk += 10;
    }
    diff_score(
        files,
        additions,
        deletions,
        risky_files.len() as u32,
        risk.clamp(0, 100) as u8,
    )
}

/// Format the execution outcome of a command signal, preserving timeouts,
/// cancellations, and spawn errors so downstream classification distinguishes
/// infrastructure failures from quality regressions (OT-33.09).
fn format_cmd_outcome(cmd: &str, run: &otto_core::domain::CmdRun) -> String {
    if run.success {
        format!("`{cmd}` → passed")
    } else if run.exit_code == -1 && run.output.to_ascii_lowercase().contains("timed out") {
        let first = run.output.lines().next().unwrap_or("timed out").trim();
        format!("`{cmd}` → timed out ({first})")
    } else if run.exit_code == -1 && run.output.to_ascii_lowercase().contains("cancelled") {
        format!("`{cmd}` → cancelled")
    } else if run.exit_code == -1 && !run.output.trim().is_empty() {
        let first = run.output.lines().next().unwrap_or("command error").trim();
        format!("`{cmd}` → error ({first})")
    } else {
        format!("`{cmd}` → failed (exit {})", run.exit_code)
    }
}

/// Run a test/lint command (if configured) with an explicit timeout and map it
/// to a 0/100 gate signal preserving timeout/infra failure outcomes.
async fn run_cmd_signal_with_timeout(
    cwd: &str,
    cmd: Option<&str>,
    timeout_secs: u64,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<SignalScore> {
    match cmd {
        Some(c) if !c.trim().is_empty() => {
            let run = crate::verify_command::run(cwd, c, timeout_secs, cancel).await;
            let ok = run.success;
            Ok(signal_from_cmd(true, ok, format_cmd_outcome(c, &run)))
        }
        _ => Ok(SignalScore::default()),
    }
}

/// Run a test/lint command (if configured) and map it to a 0/100 gate signal.
async fn run_cmd_signal(
    cwd: &str,
    cmd: Option<&str>,
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<SignalScore> {
    run_cmd_signal_with_timeout(cwd, cmd, CMD_TIMEOUT_SECS, cancel).await
}

/// Score one validation from its findings: start at 100 and subtract per
/// finding by severity. `passed` = no `fail`-severity findings.
pub fn score_findings(findings: &[EvalFinding]) -> (bool, f64) {
    let mut score = 100.0_f64;
    let mut passed = true;
    for f in findings {
        let sev = f.severity.as_str();
        if sev.eq_ignore_ascii_case("fail")
            || sev.eq_ignore_ascii_case("error")
            || sev.eq_ignore_ascii_case("critical")
        {
            score -= 25.0;
            passed = false;
        } else if sev.eq_ignore_ascii_case("warn")
            || sev.eq_ignore_ascii_case("warning")
            || sev.eq_ignore_ascii_case("major")
        {
            score -= 8.0;
        } else {
            score -= 2.0;
        }
    }
    (passed, score.clamp(0.0, 100.0))
}

/// Aggregate the iteration's validator findings into `(SignalScore, passed)`.
/// Returns `(default, true)` when the iteration has no validators.
pub fn review_signal(iter: &EvalIteration) -> (SignalScore, bool) {
    if iter.agents.is_empty() {
        return (SignalScore::default(), true);
    }
    let mut findings = Vec::new();
    for a in &iter.agents {
        findings.extend(a.findings.clone());
    }
    let (findings_passed, findings_score) = score_findings(&findings);
    let complete = iter.agents.iter().all(|agent| agent.status == "done");
    let passed = complete && findings_passed;
    let score = if complete { findings_score } else { 0.0 };
    (
        signal_score(true, score, format!("{} finding(s)", findings.len())),
        passed,
    )
}

// ---------------------------------------------------------------------------
// Deterministic fixture checks (OT-33.01)
// ---------------------------------------------------------------------------

/// One named deterministic check command configured on an evaluation or golden task.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RequiredFixtureCheck {
    pub name: String,
    pub cmd: String,
}

/// Execution outcome of a single deterministic fixture check.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeterministicCheckOutcome {
    pub name: String,
    pub cmd: String,
    pub passed: bool,
    pub detail: String,
}

/// Extract required deterministic fixture checks from `eval.config["required_checks"]`
/// and the golden task's `build_cmd` (if set).
pub fn collect_required_fixture_checks(
    eval: &SkillEval,
    golden: Option<&GoldenTask>,
) -> Vec<RequiredFixtureCheck> {
    let mut out = Vec::new();
    if let Some(g) = golden {
        let build = g.build_cmd.trim();
        if !build.is_empty() {
            out.push(RequiredFixtureCheck {
                name: "build".to_string(),
                cmd: build.to_string(),
            });
        }
    }
    if let Some(arr) = eval
        .config
        .get("required_checks")
        .and_then(|v| v.as_array())
    {
        for (idx, item) in arr.iter().enumerate() {
            if let Some(cmd) = item.as_str().map(str::trim).filter(|s| !s.is_empty()) {
                out.push(RequiredFixtureCheck {
                    name: format!("fixture-{}", idx + 1),
                    cmd: cmd.to_string(),
                });
            } else if let Some(obj) = item.as_object() {
                let cmd = obj
                    .get("cmd")
                    .and_then(|v| v.as_str())
                    .map(str::trim)
                    .unwrap_or("");
                if !cmd.is_empty() {
                    let name = obj
                        .get("name")
                        .and_then(|v| v.as_str())
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("fixture-{}", idx + 1));
                    out.push(RequiredFixtureCheck {
                        name,
                        cmd: cmd.to_string(),
                    });
                }
            }
        }
    }
    out
}

/// Execute required deterministic fixture checks in `cwd` sequentially (stopping
/// early on cancellation, capturing every failing check name).
pub async fn run_required_fixture_checks(
    cwd: &str,
    checks: &[RequiredFixtureCheck],
    cancel: &std::sync::atomic::AtomicBool,
) -> Result<Vec<DeterministicCheckOutcome>> {
    let mut outcomes = Vec::with_capacity(checks.len());
    for check in checks {
        if cancel.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(otto_core::Error::Conflict("evaluation cancelled".into()));
        }
        let run = crate::verify_command::run(cwd, &check.cmd, CMD_TIMEOUT_SECS, cancel).await;
        let passed = run.success;
        outcomes.push(DeterministicCheckOutcome {
            name: check.name.clone(),
            cmd: check.cmd.clone(),
            passed,
            detail: format!("{}: {}", check.name, format_cmd_outcome(&check.cmd, &run)),
        });
    }
    Ok(outcomes)
}

/// Merge extra deterministic fixture outcomes into the iteration's `tests`
/// [`SignalScore`] so any single failing fixture drives `tests.score = 0.0`
/// and surfaces the exact failing check name in `tests.detail`.
pub fn apply_fixture_outcomes(tests: &mut SignalScore, outcomes: &[DeterministicCheckOutcome]) {
    if outcomes.is_empty() {
        return;
    }
    let failed: Vec<&DeterministicCheckOutcome> = outcomes.iter().filter(|o| !o.passed).collect();
    let base_ok = !tests.ran || tests.score >= 100.0;
    tests.ran = true;
    if !failed.is_empty() || !base_ok {
        tests.score = 0.0;
    } else {
        tests.score = 100.0;
    }
    let summary: Vec<String> = outcomes.iter().map(|o| o.detail.clone()).collect();
    if tests.detail.trim().is_empty() {
        tests.detail = summary.join("; ");
    } else {
        tests.detail = format!("{}; {}", tests.detail, summary.join("; "));
    }
}

/// Return human-readable failure descriptions for every deterministic check
/// (`tests` / `lint`) that failed in `score`.
pub fn deterministic_check_failures(score: &EvalScore) -> Vec<String> {
    let mut failures = Vec::new();
    if score.tests.ran && score.tests.score < 100.0 {
        let detail = if score.tests.detail.trim().is_empty() {
            "required test/fixture command failed".to_string()
        } else {
            score.tests.detail.trim().to_string()
        };
        failures.push(format!("deterministic check failed: {detail}"));
    }
    if score.lint.ran && score.lint.score < 100.0 {
        let detail = if score.lint.detail.trim().is_empty() {
            "lint command failed".to_string()
        } else {
            score.lint.detail.trim().to_string()
        };
        failures.push(format!("deterministic lint check failed: {detail}"));
    }
    failures
}

// ---------------------------------------------------------------------------
// Blinded paired evaluation & statistical de-blinding (OT-33.03)
// ---------------------------------------------------------------------------

/// Unblinded candidate identity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CandidateSlot {
    A,
    B,
}

impl CandidateSlot {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::A => "a",
            Self::B => "b",
        }
    }
}

/// One masked presentation shown to a blinded evaluator (never leaks candidate
/// names, version labels, or baseline/improved roles).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlindedPresentation {
    pub example_id: String,
    /// `"forward"` (randomized initial order) or `"reversed"` (order-swapped check).
    pub direction: String,
    pub slot_x: CandidateSlot,
    pub slot_y: CandidateSlot,
    pub masked_x_id: String,
    pub masked_y_id: String,
}

/// Raw blinded judge output referencing only masked labels (`x` / `y` / `tie`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlindedJudgmentInput {
    pub score_x: f64,
    pub score_y: f64,
    /// `"x"` | `"y"` | `"tie"`.
    pub winner: String,
    #[serde(default)]
    pub rationale: String,
}

/// One matched example's blinded forward (and optional order-reversed) judgments.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PairedExampleInput {
    pub example_id: String,
    #[serde(default)]
    pub task: String,
    /// De-blinding key: `true` if masked Candidate X was Candidate A in the
    /// forward presentation (so in the reversed presentation Candidate X is B).
    pub forward_x_is_a: bool,
    pub forward: BlindedJudgmentInput,
    #[serde(default)]
    pub reversed: Option<BlindedJudgmentInput>,
}

/// De-blinded per-example outcome with order-reversal stability analysis.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PairedExampleReport {
    pub example_id: String,
    pub task: String,
    /// `"a"` | `"b"` | `"tie"` after de-blinding the forward pass.
    pub forward_winner: String,
    /// `"a"` | `"b"` | `"tie"` after de-blinding the reversed pass (when run).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reversed_winner: Option<String>,
    /// `true` when reversing candidate order changed the de-blinded winner.
    pub order_unstable: bool,
    /// `true` when the judge picked the same presentation slot (e.g. always X)
    /// across both forward and reversed orders — classic position bias.
    pub position_bias_detected: bool,
    pub score_a_mean: f64,
    pub score_b_mean: f64,
    /// Paired delta `score_b_mean - score_a_mean` (positive favors B).
    pub paired_delta: f64,
    /// Magnitude of delta shift between forward and reversed presentations.
    pub order_flip_gap: f64,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub forward_rationale: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reversed_rationale: Option<String>,
}

/// Aggregate de-blinded report over matched examples with variance stats and
/// explicit winner withholding when verdicts are unstable or conflicting.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BlindedPairReport {
    pub candidate_a: String,
    pub candidate_b: String,
    pub seed: u64,
    /// `"winner_a"` | `"winner_b"` | `"unstable"` | `"conflicting"` | `"tie"`.
    pub verdict: String,
    /// Winning candidate label, or `None` when withheld due to instability,
    /// conflicting evidence, or tie.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub winner: Option<String>,
    pub winner_withheld: bool,
    /// Mean paired delta (`B - A`) across matched examples.
    pub mean_delta: f64,
    /// Sample variance of paired deltas (`0.0` when fewer than 2 examples).
    pub variance: f64,
    pub std_dev: f64,
    pub std_error: f64,
    pub a_wins: usize,
    pub b_wins: usize,
    pub ties: usize,
    pub unstable_count: usize,
    /// Fraction of matched examples whose verdict stayed stable under order swap.
    pub stability_rate: f64,
    pub reasons: Vec<String>,
    pub examples: Vec<PairedExampleReport>,
}

/// SplitMix64 step used for deterministic, reproducible blinded order shuffling
/// and opaque masked candidate IDs.
fn splitmix64(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

/// Build randomized forward + order-reversed blinded presentations for each
/// matched example using opaque masked candidate IDs.
pub fn build_blinded_presentations(
    example_ids: &[String],
    seed: u64,
) -> Vec<(BlindedPresentation, BlindedPresentation)> {
    let mut rng = seed ^ 0x517c_c1b7_2722_0a95;
    example_ids
        .iter()
        .map(|ex_id| {
            let r1 = splitmix64(&mut rng);
            let r2 = splitmix64(&mut rng);
            let r3 = splitmix64(&mut rng);
            let x_is_a = (r1 & 1) == 0;
            let (fwd_x, fwd_y) = if x_is_a {
                (CandidateSlot::A, CandidateSlot::B)
            } else {
                (CandidateSlot::B, CandidateSlot::A)
            };
            let forward = BlindedPresentation {
                example_id: ex_id.clone(),
                direction: "forward".to_string(),
                slot_x: fwd_x,
                slot_y: fwd_y,
                masked_x_id: format!("cand-{:06x}", (r2 & 0xff_ffff)),
                masked_y_id: format!("cand-{:06x}", ((r2 >> 24) & 0xff_ffff)),
            };
            let reversed = BlindedPresentation {
                example_id: ex_id.clone(),
                direction: "reversed".to_string(),
                slot_x: fwd_y,
                slot_y: fwd_x,
                masked_x_id: format!("cand-{:06x}", (r3 & 0xff_ffff)),
                masked_y_id: format!("cand-{:06x}", ((r3 >> 24) & 0xff_ffff)),
            };
            (forward, reversed)
        })
        .collect()
}

/// Strip identifying candidate names or revision markers from text before
/// presenting it to a blinded judge.
pub fn strip_candidate_identifiers(text: &str, identifiers: &[&str]) -> String {
    let mut out = text.to_string();
    for id in identifiers {
        let trimmed = id.trim();
        if trimmed.len() >= 3 {
            out = out.replace(trimmed, "[redacted-candidate]");
        }
    }
    out
}

fn deblind_judgment(
    j: &BlindedJudgmentInput,
    x_is_a: bool,
) -> (f64, f64, &'static str, &'static str) {
    let sx = if j.score_x.is_finite() {
        j.score_x.clamp(0.0, 100.0)
    } else {
        0.0
    };
    let sy = if j.score_y.is_finite() {
        j.score_y.clamp(0.0, 100.0)
    } else {
        0.0
    };
    let (score_a, score_b) = if x_is_a { (sx, sy) } else { (sy, sx) };
    let raw_slot = match j.winner.trim().to_ascii_lowercase().as_str() {
        "x" | "candidate_x" | "candidate x" | "first" => "x",
        "y" | "candidate_y" | "candidate y" | "second" => "y",
        "tie" | "draw" | "equal" => "tie",
        _ => {
            if (sx - sy).abs() < 1e-6 {
                "tie"
            } else if sx > sy {
                "x"
            } else {
                "y"
            }
        }
    };
    let winner = match raw_slot {
        "x" => {
            if x_is_a {
                "a"
            } else {
                "b"
            }
        }
        "y" => {
            if x_is_a {
                "b"
            } else {
                "a"
            }
        }
        _ => "tie",
    };
    (score_a, score_b, winner, raw_slot)
}

/// De-blind paired forward/reversed judgments across matched examples, detect
/// order-reversal instability and position bias, compute paired delta +
/// variance statistics, and withhold a winner whenever evidence is unstable or
/// conflicting.
pub fn score_blinded_pairs(
    candidate_a: &str,
    candidate_b: &str,
    seed: u64,
    pairs: &[PairedExampleInput],
) -> BlindedPairReport {
    if pairs.is_empty() {
        return BlindedPairReport {
            candidate_a: candidate_a.to_string(),
            candidate_b: candidate_b.to_string(),
            seed,
            verdict: "tie".to_string(),
            winner: None,
            winner_withheld: true,
            mean_delta: 0.0,
            variance: 0.0,
            std_dev: 0.0,
            std_error: 0.0,
            a_wins: 0,
            b_wins: 0,
            ties: 0,
            unstable_count: 0,
            stability_rate: 1.0,
            reasons: vec!["no matched examples provided".to_string()],
            examples: Vec::new(),
        };
    }

    let mut examples = Vec::with_capacity(pairs.len());
    let mut deltas = Vec::with_capacity(pairs.len());
    let mut a_wins = 0usize;
    let mut b_wins = 0usize;
    let mut ties = 0usize;
    let mut unstable_count = 0usize;
    let mut missing_reversed_count = 0usize;
    let mut unstable_ids = Vec::new();
    let mut missing_reversed_ids = Vec::new();
    let mut bias_ids = Vec::new();

    for p in pairs {
        let (fa, fb, fwd_winner, fwd_slot) = deblind_judgment(&p.forward, p.forward_x_is_a);
        let fwd_delta = fb - fa;

        let (
            rev_winner,
            order_unstable,
            missing_rev,
            position_bias_detected,
            score_a_mean,
            score_b_mean,
            order_flip_gap,
            rev_rationale,
        ) = if let Some(rev) = &p.reversed {
            let (ra, rb, rw, rev_slot) = deblind_judgment(rev, !p.forward_x_is_a);
            let rev_delta = rb - ra;
            let unstable = fwd_winner != rw;
            // Classic position bias: evaluator picked the same slot ("x" both
            // times or "y" both times) even though candidates swapped slots.
            let pos_bias = fwd_slot != "tie" && fwd_slot == rev_slot;
            (
                Some(rw.to_string()),
                unstable,
                false,
                pos_bias,
                (fa + ra) / 2.0,
                (fb + rb) / 2.0,
                (fwd_delta - rev_delta).abs(),
                (!rev.rationale.trim().is_empty()).then(|| rev.rationale.clone()),
            )
        } else {
            // A forward-only result (score-only or failed reversed judge call)
            // has NOT passed order-reversal verification and must NEVER be
            // counted as stable or crown a blinded winner (OT-33.03).
            (None, true, true, false, fa, fb, 0.0, None)
        };

        let paired_delta = score_b_mean - score_a_mean;
        deltas.push(paired_delta);

        if missing_rev {
            missing_reversed_count += 1;
            missing_reversed_ids.push(p.example_id.clone());
            unstable_count += 1;
        } else if order_unstable {
            unstable_count += 1;
            unstable_ids.push(p.example_id.clone());
            if position_bias_detected {
                bias_ids.push(p.example_id.clone());
            }
        } else {
            match fwd_winner {
                "a" => a_wins += 1,
                "b" => b_wins += 1,
                _ => ties += 1,
            }
        }

        examples.push(PairedExampleReport {
            example_id: p.example_id.clone(),
            task: p.task.clone(),
            forward_winner: fwd_winner.to_string(),
            reversed_winner: rev_winner,
            order_unstable,
            position_bias_detected,
            score_a_mean,
            score_b_mean,
            paired_delta,
            order_flip_gap,
            forward_rationale: p.forward.rationale.clone(),
            reversed_rationale: rev_rationale,
        });
    }

    let n = deltas.len() as f64;
    let mean_delta = deltas.iter().sum::<f64>() / n;
    let variance = if deltas.len() >= 2 {
        deltas
            .iter()
            .map(|d| {
                let diff = d - mean_delta;
                diff * diff
            })
            .sum::<f64>()
            / (n - 1.0)
    } else {
        0.0
    };
    let std_dev = variance.sqrt();
    let std_error = if deltas.len() >= 2 {
        std_dev / n.sqrt()
    } else {
        0.0
    };
    let stability_rate = 1.0 - (unstable_count as f64 / n);

    const MIN_DECISIVE_DELTA: f64 = 2.0;
    let mut reasons = Vec::new();
    let (verdict, winner) = if missing_reversed_count > 0 {
        reasons.push(format!(
            "reversed-order blinded judgment missing on {} of {} example(s): {} — winner withheld until both orderings produce independent judgments",
            missing_reversed_count,
            pairs.len(),
            missing_reversed_ids.join(", ")
        ));
        if !unstable_ids.is_empty() {
            reasons.push(format!(
                "unstable verdict on {} example(s) after reversing candidate order: {}",
                unstable_ids.len(),
                unstable_ids.join(", ")
            ));
        }
        ("unstable".to_string(), None)
    } else if unstable_count > 0 {
        reasons.push(format!(
            "unstable verdict on {} of {} matched example(s) after reversing candidate order: {}",
            unstable_count,
            pairs.len(),
            unstable_ids.join(", ")
        ));
        if !bias_ids.is_empty() {
            reasons.push(format!(
                "position bias detected (evaluator favored the same presentation slot when swapped): {}",
                bias_ids.join(", ")
            ));
        }
        ("unstable".to_string(), None)
    } else if a_wins > 0 && b_wins > 0 {
        // Any split where both candidates win matched examples represents
        // conflicting evidence — withhold a winner even when margins are unequal.
        reasons.push(format!(
            "conflicting evidence across matched examples ({candidate_a} won {a_wins}, {candidate_b} won {b_wins}; mean delta {mean_delta:+.2}, SE {std_error:.2})"
        ));
        ("conflicting".to_string(), None)
    } else if mean_delta.abs() < MIN_DECISIVE_DELTA
        || (deltas.len() >= 2 && mean_delta.abs() <= std_error)
    {
        reasons.push(format!(
            "paired delta ({mean_delta:+.2}, SE {std_error:.2}) does not exceed noise threshold ({MIN_DECISIVE_DELTA:.1})"
        ));
        ("tie".to_string(), None)
    } else if mean_delta > 0.0 && b_wins >= a_wins {
        ("winner_b".to_string(), Some(candidate_b.to_string()))
    } else if mean_delta < 0.0 && a_wins >= b_wins {
        ("winner_a".to_string(), Some(candidate_a.to_string()))
    } else {
        reasons.push(format!(
            "win counts ({candidate_a}={a_wins}, {candidate_b}={b_wins}) conflict with mean paired delta ({mean_delta:+.2})"
        ));
        ("conflicting".to_string(), None)
    };

    let winner_withheld = winner.is_none();
    BlindedPairReport {
        candidate_a: candidate_a.to_string(),
        candidate_b: candidate_b.to_string(),
        seed,
        verdict,
        winner,
        winner_withheld,
        mean_delta,
        variance,
        std_dev,
        std_error,
        a_wins,
        b_wins,
        ties,
        unstable_count,
        stability_rate,
        reasons,
        examples,
    }
}

// ---------------------------------------------------------------------------
// Pass 5 Evaluation Rigor, Reproducibility & Diagnostics (OT-33.04..11, 22..25)
// ---------------------------------------------------------------------------

fn hash_str_sha256(input: &str) -> String {
    hex::encode(Sha256::digest(input.as_bytes()))
}

fn canonicalize_prompt_text(prompt: &str) -> String {
    prompt
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

fn token_ngrams(canonical: &str, n: usize) -> BTreeSet<String> {
    let words: Vec<&str> = canonical.split_whitespace().collect();
    if words.is_empty() {
        return BTreeSet::new();
    }
    if words.len() <= n {
        return BTreeSet::from([words.join(" ")]);
    }
    words.windows(n).map(|w| w.join(" ")).collect()
}

// --- OT-33.04: Detect duplicate tasks across training and evaluation sets ---

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EvalTaskSample {
    pub id: String,
    pub revision_id: String,
    pub prompt: String,
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DuplicateTaskMatch {
    pub training_id: String,
    pub training_revision: String,
    pub eval_id: String,
    pub eval_revision: String,
    /// `"exact" | "near_duplicate"`
    pub match_kind: String,
    pub similarity: f64,
    pub canonical_fingerprint: String,
    pub shared_excerpt: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DuplicateTaskReport {
    pub total_training: usize,
    pub total_eval: usize,
    pub duplicate_count: usize,
    pub contamination_detected: bool,
    pub matches: Vec<DuplicateTaskMatch>,
}

/// Detect exact and near-duplicate tasks across training and evaluation sets
/// (OT-33.04), identifying the exact input IDs and skill revisions involved.
pub fn detect_train_eval_duplicates(
    training: &[EvalTaskSample],
    evaluation: &[EvalTaskSample],
    similarity_threshold: f64,
) -> DuplicateTaskReport {
    let threshold = similarity_threshold.clamp(0.1, 1.0);
    let mut matches = Vec::new();
    let mut seen_keys: BTreeSet<(String, String, String, String)> = BTreeSet::new();
    for tr in training {
        let tr_canon = canonicalize_prompt_text(&tr.prompt);
        let tr_fp = hash_str_sha256(&tr_canon);
        let tr_grams = token_ngrams(&tr_canon, 3);
        for ev in evaluation {
            let ev_canon = canonicalize_prompt_text(&ev.prompt);
            let ev_fp = hash_str_sha256(&ev_canon);
            let (kind, sim) = if !tr_canon.is_empty() && tr_fp == ev_fp {
                ("exact", 1.0)
            } else {
                let ev_grams = token_ngrams(&ev_canon, 3);
                let inter = tr_grams.intersection(&ev_grams).count();
                let union = tr_grams.union(&ev_grams).count();
                let j = if union == 0 {
                    0.0
                } else {
                    inter as f64 / union as f64
                };
                if j >= threshold {
                    ("near_duplicate", j)
                } else {
                    continue;
                }
            };
            let dedup_key = (
                tr.id.clone(),
                tr.revision_id.clone(),
                ev.id.clone(),
                ev.revision_id.clone(),
            );
            if !seen_keys.insert(dedup_key) {
                continue;
            }
            matches.push(DuplicateTaskMatch {
                training_id: tr.id.clone(),
                training_revision: tr.revision_id.clone(),
                eval_id: ev.id.clone(),
                eval_revision: ev.revision_id.clone(),
                match_kind: kind.to_string(),
                similarity: sim,
                canonical_fingerprint: ev_fp,
                shared_excerpt: ev.prompt.chars().take(120).collect(),
            });
        }
    }
    DuplicateTaskReport {
        total_training: training.len(),
        total_eval: evaluation.len(),
        duplicate_count: matches.len(),
        contamination_detected: !matches.is_empty(),
        matches,
    }
}

// --- OT-33.05: Show score ranges over repeated runs with identical inputs ---

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RepeatedRunSample {
    pub input_id: String,
    pub revision_id: String,
    pub run_id: String,
    pub score: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ScoreRangeSummary {
    pub input_id: String,
    pub revision_id: String,
    pub run_ids: Vec<String>,
    pub sample_count: usize,
    pub scores: Vec<f64>,
    pub min: f64,
    pub q1: f64,
    pub median: f64,
    pub mean: f64,
    pub q3: f64,
    pub max: f64,
    pub range: f64,
    pub std_dev: f64,
}

fn percentile_sorted(sorted: &[f64], p: f64) -> f64 {
    if sorted.is_empty() {
        return 0.0;
    }
    if sorted.len() == 1 {
        return sorted[0];
    }
    let idx = p.clamp(0.0, 1.0) * ((sorted.len() - 1) as f64);
    let lo = idx.floor() as usize;
    let hi = idx.ceil() as usize;
    let frac = idx - (lo as f64);
    sorted[lo] + (sorted[hi] - sorted[lo]) * frac
}

/// Aggregate score ranges (min, Q1, median, mean, Q3, max, range, std_dev)
/// over repeated runs with identical `(input_id, revision_id)` (OT-33.05).
pub fn compute_repeated_score_ranges(samples: &[RepeatedRunSample]) -> Vec<ScoreRangeSummary> {
    let mut grouped: BTreeMap<(String, String), Vec<(String, f64)>> = BTreeMap::new();
    for s in samples {
        let clamped = if s.score.is_finite() {
            s.score.clamp(0.0, 100.0)
        } else {
            0.0
        };
        grouped
            .entry((s.input_id.clone(), s.revision_id.clone()))
            .or_default()
            .push((s.run_id.clone(), clamped));
    }

    let mut out = Vec::with_capacity(grouped.len());
    for ((input_id, revision_id), entries) in grouped {
        let run_ids: Vec<String> = entries.iter().map(|(id, _)| id.clone()).collect();
        let mut sorted: Vec<f64> = entries.iter().map(|(_, sc)| *sc).collect();
        sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
        let n = sorted.len();
        let mean = sorted.iter().sum::<f64>() / (n.max(1) as f64);
        let var = if n >= 2 {
            sorted.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / ((n - 1) as f64)
        } else {
            0.0
        };
        let min = sorted[0];
        let max = sorted[n - 1];
        out.push(ScoreRangeSummary {
            input_id,
            revision_id,
            run_ids,
            sample_count: n,
            scores: sorted.clone(),
            min,
            q1: percentile_sorted(&sorted, 0.25),
            median: percentile_sorted(&sorted, 0.50),
            mean,
            q3: percentile_sorted(&sorted, 0.75),
            max,
            range: max - min,
            std_dev: var.sqrt(),
        });
    }
    out
}

// --- OT-33.06: Compare improvement against extra token cost ---

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RevisionCostSample {
    pub input_id: String,
    pub revision_id: String,
    pub score: f64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default)]
    pub cost_usd: f64,
}

impl RevisionCostSample {
    pub fn total_tokens(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct TokenEfficiencyReport {
    pub input_id: String,
    pub baseline_revision: String,
    pub candidate_revision: String,
    pub baseline_score: f64,
    pub candidate_score: f64,
    pub score_delta: f64,
    pub baseline_tokens: u64,
    pub candidate_tokens: u64,
    pub token_delta: i64,
    pub cost_delta_usd: f64,
    /// Score points gained per 1,000 extra tokens (None when candidate used <= baseline tokens).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub points_per_1k_extra_tokens: Option<f64>,
    /// `"free_win" | "worthwhile" | "costly_gain" | "regression" | "neutral"`
    pub verdict: String,
}

/// Compare quality improvement against extra token/USD cost between two skill
/// revisions tested on the same input (OT-33.06).
pub fn compare_improvement_vs_token_cost(
    baseline: &RevisionCostSample,
    candidate: &RevisionCostSample,
) -> TokenEfficiencyReport {
    let score_delta = candidate.score - baseline.score;
    let base_tok = baseline.total_tokens();
    let cand_tok = candidate.total_tokens();
    let token_delta = (cand_tok as i64) - (base_tok as i64);
    let cost_delta_usd = candidate.cost_usd - baseline.cost_usd;

    let points_per_1k_extra_tokens = if token_delta > 0 {
        Some(score_delta / (token_delta as f64 / 1000.0))
    } else {
        None
    };

    let verdict = if score_delta < -0.5 {
        "regression"
    } else if score_delta > 0.5 && token_delta <= 0 {
        "free_win"
    } else if score_delta > 0.5 {
        if points_per_1k_extra_tokens.is_some_and(|r| r >= 2.0) {
            "worthwhile"
        } else {
            "costly_gain"
        }
    } else {
        "neutral"
    };

    TokenEfficiencyReport {
        input_id: candidate.input_id.clone(),
        baseline_revision: baseline.revision_id.clone(),
        candidate_revision: candidate.revision_id.clone(),
        baseline_score: baseline.score,
        candidate_score: candidate.score,
        score_delta,
        baseline_tokens: base_tok,
        candidate_tokens: cand_tok,
        token_delta,
        cost_delta_usd,
        points_per_1k_extra_tokens,
        verdict: verdict.to_string(),
    }
}

// --- OT-33.07: Pin the model and tool versions used by a benchmark ---

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BenchmarkPin {
    pub benchmark_id: String,
    pub input_id: String,
    pub revision_id: String,
    pub provider: String,
    pub model: String,
    pub cli_version: String,
    #[serde(default)]
    pub tool_versions: BTreeMap<String, String>,
    pub rubric_sha256: String,
    pub pinned_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct PinMismatch {
    pub field: String,
    pub pinned: String,
    pub observed: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BenchmarkPinVerification {
    pub benchmark_id: String,
    pub input_id: String,
    pub revision_id: String,
    pub exact_match: bool,
    pub mismatches: Vec<PinMismatch>,
}

fn is_unverified_pin_value(v: &str) -> bool {
    let t = v.trim();
    t.is_empty() || t.eq_ignore_ascii_case("unknown")
}

/// Verify an observed benchmark execution against its pinned model and tool
/// versions (OT-33.07). Missing/unknown model evidence is ALWAYS treated as
/// unverified (`exact_match == false`), never falsely matching `"unknown"`.
pub fn verify_benchmark_pin(
    pinned: &BenchmarkPin,
    observed: &BenchmarkPin,
) -> BenchmarkPinVerification {
    let mut mismatches = Vec::new();
    for (field, p, o) in [
        ("provider", &pinned.provider, &observed.provider),
        ("model", &pinned.model, &observed.model),
        ("cli_version", &pinned.cli_version, &observed.cli_version),
        (
            "rubric_sha256",
            &pinned.rubric_sha256,
            &observed.rubric_sha256,
        ),
    ] {
        let model_unverified =
            field == "model" && (is_unverified_pin_value(p) || is_unverified_pin_value(o));
        if model_unverified {
            mismatches.push(PinMismatch {
                field: field.to_string(),
                pinned: if is_unverified_pin_value(p) {
                    "unverified (unknown)".to_string()
                } else {
                    p.clone()
                },
                observed: if is_unverified_pin_value(o) {
                    "unverified (unknown)".to_string()
                } else {
                    o.clone()
                },
            });
        } else if p != o {
            mismatches.push(PinMismatch {
                field: field.to_string(),
                pinned: p.clone(),
                observed: o.clone(),
            });
        }
    }
    let all_tools: BTreeSet<&String> = pinned
        .tool_versions
        .keys()
        .chain(observed.tool_versions.keys())
        .collect();
    for tool in all_tools {
        let p = pinned
            .tool_versions
            .get(tool)
            .cloned()
            .unwrap_or_else(|| "<absent>".to_string());
        let o = observed
            .tool_versions
            .get(tool)
            .cloned()
            .unwrap_or_else(|| "<absent>".to_string());
        if p != o {
            mismatches.push(PinMismatch {
                field: format!("tool:{tool}"),
                pinned: p,
                observed: o,
            });
        }
    }
    BenchmarkPinVerification {
        benchmark_id: pinned.benchmark_id.clone(),
        input_id: observed.input_id.clone(),
        revision_id: observed.revision_id.clone(),
        exact_match: mismatches.is_empty(),
        mismatches,
    }
}

// --- OT-33.08: Show environmental differences that prevent a fair comparison ---

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EvalEnvironmentSnapshot {
    pub input_id: String,
    pub revision_id: String,
    pub provider: String,
    pub model: String,
    pub cli_version: String,
    pub os_arch: String,
    pub base_ref: String,
    pub dirty_worktree: bool,
    pub test_cmd: String,
    pub lint_cmd: String,
    pub fixture_sha256: String,
    pub criteria_sha256: String,
    #[serde(default)]
    pub tool_versions: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EnvironmentDifference {
    pub field: String,
    /// `"blocking" | "warning"`
    pub severity: String,
    pub revision_a_value: String,
    pub revision_b_value: String,
    pub impact: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EnvironmentComparisonReport {
    pub input_id: String,
    pub revision_a: String,
    pub revision_b: String,
    pub fair_comparison: bool,
    pub blocking_count: usize,
    pub warning_count: usize,
    pub differences: Vec<EnvironmentDifference>,
}

/// Compare the execution environments of two skill revisions tested against the
/// same input and flag differences that prevent a fair comparison (OT-33.08).
pub fn compare_eval_environments(
    env_a: &EvalEnvironmentSnapshot,
    env_b: &EvalEnvironmentSnapshot,
) -> EnvironmentComparisonReport {
    let mut diffs = Vec::new();
    let checks: &[(&str, &str, &str, &str, &str)] = &[
        (
            "provider",
            "blocking",
            &env_a.provider,
            &env_b.provider,
            "Different agent providers confound skill quality with provider capability.",
        ),
        (
            "model",
            "blocking",
            &env_a.model,
            &env_b.model,
            "Different underlying models invalidate direct score comparison.",
        ),
        (
            "base_ref",
            "blocking",
            &env_a.base_ref,
            &env_b.base_ref,
            "Revisions started from different repository commits.",
        ),
        (
            "fixture_sha256",
            "blocking",
            &env_a.fixture_sha256,
            &env_b.fixture_sha256,
            "Fixture setup differed between compared revisions.",
        ),
        (
            "criteria_sha256",
            "blocking",
            &env_a.criteria_sha256,
            &env_b.criteria_sha256,
            "Scoring rubric or weights changed between runs.",
        ),
        (
            "test_cmd",
            "blocking",
            &env_a.test_cmd,
            &env_b.test_cmd,
            "Different test commands ran for each revision.",
        ),
        (
            "lint_cmd",
            "warning",
            &env_a.lint_cmd,
            &env_b.lint_cmd,
            "Different lint commands may shift lint signals.",
        ),
        (
            "cli_version",
            "warning",
            &env_a.cli_version,
            &env_b.cli_version,
            "Agent CLI version changed between runs.",
        ),
        (
            "os_arch",
            "warning",
            &env_a.os_arch,
            &env_b.os_arch,
            "Different OS/architecture environments can affect tool output.",
        ),
    ];

    let is_unverified_value = |field: &str, v: &str| -> bool {
        let t = v.trim();
        let low = t.to_ascii_lowercase();
        if low.is_empty() || low == "unknown" {
            return matches!(field, "model" | "base_ref" | "fixture_sha256");
        }
        if field == "base_ref" && low == "head" {
            return true;
        }
        false
    };

    for &(field, severity, a_val, b_val, impact) in checks {
        if a_val != b_val {
            diffs.push(EnvironmentDifference {
                field: field.to_string(),
                severity: severity.to_string(),
                revision_a_value: a_val.to_string(),
                revision_b_value: b_val.to_string(),
                impact: impact.to_string(),
            });
        } else if is_unverified_value(field, a_val) {
            diffs.push(EnvironmentDifference {
                field: field.to_string(),
                severity: "blocking".to_string(),
                revision_a_value: a_val.to_string(),
                revision_b_value: b_val.to_string(),
                impact: format!(
                    "Unresolved or unrecorded `{field}` (`{a_val}`) prevents verifying a fair comparison."
                ),
            });
        }
    }
    if env_a.dirty_worktree != env_b.dirty_worktree {
        diffs.push(EnvironmentDifference {
            field: "dirty_worktree".to_string(),
            severity: "blocking".to_string(),
            revision_a_value: env_a.dirty_worktree.to_string(),
            revision_b_value: env_b.dirty_worktree.to_string(),
            impact: "Uncommitted local edits existed in only one revision's worktree.".to_string(),
        });
    }
    let all_tools: BTreeSet<&String> = env_a
        .tool_versions
        .keys()
        .chain(env_b.tool_versions.keys())
        .collect();
    for tool in all_tools {
        let a_v = env_a
            .tool_versions
            .get(tool)
            .cloned()
            .unwrap_or_else(|| "<absent>".to_string());
        let b_v = env_b
            .tool_versions
            .get(tool)
            .cloned()
            .unwrap_or_else(|| "<absent>".to_string());
        if a_v != b_v {
            diffs.push(EnvironmentDifference {
                field: format!("tool:{tool}"),
                severity: "warning".to_string(),
                revision_a_value: a_v,
                revision_b_value: b_v,
                impact: format!("Tool `{tool}` version drifted across runs."),
            });
        }
    }

    let blocking_count = diffs.iter().filter(|d| d.severity == "blocking").count();
    let warning_count = diffs.iter().filter(|d| d.severity == "warning").count();
    EnvironmentComparisonReport {
        input_id: env_a.input_id.clone(),
        revision_a: env_a.revision_id.clone(),
        revision_b: env_b.revision_id.clone(),
        fair_comparison: blocking_count == 0,
        blocking_count,
        warning_count,
        differences: diffs,
    }
}

// --- OT-33.09: Distinguish infrastructure failures from quality failures ---

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FailureClassification {
    pub input_id: String,
    pub revision_id: String,
    /// `"infrastructure" | "quality" | "none"`
    pub failure_class: String,
    /// e.g. `"timeout" | "rate_limit" | "network" | "worktree_error" | "oom_crash" | "test_failure" | "lint_failure" | "review_failure" | "passed"`
    pub category: String,
    pub retryable: bool,
    pub counts_as_quality_regression: bool,
    pub evidence: String,
}

/// Classify whether an evaluation outcome failed due to infrastructure (timeout,
/// 429 rate limit, network/DNS, OOM, git worktree error, missing binary,
/// cancelled) vs genuine skill quality (failing tests/fixtures, lint, or review
/// findings) (OT-33.09).
pub fn classify_eval_failure(
    input_id: &str,
    revision_id: &str,
    status: &str,
    error_note: &str,
    score: Option<&EvalScore>,
) -> FailureClassification {
    let lower_status = status.trim().to_ascii_lowercase();
    let lower_note = error_note.to_ascii_lowercase();

    let infra_patterns: &[(&str, &[&str])] = &[
        (
            "rate_limit",
            &["429", "rate limit", "too many requests", "quota exceeded"],
        ),
        (
            "timeout",
            &["timed out", "timeout", "deadline exceeded", "etimedout"],
        ),
        (
            "network",
            &[
                "connection refused",
                "dns",
                "econnreset",
                "network",
                "502 bad gateway",
                "503 service",
                "tls",
            ],
        ),
        (
            "oom_crash",
            &["out of memory", "sigkill", "killed (137)", "oom", "panic"],
        ),
        (
            "worktree_error",
            &[
                "git worktree",
                "cannot lock ref",
                "no space left",
                "spawn",
                "binary not found",
                "enoent",
            ],
        ),
        ("cancelled", &["cancelled", "canceled", "aborted by user"]),
    ];

    for &(cat, needles) in infra_patterns {
        if needles.iter().any(|n| lower_note.contains(n)) {
            return FailureClassification {
                input_id: input_id.to_string(),
                revision_id: revision_id.to_string(),
                failure_class: "infrastructure".to_string(),
                category: cat.to_string(),
                retryable: cat != "cancelled",
                counts_as_quality_regression: false,
                evidence: error_note.trim().to_string(),
            };
        }
    }

    if lower_status == "cancelled" {
        return FailureClassification {
            input_id: input_id.to_string(),
            revision_id: revision_id.to_string(),
            failure_class: "infrastructure".to_string(),
            category: "cancelled".to_string(),
            retryable: false,
            counts_as_quality_regression: false,
            evidence: if error_note.trim().is_empty() {
                "Evaluation run was cancelled.".to_string()
            } else {
                error_note.trim().to_string()
            },
        };
    }

    // Check command execution outcomes (timeouts / cancellations / spawn errors)
    // BEFORE classifying a failed test or lint command as a quality regression (OT-33.09).
    if let Some(sc) = score {
        let signal_details = [
            (
                sc.tests.ran && sc.tests.score < 100.0,
                sc.tests.detail.as_str(),
            ),
            (
                sc.lint.ran && sc.lint.score < 100.0,
                sc.lint.detail.as_str(),
            ),
            // Proof status is derived from the signals. Fixture failures are
            // included in tests.detail and validator failures in review.detail.
            (
                sc.review.ran && sc.proof_status == "failed",
                sc.review.detail.as_str(),
            ),
        ];
        for (failed, detail) in signal_details {
            if !failed || detail.trim().is_empty() {
                continue;
            }
            let lower_detail = detail.to_ascii_lowercase();
            for &(cat, needles) in infra_patterns {
                if needles.iter().any(|n| lower_detail.contains(n)) {
                    return FailureClassification {
                        input_id: input_id.to_string(),
                        revision_id: revision_id.to_string(),
                        failure_class: "infrastructure".to_string(),
                        category: cat.to_string(),
                        retryable: cat != "cancelled",
                        counts_as_quality_regression: false,
                        evidence: detail.trim().to_string(),
                    };
                }
            }
        }

        if sc.tests.ran && sc.tests.score < 100.0 {
            return FailureClassification {
                input_id: input_id.to_string(),
                revision_id: revision_id.to_string(),
                failure_class: "quality".to_string(),
                category: "test_failure".to_string(),
                retryable: false,
                counts_as_quality_regression: true,
                evidence: sc.tests.detail.clone(),
            };
        }
        if sc.lint.ran && sc.lint.score < 100.0 {
            return FailureClassification {
                input_id: input_id.to_string(),
                revision_id: revision_id.to_string(),
                failure_class: "quality".to_string(),
                category: "lint_failure".to_string(),
                retryable: false,
                counts_as_quality_regression: true,
                evidence: sc.lint.detail.clone(),
            };
        }
        if sc.proof_status == "failed" || (sc.review.ran && sc.review.score < 60.0) {
            return FailureClassification {
                input_id: input_id.to_string(),
                revision_id: revision_id.to_string(),
                failure_class: "quality".to_string(),
                category: "review_failure".to_string(),
                retryable: false,
                counts_as_quality_regression: true,
                evidence: if sc.review.detail.trim().is_empty() {
                    format!(
                        "proof_status={}, composite={:.1}",
                        sc.proof_status, sc.composite
                    )
                } else {
                    sc.review.detail.clone()
                },
            };
        }
    }

    if lower_status == "error" || lower_status == "failed" {
        return FailureClassification {
            input_id: input_id.to_string(),
            revision_id: revision_id.to_string(),
            failure_class: "infrastructure".to_string(),
            category: "runtime_error".to_string(),
            retryable: true,
            counts_as_quality_regression: false,
            evidence: error_note.trim().to_string(),
        };
    }

    FailureClassification {
        input_id: input_id.to_string(),
        revision_id: revision_id.to_string(),
        failure_class: "none".to_string(),
        category: "passed".to_string(),
        retryable: false,
        counts_as_quality_regression: false,
        evidence: String::new(),
    }
}

// --- OT-33.10: Capture minimal failing inputs from evaluation sessions ---

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MinimalFailingInput {
    pub input_id: String,
    pub revision_id: String,
    pub skill_name: String,
    pub minimal_prompt: String,
    pub failing_check: String,
    pub repro_command: String,
    pub failing_locations: Vec<String>,
    pub failure_class: String,
    pub original_prompt_chars: usize,
    pub minimal_prompt_chars: usize,
}

/// Distill the smallest reproducible failing input from an evaluation iteration
/// (stripping unrelated conversational filler, isolating the exact failing check,
/// file locations, and reproduction command) (OT-33.10).
pub fn capture_minimal_failing_input(
    input_id: &str,
    revision_id: &str,
    skill_name: &str,
    full_prompt: &str,
    repro_command: &str,
    iter: &EvalIteration,
) -> Option<MinimalFailingInput> {
    let class = classify_eval_failure(
        input_id,
        revision_id,
        &iter.status,
        &iter.note,
        iter.scoring.as_ref(),
    );
    let mut failing_locations = Vec::new();
    let mut primary_failure = String::new();

    for agent in &iter.agents {
        for f in &agent.findings {
            let sev = f.severity.to_ascii_lowercase();
            if matches!(sev.as_str(), "fail" | "error" | "critical") {
                if primary_failure.is_empty() {
                    primary_failure = f.issue.trim().to_string();
                }
                if let Some(loc) = f
                    .location
                    .as_deref()
                    .map(str::trim)
                    .filter(|l| !l.is_empty())
                {
                    if !failing_locations.contains(&loc.to_string()) {
                        failing_locations.push(loc.to_string());
                    }
                }
            }
        }
    }
    if primary_failure.is_empty() && class.failure_class != "none" {
        primary_failure = class.evidence.clone();
    }
    if primary_failure.is_empty() {
        return None;
    }

    // Identify critical tokens from the failing check/locations so reduction
    // never discards the failing input (even under `Context:` or past 280 chars).
    let failure_tokens: BTreeSet<String> = primary_failure
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_' && c != '/')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| s.len() >= 3)
        .collect();
    let carries_input_signal = |line: &str| -> bool {
        let lower = line.to_ascii_lowercase();
        let has_digit = line.chars().any(|c| c.is_ascii_digit());
        let has_data_marker = lower.contains("input")
            || lower.contains("error")
            || lower.contains("fail")
            || lower.contains("http")
            || lower.contains("retry")
            || lower.contains("status")
            || lower.contains("expected")
            || lower.contains("actual")
            || line.contains('=')
            || line.contains('`')
            || line.contains('"');
        let overlaps_failure = !failure_tokens.is_empty()
            && line
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_' && c != '/')
                .any(|w| failure_tokens.contains(&w.to_ascii_lowercase()));
        let overlaps_location = failing_locations
            .iter()
            .any(|loc| !loc.is_empty() && line.contains(loc.as_str()));
        has_digit || has_data_marker || overlaps_failure || overlaps_location
    };

    let non_empty_lines: Vec<&str> = full_prompt
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();

    // Keep all substantive lines and any line carrying failing-input data; only
    // drop pure conversational filler (`context:`, `background:`, `fyi`, `note:`)
    // that holds zero failure/input signal. Never truncate away a critical suffix!
    let mut kept_lines: Vec<&str> = Vec::new();
    for &trimmed in &non_empty_lines {
        let lower = trimmed.to_ascii_lowercase();
        let is_filler_prefix = lower.starts_with("context:")
            || lower.starts_with("background:")
            || lower.starts_with("note:")
            || lower.starts_with("fyi");
        if is_filler_prefix && !carries_input_signal(trimmed) {
            continue;
        }
        kept_lines.push(trimmed);
    }

    // Validate reduction: every input-signal line from the original prompt must
    // survive in `minimal_prompt`, otherwise preserve the full original prompt.
    let candidate = if kept_lines.is_empty() {
        full_prompt.trim().to_string()
    } else {
        kept_lines.join("\n")
    };
    let dropped_critical = non_empty_lines
        .iter()
        .any(|line| carries_input_signal(line) && !candidate.contains(*line));
    let minimal_prompt = if dropped_critical {
        full_prompt.trim().to_string()
    } else {
        candidate
    };

    Some(MinimalFailingInput {
        input_id: input_id.to_string(),
        revision_id: revision_id.to_string(),
        skill_name: skill_name.to_string(),
        minimal_prompt_chars: minimal_prompt.len(),
        original_prompt_chars: full_prompt.len(),
        minimal_prompt,
        failing_check: primary_failure,
        repro_command: repro_command.trim().to_string(),
        failing_locations,
        failure_class: class.failure_class,
    })
}

fn strip_yaml_frontmatter(skill: &str) -> &str {
    let mut lines = skill.split_inclusive('\n');
    let Some(first) = lines.next() else {
        return skill;
    };
    if first.trim() != "---" {
        return skill;
    }
    let mut offset = first.len();
    for line in lines {
        offset += line.len();
        if line.trim() == "---" {
            return &skill[offset..];
        }
    }
    skill
}

/// Count contiguous line-diff hunks in the skill instruction body (excluding
/// YAML frontmatter version bumps) to verify one isolated instruction edit (OT-33.11).
fn count_contiguous_edit_hunks(before: &str, after: &str) -> usize {
    let a: Vec<&str> = strip_yaml_frontmatter(before)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let b: Vec<&str> = strip_yaml_frontmatter(after)
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let n = a.len();
    let m = b.len();
    let mut lcs = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i][j] = if a[i] == b[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let (mut i, mut j) = (0usize, 0usize);
    let mut hunks = 0usize;
    let mut in_hunk = false;
    while i < n && j < m {
        if a[i] == b[j] {
            in_hunk = false;
            i += 1;
            j += 1;
        } else {
            if !in_hunk {
                hunks += 1;
                in_hunk = true;
            }
            if lcs[i + 1][j] >= lcs[i][j + 1] {
                i += 1;
            } else {
                j += 1;
            }
        }
    }
    if (i < n || j < m) && !in_hunk {
        hunks += 1;
    }
    hunks
}

// --- OT-33.11: Track behavior changes attributable to one instruction edit ---

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SingleEditOutcome {
    pub input_id: String,
    pub revision_id: String,
    pub score: f64,
    pub tests_passed: bool,
    pub findings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InstructionEditAttribution {
    pub input_id: String,
    pub from_revision: String,
    pub to_revision: String,
    pub single_edit_isolated: bool,
    pub added_instructions: Vec<String>,
    pub removed_instructions: Vec<String>,
    pub score_delta: f64,
    pub tests_changed: String,
    pub resolved_findings: Vec<String>,
    pub introduced_findings: Vec<String>,
    /// `"high" | "medium" | "low"`
    pub attribution_confidence: String,
    pub summary: String,
}

/// Track behavior changes attributable to a single instruction edit between two
/// skill revisions tested against the same input (OT-33.11).
pub fn track_single_edit_behavior_changes(
    before_skill: &str,
    after_skill: &str,
    before_outcome: &SingleEditOutcome,
    after_outcome: &SingleEditOutcome,
) -> InstructionEditAttribution {
    let b_lines: BTreeSet<&str> = before_skill
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    let a_lines: BTreeSet<&str> = after_skill
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();

    let added_instructions: Vec<String> = a_lines
        .difference(&b_lines)
        .map(|s| (*s).to_string())
        .collect();
    let removed_instructions: Vec<String> = b_lines
        .difference(&a_lines)
        .map(|s| (*s).to_string())
        .collect();

    let inputs_matched = !before_outcome.input_id.trim().is_empty()
        && before_outcome.input_id.trim() == after_outcome.input_id.trim();
    let hunk_count = count_contiguous_edit_hunks(before_skill, after_skill);
    // Require matched input identity AND exactly one contiguous instruction edit
    // hunk (two separate edits at different locations cannot be attributed cleanly).
    let single_edit_isolated = inputs_matched
        && hunk_count == 1
        && !(added_instructions.is_empty() && removed_instructions.is_empty());

    let old_f: BTreeSet<&String> = before_outcome.findings.iter().collect();
    let new_f: BTreeSet<&String> = after_outcome.findings.iter().collect();
    let resolved_findings: Vec<String> = old_f.difference(&new_f).map(|s| (*s).clone()).collect();
    let introduced_findings: Vec<String> = new_f.difference(&old_f).map(|s| (*s).clone()).collect();

    let score_delta = after_outcome.score - before_outcome.score;
    let tests_changed = match (before_outcome.tests_passed, after_outcome.tests_passed) {
        (false, true) => "fixed".to_string(),
        (true, false) => "regressed".to_string(),
        (true, true) => "stayed_passing".to_string(),
        (false, false) => "stayed_failing".to_string(),
    };

    let attribution_confidence = if single_edit_isolated
        && (score_delta.abs() >= 5.0
            || !resolved_findings.is_empty()
            || !introduced_findings.is_empty())
    {
        "high"
    } else if single_edit_isolated {
        "medium"
    } else {
        "low"
    };

    let summary = format!(
        "Edit {} -> {} on {} ({} added, {} removed): score {:+.1}, tests {}, {} resolved, {} introduced.",
        before_outcome.revision_id,
        after_outcome.revision_id,
        after_outcome.input_id,
        added_instructions.len(),
        removed_instructions.len(),
        score_delta,
        tests_changed,
        resolved_findings.len(),
        introduced_findings.len(),
    );

    InstructionEditAttribution {
        input_id: after_outcome.input_id.clone(),
        from_revision: before_outcome.revision_id.clone(),
        to_revision: after_outcome.revision_id.clone(),
        single_edit_isolated,
        added_instructions,
        removed_instructions,
        score_delta,
        tests_changed,
        resolved_findings,
        introduced_findings,
        attribution_confidence: attribution_confidence.to_string(),
        summary,
    }
}

// --- OT-33.22: Mark evaluations invalidated by changed scoring criteria ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScoringCriteriaSnapshot {
    pub weights: ScoreWeights,
    #[serde(default)]
    pub rubric: String,
    #[serde(default)]
    pub test_cmd: String,
    #[serde(default)]
    pub lint_cmd: String,
    #[serde(default)]
    pub required_checks: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CriteriaInvalidationStatus {
    pub input_id: String,
    pub revision_id: String,
    pub invalidated: bool,
    pub recorded_fingerprint: String,
    pub current_fingerprint: String,
    pub changed_fields: Vec<String>,
    pub reason: String,
}

/// Deterministic SHA-256 fingerprint of an evaluation's scoring criteria
/// (weights, rubric, test/lint commands, and required fixture checks) (OT-33.22).
pub fn scoring_criteria_fingerprint(criteria: &ScoringCriteriaSnapshot) -> String {
    let mut checks = criteria.required_checks.clone();
    checks.sort();
    let payload = format!(
        "t={:.4}|l={:.4}|d={:.4}|r={:.4}|h={:.4}|rubric={}|test={}|lint={}|checks={}",
        criteria.weights.tests,
        criteria.weights.lint,
        criteria.weights.diff,
        criteria.weights.review,
        criteria.weights.human,
        criteria.rubric.trim(),
        criteria.test_cmd.trim(),
        criteria.lint_cmd.trim(),
        checks.join("\u{1f}"),
    );
    hash_str_sha256(&payload)
}

/// Mark whether an evaluation was invalidated because active scoring criteria
/// changed after the run was scored (OT-33.22).
pub fn check_criteria_invalidation(
    input_id: &str,
    revision_id: &str,
    recorded: &ScoringCriteriaSnapshot,
    current: &ScoringCriteriaSnapshot,
) -> CriteriaInvalidationStatus {
    let rec_fp = scoring_criteria_fingerprint(recorded);
    let cur_fp = scoring_criteria_fingerprint(current);
    let mut changed = Vec::new();
    if (recorded.weights.tests - current.weights.tests).abs() > 1e-6
        || (recorded.weights.lint - current.weights.lint).abs() > 1e-6
        || (recorded.weights.diff - current.weights.diff).abs() > 1e-6
        || (recorded.weights.review - current.weights.review).abs() > 1e-6
        || (recorded.weights.human - current.weights.human).abs() > 1e-6
    {
        changed.push("weights".to_string());
    }
    if recorded.rubric.trim() != current.rubric.trim() {
        changed.push("rubric".to_string());
    }
    if recorded.test_cmd.trim() != current.test_cmd.trim() {
        changed.push("test_cmd".to_string());
    }
    if recorded.lint_cmd.trim() != current.lint_cmd.trim() {
        changed.push("lint_cmd".to_string());
    }
    let mut r_chk = recorded.required_checks.clone();
    let mut c_chk = current.required_checks.clone();
    r_chk.sort();
    c_chk.sort();
    if r_chk != c_chk {
        changed.push("required_checks".to_string());
    }

    let invalidated = rec_fp != cur_fp;
    let reason = if invalidated {
        format!(
            "Invalidated by changed scoring criteria ({}) — re-score before comparing or promoting.",
            changed.join(", ")
        )
    } else {
        "Scoring criteria match current active configuration.".to_string()
    };

    CriteriaInvalidationStatus {
        input_id: input_id.to_string(),
        revision_id: revision_id.to_string(),
        invalidated,
        recorded_fingerprint: rec_fp,
        current_fingerprint: cur_fp,
        changed_fields: changed,
        reason,
    }
}

// --- OT-33.23: Reuse identical fixture setup across competing skill versions ---

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct FixtureSetupSpec {
    pub fixture_id: String,
    pub input_id: String,
    pub base_ref: String,
    #[serde(default)]
    pub seed_files: BTreeMap<String, String>,
    #[serde(default)]
    pub setup_commands: Vec<String>,
    #[serde(default)]
    pub env_vars: BTreeMap<String, String>,
}

impl FixtureSetupSpec {
    /// Deterministic SHA-256 hash of the entire fixture setup so competing skill
    /// revisions can prove they ran on the exact identical starting state.
    pub fn setup_sha256(&self) -> String {
        let mut buf = String::new();
        buf.push_str(&self.fixture_id);
        buf.push('\0');
        buf.push_str(&self.base_ref);
        buf.push('\0');
        for (k, v) in &self.seed_files {
            buf.push_str(k);
            buf.push('=');
            buf.push_str(v);
            buf.push('\0');
        }
        for cmd in &self.setup_commands {
            buf.push_str(cmd);
            buf.push('\0');
        }
        for (k, v) in &self.env_vars {
            buf.push_str(k);
            buf.push('=');
            buf.push_str(v);
            buf.push('\0');
        }
        hash_str_sha256(&buf)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RevisionFixtureBinding {
    pub revision_id: String,
    pub input_id: String,
    pub observed_setup_sha256: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SharedFixtureVerification {
    pub fixture_id: String,
    pub input_id: String,
    pub canonical_setup_sha256: String,
    pub reused_identical: bool,
    pub matched_revisions: Vec<String>,
    pub drifted_revisions: Vec<String>,
}

/// Verify that all competing skill revisions reused the exact identical fixture
/// setup hash (OT-33.23).
pub fn verify_reused_fixture_setup(
    spec: &FixtureSetupSpec,
    bindings: &[RevisionFixtureBinding],
) -> SharedFixtureVerification {
    let base_ref = spec.base_ref.trim();
    let base_ref_valid = !base_ref.is_empty()
        && !base_ref.eq_ignore_ascii_case("head")
        && !base_ref.eq_ignore_ascii_case("unknown");
    let expected = spec.setup_sha256();
    let mut matched = Vec::new();
    let mut drifted = Vec::new();
    for b in bindings {
        let obs = b.observed_setup_sha256.trim();
        let obs_valid = !obs.is_empty() && !obs.eq_ignore_ascii_case("unknown");
        if base_ref_valid && obs_valid && obs == expected {
            matched.push(b.revision_id.clone());
        } else {
            drifted.push(b.revision_id.clone());
        }
    }
    SharedFixtureVerification {
        fixture_id: spec.fixture_id.clone(),
        input_id: spec.input_id.clone(),
        canonical_setup_sha256: expected,
        reused_identical: base_ref_valid && !matched.is_empty() && drifted.is_empty(),
        matched_revisions: matched,
        drifted_revisions: drifted,
    }
}

// --- OT-33.24: Highlight performance differences by language and task type ---

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LanguageTaskSample {
    pub input_id: String,
    pub language: String,
    pub task_type: String,
    pub revision_a: String,
    pub score_a: f64,
    pub revision_b: String,
    pub score_b: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LanguageTaskBucket {
    pub language: String,
    pub task_type: String,
    pub count: usize,
    pub input_ids: Vec<String>,
    pub mean_a: f64,
    pub mean_b: f64,
    pub delta: f64,
    /// `"gain" | "regression" | "neutral"`
    pub highlight: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LanguageTaskBreakdown {
    pub revision_a: String,
    pub revision_b: String,
    pub buckets: Vec<LanguageTaskBucket>,
    pub biggest_gain: Option<String>,
    pub biggest_regression: Option<String>,
}

/// Segment matched revision performance by `(language, task_type)` and highlight
/// meaningful gains and regressions (OT-33.24).
pub fn breakdown_by_language_and_task(samples: &[LanguageTaskSample]) -> LanguageTaskBreakdown {
    let rev_a = samples
        .first()
        .map(|s| s.revision_a.clone())
        .unwrap_or_default();
    let rev_b = samples
        .first()
        .map(|s| s.revision_b.clone())
        .unwrap_or_default();
    let mut grouped: BTreeMap<(String, String), Vec<&LanguageTaskSample>> = BTreeMap::new();
    for s in samples {
        let lang = if s.language.trim().is_empty() {
            "unknown".to_string()
        } else {
            s.language.trim().to_ascii_lowercase()
        };
        let task = if s.task_type.trim().is_empty() {
            "general".to_string()
        } else {
            s.task_type.trim().to_ascii_lowercase()
        };
        grouped.entry((lang, task)).or_default().push(s);
    }

    let mut buckets = Vec::with_capacity(grouped.len());
    for ((language, task_type), rows) in grouped {
        let count = rows.len();
        let mean_a = rows.iter().map(|r| r.score_a).sum::<f64>() / (count as f64);
        let mean_b = rows.iter().map(|r| r.score_b).sum::<f64>() / (count as f64);
        let delta = mean_b - mean_a;
        let highlight = if delta >= 5.0 {
            "gain"
        } else if delta <= -5.0 {
            "regression"
        } else {
            "neutral"
        };
        buckets.push(LanguageTaskBucket {
            language,
            task_type,
            count,
            input_ids: rows.iter().map(|r| r.input_id.clone()).collect(),
            mean_a,
            mean_b,
            delta,
            highlight: highlight.to_string(),
        });
    }

    let biggest_gain = buckets
        .iter()
        .filter(|b| b.delta > 0.0)
        .max_by(|a, b| {
            a.delta
                .partial_cmp(&b.delta)
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|b| format!("{}/{} ({:+.1})", b.language, b.task_type, b.delta));
    let biggest_regression = buckets
        .iter()
        .filter(|b| b.delta < 0.0)
        .min_by(|a, b| {
            a.delta
                .partial_cmp(&b.delta)
                .unwrap_or(std::cmp::Ordering::Equal)
        })
        .map(|b| format!("{}/{} ({:+.1})", b.language, b.task_type, b.delta));

    LanguageTaskBreakdown {
        revision_a: rev_a,
        revision_b: rev_b,
        buckets,
        biggest_gain,
        biggest_regression,
    }
}

// --- OT-33.25: Export a reproducible evaluation recipe without private examples ---

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RecipeExampleInput {
    pub id: String,
    pub prompt: String,
    pub language: String,
    pub task_type: String,
    #[serde(default)]
    pub private: bool,
    #[serde(default)]
    pub test_cmd: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RecipeExportRequest {
    pub skill_name: String,
    pub revisions: Vec<String>,
    pub pin: BenchmarkPin,
    pub criteria: ScoringCriteriaSnapshot,
    pub fixture: FixtureSetupSpec,
    pub examples: Vec<RecipeExampleInput>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReproducibleEvalRecipe {
    pub schema_version: u32,
    pub skill_name: String,
    pub revisions: Vec<String>,
    pub benchmark_pin: BenchmarkPin,
    pub criteria_fingerprint: String,
    pub criteria: ScoringCriteriaSnapshot,
    pub fixture_setup_sha256: String,
    pub fixture_base_ref: String,
    pub fixture_setup_commands: Vec<String>,
    pub included_examples: Vec<RecipeExampleInput>,
    pub included_example_ids: Vec<String>,
    pub redacted_private_count: usize,
    pub recipe_sha256: String,
}

fn sanitize_public_text(raw: &str) -> String {
    let mut out = raw.to_string();
    // Redact local user home directory paths and common secret token prefixes.
    for prefix in ["/Users/", "/home/", "C:\\Users\\"] {
        while let Some(idx) = out.find(prefix) {
            let tail = &out[idx + prefix.len()..];
            let end = tail
                .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ',' | ';'))
                .map(|o| idx + prefix.len() + o)
                .unwrap_or(out.len());
            out.replace_range(idx..end, "<redacted-local-path>");
        }
    }
    for token_prefix in ["sk-", "ghp_", "xoxb-", "Bearer "] {
        while let Some(idx) = out.find(token_prefix) {
            let tail = &out[idx + token_prefix.len()..];
            let end = tail
                .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ')' | ',' | ';'))
                .map(|o| idx + token_prefix.len() + o)
                .unwrap_or(out.len());
            out.replace_range(idx..end, "<redacted-secret>");
        }
    }
    out
}

/// Export a reproducible evaluation recipe containing pinned model/tool
/// versions, criteria & fixture hashes, and ONLY non-private sanitized examples
/// (OT-33.25).
pub fn export_reproducible_recipe(req: &RecipeExportRequest) -> ReproducibleEvalRecipe {
    let mut included = Vec::new();
    let mut redacted_private_count = 0usize;
    for ex in &req.examples {
        if ex.private {
            redacted_private_count += 1;
            continue;
        }
        included.push(RecipeExampleInput {
            id: ex.id.clone(),
            prompt: sanitize_public_text(&ex.prompt),
            language: ex.language.clone(),
            task_type: ex.task_type.clone(),
            private: false,
            test_cmd: sanitize_public_text(&ex.test_cmd),
        });
    }
    let included_example_ids: Vec<String> = included.iter().map(|e| e.id.clone()).collect();
    let sanitized_criteria = ScoringCriteriaSnapshot {
        weights: req.criteria.weights.clone(),
        rubric: sanitize_public_text(&req.criteria.rubric),
        test_cmd: sanitize_public_text(&req.criteria.test_cmd),
        lint_cmd: sanitize_public_text(&req.criteria.lint_cmd),
        required_checks: req
            .criteria
            .required_checks
            .iter()
            .map(|c| sanitize_public_text(c))
            .collect(),
    };
    let criteria_fingerprint = scoring_criteria_fingerprint(&sanitized_criteria);
    let fixture_setup_sha256 = req.fixture.setup_sha256();
    let sanitized_cmds: Vec<String> = req
        .fixture
        .setup_commands
        .iter()
        .map(|c| sanitize_public_text(c))
        .collect();
    let mut sanitized_pin = req.pin.clone();
    // Never leak private example text via pin.input_id.
    let any_private_prompt_leak = req.examples.iter().filter(|e| e.private).any(|e| {
        let p = e.prompt.trim();
        !p.is_empty()
            && (sanitized_pin.input_id.contains(p)
                || p.starts_with(sanitized_pin.input_id.as_str()))
    });
    if any_private_prompt_leak {
        sanitized_pin.input_id = format!("redacted-{}", sanitized_pin.benchmark_id);
    } else {
        sanitized_pin.input_id = sanitize_public_text(&sanitized_pin.input_id);
    }

    let recipe_digest_input = format!(
        "{}|{}|{}|{}|{}",
        req.skill_name,
        req.revisions.join(","),
        criteria_fingerprint,
        fixture_setup_sha256,
        included_example_ids.join(","),
    );
    ReproducibleEvalRecipe {
        schema_version: 1,
        skill_name: req.skill_name.clone(),
        revisions: req.revisions.clone(),
        benchmark_pin: sanitized_pin,
        criteria_fingerprint,
        criteria: sanitized_criteria,
        fixture_setup_sha256,
        fixture_base_ref: sanitize_public_text(&req.fixture.base_ref),
        fixture_setup_commands: sanitized_cmds,
        included_examples: included,
        included_example_ids,
        redacted_private_count,
        recipe_sha256: hash_str_sha256(&recipe_digest_input),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;

    #[test]
    fn blinded_pair_detects_order_reversal_instability_and_withholds_winner() {
        // Judge exhibits classic position bias: always picks Candidate X (first
        // slot) both in forward order (where X=A) and reversed order (where X=B).
        let report = score_blinded_pairs(
            "skill-v1",
            "skill-v2",
            42,
            &[PairedExampleInput {
                example_id: "ex-1".into(),
                task: "implement retry backoff".into(),
                forward_x_is_a: true,
                forward: BlindedJudgmentInput {
                    score_x: 92.0,
                    score_y: 78.0,
                    winner: "x".into(),
                    rationale: "Candidate X is cleaner".into(),
                },
                reversed: Some(BlindedJudgmentInput {
                    score_x: 91.0,
                    score_y: 79.0,
                    winner: "x".into(),
                    rationale: "Candidate X is cleaner".into(),
                }),
            }],
        );
        assert_eq!(report.verdict, "unstable");
        assert!(report.winner.is_none());
        assert!(report.winner_withheld);
        assert_eq!(report.unstable_count, 1);
        assert!(report.examples[0].order_unstable);
        assert!(report.examples[0].position_bias_detected);
        assert_eq!(report.examples[0].forward_winner, "a");
        assert_eq!(report.examples[0].reversed_winner.as_deref(), Some("b"));
        assert!(report.reasons.iter().any(|r| r.contains("ex-1")));
    }

    #[test]
    fn blinded_pair_withholds_winner_when_matched_examples_conflict() {
        let report = score_blinded_pairs(
            "skill-v1",
            "skill-v2",
            7,
            &[
                PairedExampleInput {
                    example_id: "ex-1".into(),
                    task: "task 1".into(),
                    forward_x_is_a: true,
                    forward: BlindedJudgmentInput {
                        score_x: 90.0,
                        score_y: 70.0,
                        winner: "x".into(),
                        rationale: String::new(),
                    },
                    reversed: Some(BlindedJudgmentInput {
                        score_x: 70.0,
                        score_y: 90.0,
                        winner: "y".into(),
                        rationale: String::new(),
                    }),
                },
                PairedExampleInput {
                    example_id: "ex-2".into(),
                    task: "task 2".into(),
                    forward_x_is_a: false,
                    forward: BlindedJudgmentInput {
                        score_x: 92.0,
                        score_y: 70.0,
                        winner: "x".into(),
                        rationale: String::new(),
                    },
                    reversed: Some(BlindedJudgmentInput {
                        score_x: 70.0,
                        score_y: 92.0,
                        winner: "y".into(),
                        rationale: String::new(),
                    }),
                },
            ],
        );
        assert_eq!(report.verdict, "conflicting");
        assert!(report.winner.is_none());
        assert!(report.winner_withheld);
        assert_eq!(report.a_wins, 1);
        assert_eq!(report.b_wins, 1);
        assert!(report.variance > 0.0);
        assert!(report.std_error > report.mean_delta.abs());
    }

    #[test]
    fn blinded_pair_crowns_stable_consistent_improvement_with_stats() {
        let plans = build_blinded_presentations(&["ex-1".into(), "ex-2".into()], 99);
        assert_eq!(plans.len(), 2);
        assert_ne!(plans[0].0.slot_x, plans[0].1.slot_x);

        let report = score_blinded_pairs(
            "skill-v1",
            "skill-v2",
            99,
            &[
                PairedExampleInput {
                    example_id: "ex-1".into(),
                    task: "t1".into(),
                    forward_x_is_a: plans[0].0.slot_x == CandidateSlot::A,
                    forward: BlindedJudgmentInput {
                        score_x: if plans[0].0.slot_x == CandidateSlot::A {
                            70.0
                        } else {
                            88.0
                        },
                        score_y: if plans[0].0.slot_x == CandidateSlot::A {
                            88.0
                        } else {
                            70.0
                        },
                        winner: if plans[0].0.slot_x == CandidateSlot::A {
                            "y"
                        } else {
                            "x"
                        }
                        .into(),
                        rationale: String::new(),
                    },
                    reversed: Some(BlindedJudgmentInput {
                        score_x: if plans[0].0.slot_x == CandidateSlot::A {
                            86.0
                        } else {
                            70.0
                        },
                        score_y: if plans[0].0.slot_x == CandidateSlot::A {
                            70.0
                        } else {
                            86.0
                        },
                        winner: if plans[0].0.slot_x == CandidateSlot::A {
                            "x"
                        } else {
                            "y"
                        }
                        .into(),
                        rationale: String::new(),
                    }),
                },
                PairedExampleInput {
                    example_id: "ex-2".into(),
                    task: "t2".into(),
                    forward_x_is_a: plans[1].0.slot_x == CandidateSlot::A,
                    forward: BlindedJudgmentInput {
                        score_x: if plans[1].0.slot_x == CandidateSlot::A {
                            72.0
                        } else {
                            90.0
                        },
                        score_y: if plans[1].0.slot_x == CandidateSlot::A {
                            90.0
                        } else {
                            72.0
                        },
                        winner: if plans[1].0.slot_x == CandidateSlot::A {
                            "y"
                        } else {
                            "x"
                        }
                        .into(),
                        rationale: String::new(),
                    },
                    reversed: Some(BlindedJudgmentInput {
                        score_x: if plans[1].0.slot_x == CandidateSlot::A {
                            92.0
                        } else {
                            72.0
                        },
                        score_y: if plans[1].0.slot_x == CandidateSlot::A {
                            72.0
                        } else {
                            92.0
                        },
                        winner: if plans[1].0.slot_x == CandidateSlot::A {
                            "x"
                        } else {
                            "y"
                        }
                        .into(),
                        rationale: String::new(),
                    }),
                },
            ],
        );
        assert_eq!(report.verdict, "winner_b");
        assert_eq!(report.winner.as_deref(), Some("skill-v2"));
        assert!(!report.winner_withheld);
        assert_eq!(report.b_wins, 2);
        assert_eq!(report.unstable_count, 0);
        assert!((report.stability_rate - 1.0).abs() < 1e-9);
        assert!((report.mean_delta - 18.0).abs() < 1e-9);
    }

    #[test]
    fn required_fixture_failure_overrides_passing_tests_and_judge() {
        let mut tests = signal_from_cmd(true, true, "`cargo test` → passed");
        apply_fixture_outcomes(
            &mut tests,
            &[DeterministicCheckOutcome {
                name: "schema-fixture".into(),
                cmd: "cargo test schema_fixture".into(),
                passed: false,
                detail: "schema-fixture: `cargo test schema_fixture` → failed".into(),
            }],
        );
        assert_eq!(tests.score, 0.0);
        let mut score = EvalScore {
            tests,
            review: signal_score(true, 100.0, "0 finding(s)"),
            ..Default::default()
        };
        finalize_eval_score(&mut score, true);
        assert_eq!(score.proof_status, "failed");
        let fails = deterministic_check_failures(&score);
        assert_eq!(fails.len(), 1);
        assert!(fails[0].contains("schema-fixture"));
    }

    #[test]
    fn ot_33_04_detects_exact_and_near_duplicate_train_eval_tasks() {
        let train = vec![EvalTaskSample {
            id: "train-1".into(),
            revision_id: "rev-a".into(),
            prompt: "Implement exponential backoff retry for HTTP 429 responses in Rust.".into(),
            tags: vec!["train".into()],
        }];
        let eval = vec![
            EvalTaskSample {
                id: "eval-dup".into(),
                revision_id: "rev-b".into(),
                prompt: "implement exponential backoff retry for http 429 responses in rust".into(),
                tags: vec!["held-out".into()],
            },
            EvalTaskSample {
                id: "eval-clean".into(),
                revision_id: "rev-b".into(),
                prompt: "Write a SQLite migration for user notification preferences.".into(),
                tags: vec!["held-out".into()],
            },
        ];
        let mut repeated = eval.clone();
        repeated.push(eval[0].clone());
        let rep = detect_train_eval_duplicates(&train, &repeated, 0.75);
        assert!(rep.contamination_detected);
        assert_eq!(rep.duplicate_count, 1);
        assert_eq!(rep.matches[0].training_id, "train-1");
        assert_eq!(rep.matches[0].eval_id, "eval-dup");
        assert_eq!(rep.matches[0].training_revision, "rev-a");
        assert_eq!(rep.matches[0].eval_revision, "rev-b");
        assert_eq!(rep.matches[0].match_kind, "exact");
    }

    #[test]
    fn ot_33_05_computes_score_ranges_over_repeated_runs() {
        let ranges = compute_repeated_score_ranges(&[
            RepeatedRunSample {
                input_id: "ex-1".into(),
                revision_id: "rev-a".into(),
                run_id: "r1".into(),
                score: 70.0,
            },
            RepeatedRunSample {
                input_id: "ex-1".into(),
                revision_id: "rev-a".into(),
                run_id: "r2".into(),
                score: 80.0,
            },
            RepeatedRunSample {
                input_id: "ex-1".into(),
                revision_id: "rev-a".into(),
                run_id: "r3".into(),
                score: 90.0,
            },
            RepeatedRunSample {
                input_id: "ex-1".into(),
                revision_id: "rev-b".into(),
                run_id: "r4".into(),
                score: 88.0,
            },
            RepeatedRunSample {
                input_id: "ex-1".into(),
                revision_id: "rev-b".into(),
                run_id: "r5".into(),
                score: 92.0,
            },
        ]);
        assert_eq!(ranges.len(), 2);
        let a = ranges.iter().find(|r| r.revision_id == "rev-a").unwrap();
        assert_eq!(a.input_id, "ex-1");
        assert_eq!(a.sample_count, 3);
        assert_eq!(a.min, 70.0);
        assert_eq!(a.median, 80.0);
        assert_eq!(a.max, 90.0);
        assert_eq!(a.range, 20.0);
        let b = ranges.iter().find(|r| r.revision_id == "rev-b").unwrap();
        assert_eq!(b.range, 4.0);
    }

    #[test]
    fn ot_33_06_compares_improvement_against_extra_token_cost() {
        let base = RevisionCostSample {
            input_id: "ex-cost-1".into(),
            revision_id: "rev-a".into(),
            score: 80.0,
            input_tokens: 2000,
            output_tokens: 1000,
            cost_usd: 0.03,
        };
        let costly = RevisionCostSample {
            input_id: "ex-cost-1".into(),
            revision_id: "rev-b".into(),
            score: 82.0,
            input_tokens: 9000,
            output_tokens: 4000,
            cost_usd: 0.14,
        };
        let rep = compare_improvement_vs_token_cost(&base, &costly);
        assert_eq!(rep.input_id, "ex-cost-1");
        assert_eq!(rep.baseline_revision, "rev-a");
        assert_eq!(rep.candidate_revision, "rev-b");
        assert_eq!(rep.score_delta, 2.0);
        assert_eq!(rep.token_delta, 10_000);
        assert_eq!(rep.verdict, "costly_gain");
        assert!((rep.points_per_1k_extra_tokens.unwrap() - 0.2).abs() < 1e-6);
    }

    #[test]
    fn ot_33_07_pins_model_and_tool_versions_and_detects_drift() {
        let mut tools_a = BTreeMap::new();
        tools_a.insert("rustc".into(), "1.82.0".into());
        tools_a.insert("node".into(), "22.11.0".into());
        let mut tools_b = tools_a.clone();
        tools_b.insert("node".into(), "23.0.0".into());
        let pin = BenchmarkPin {
            benchmark_id: "bench-1".into(),
            input_id: "ex-1".into(),
            revision_id: "rev-a".into(),
            provider: "claude".into(),
            model: "claude-sonnet-4-5".into(),
            cli_version: "1.0.12".into(),
            tool_versions: tools_a,
            rubric_sha256: "abc123".into(),
            pinned_at: "2026-12-20T00:00:00Z".into(),
        };
        let observed = BenchmarkPin {
            revision_id: "rev-b".into(),
            model: "claude-opus-4-5".into(),
            tool_versions: tools_b,
            ..pin.clone()
        };
        assert!(verify_benchmark_pin(&pin, &pin).exact_match);
        for label in ["", " unknown ", "UNKNOWN"] {
            let unknown = BenchmarkPin {
                model: label.into(),
                ..pin.clone()
            };
            let result = verify_benchmark_pin(&unknown, &unknown);
            assert!(!result.exact_match);
            assert_eq!(result.mismatches[0].field, "model");
        }
        let v = verify_benchmark_pin(&pin, &observed);
        assert!(!v.exact_match);
        assert_eq!(v.revision_id, "rev-b");
        assert!(v.mismatches.iter().any(|m| m.field == "model"));
        assert!(v.mismatches.iter().any(|m| m.field == "tool:node"));
    }

    #[test]
    fn ot_33_08_shows_environmental_differences_preventing_fair_comparison() {
        let a = EvalEnvironmentSnapshot {
            input_id: "ex-env".into(),
            revision_id: "rev-a".into(),
            provider: "claude".into(),
            model: "claude-sonnet-4-5".into(),
            cli_version: "1.0.12".into(),
            os_arch: "macos-arm64".into(),
            base_ref: "abc111".into(),
            dirty_worktree: false,
            test_cmd: "cargo test".into(),
            lint_cmd: "cargo clippy".into(),
            fixture_sha256: "fix-1".into(),
            criteria_sha256: "crit-1".into(),
            tool_versions: BTreeMap::new(),
        };
        let b = EvalEnvironmentSnapshot {
            revision_id: "rev-b".into(),
            model: "gpt-5".into(),
            base_ref: "def222".into(),
            ..a.clone()
        };
        let cmp = compare_eval_environments(&a, &b);
        assert!(!cmp.fair_comparison);
        assert_eq!(cmp.blocking_count, 2);
        assert_eq!(cmp.input_id, "ex-env");
        assert_eq!(cmp.revision_a, "rev-a");
        assert_eq!(cmp.revision_b, "rev-b");
    }

    #[test]
    fn ot_33_09_distinguishes_infrastructure_vs_quality_failures() {
        let infra = classify_eval_failure(
            "ex-fail",
            "rev-a",
            "error",
            "HTTP 429 rate limit exceeded during agent call",
            None,
        );
        assert_eq!(infra.failure_class, "infrastructure");
        assert_eq!(infra.category, "rate_limit");
        assert!(infra.retryable);
        assert!(!infra.counts_as_quality_regression);

        let qual_score = EvalScore {
            tests: signal_from_cmd(true, false, "`cargo test` → failed"),
            proof_status: "failed".into(),
            ..Default::default()
        };
        let qual = classify_eval_failure("ex-fail", "rev-b", "done", "", Some(&qual_score));
        assert_eq!(qual.failure_class, "quality");
        assert_eq!(qual.category, "test_failure");
        assert!(!qual.retryable);
        assert!(qual.counts_as_quality_regression);
    }

    #[test]
    fn ot_33_10_captures_minimal_failing_input_from_iteration() {
        let iter = EvalIteration {
            id: "it-1".into(),
            eval_id: "ev-1".into(),
            iter: 1,
            base_iter: None,
            skill_name: "retry-skill".into(),
            skill_before: String::new(),
            skill_after: None,
            impl_provider: "claude".into(),
            impl_session_id: None,
            impl_summary: String::new(),
            worktree_path: None,
            status: "done".into(),
            note: String::new(),
            score: 40.0,
            agents: vec![otto_core::domain::EvalValidationState {
                validation: "tests".into(),
                name: "tests".into(),
                provider: "claude".into(),
                model: String::new(),
                status: "done".into(),
                note: String::new(),
                passed: false,
                score: 40.0,
                session_id: None,
                findings: vec![otto_core::domain::EvalFinding {
                    severity: "fail".into(),
                    issue: "Retry loop ignores Retry-After header".into(),
                    suggestion: "Honor Retry-After seconds".into(),
                    location: Some("src/retry.rs:42".into()),
                }],
            }],
            improvement_summary: String::new(),
            skill_diff: String::new(),
            scoring: None,
            human_rating: None,
            human_note: String::new(),
            human_rater: String::new(),
            created_at: chrono::Utc::now(),
        };
        let prompt = "Context: long background story\nNote: extra chatter\nHandle HTTP 429 with Retry-After header.\n";
        let min = capture_minimal_failing_input(
            "ex-retry",
            "rev-a",
            "retry-skill",
            prompt,
            "cargo test retry_after",
            &iter,
        )
        .expect("captured minimal failure");
        assert_eq!(min.input_id, "ex-retry");
        assert_eq!(min.revision_id, "rev-a");
        assert!(min.minimal_prompt.contains("Retry-After"));
        assert!(!min.minimal_prompt.contains("long background story"));
        assert_eq!(min.failing_locations, vec!["src/retry.rs:42"]);
    }

    #[test]
    fn ot_33_11_tracks_behavior_changes_from_single_instruction_edit() {
        let before_skill = "---\nversion: 1.0.0\n---\n- Run tests\n";
        let after_skill =
            "---\nversion: 1.0.1\n---\n- Run tests\n- Respect Retry-After headers on 429\n";
        let a = SingleEditOutcome {
            input_id: "ex-retry".into(),
            revision_id: "1.0.0".into(),
            score: 65.0,
            tests_passed: false,
            findings: vec!["Ignored Retry-After header".into()],
        };
        let b = SingleEditOutcome {
            input_id: "ex-retry".into(),
            revision_id: "1.0.1".into(),
            score: 95.0,
            tests_passed: true,
            findings: vec![],
        };
        let attr = track_single_edit_behavior_changes(before_skill, after_skill, &a, &b);
        assert!(attr.single_edit_isolated);
        assert_eq!(attr.attribution_confidence, "high");
        assert_eq!(attr.tests_changed, "fixed");
        assert_eq!(attr.score_delta, 30.0);
        assert_eq!(attr.resolved_findings, vec!["Ignored Retry-After header"]);
    }

    #[test]
    fn ot_33_22_marks_evaluations_invalidated_by_changed_scoring_criteria() {
        let old = ScoringCriteriaSnapshot {
            weights: ScoreWeights::default(),
            rubric: "Check correctness".into(),
            test_cmd: "cargo test".into(),
            lint_cmd: "cargo clippy".into(),
            required_checks: vec!["schema".into()],
        };
        let mut new_c = old.clone();
        new_c.rubric = "Check correctness and zero allocations".into();
        new_c.required_checks.push("latency".into());

        let inv = check_criteria_invalidation("ex-1", "rev-a", &old, &new_c);
        assert!(inv.invalidated);
        assert!(inv.changed_fields.contains(&"rubric".to_string()));
        assert!(inv.changed_fields.contains(&"required_checks".to_string()));
        assert_eq!(inv.input_id, "ex-1");
        assert_eq!(inv.revision_id, "rev-a");
    }

    #[test]
    fn ot_33_23_reuses_identical_fixture_setup_across_competing_revisions() {
        let mut seeds = BTreeMap::new();
        seeds.insert("Cargo.toml".into(), "[package]\nname='demo'\n".into());
        let spec = FixtureSetupSpec {
            fixture_id: "fix-retry".into(),
            input_id: "ex-1".into(),
            base_ref: "main@abc123".into(),
            seed_files: seeds,
            setup_commands: vec!["cargo fetch".into()],
            env_vars: BTreeMap::new(),
        };
        let sha = spec.setup_sha256();
        let ok = verify_reused_fixture_setup(
            &spec,
            &[
                RevisionFixtureBinding {
                    revision_id: "rev-a".into(),
                    input_id: "ex-1".into(),
                    observed_setup_sha256: sha.clone(),
                },
                RevisionFixtureBinding {
                    revision_id: "rev-b".into(),
                    input_id: "ex-1".into(),
                    observed_setup_sha256: sha,
                },
            ],
        );
        assert!(ok.reused_identical);
        assert_eq!(ok.matched_revisions, vec!["rev-a", "rev-b"]);
        assert!(ok.drifted_revisions.is_empty());
    }

    #[test]
    fn ot_33_24_highlights_performance_by_language_and_task_type() {
        let breakdown = breakdown_by_language_and_task(&[
            LanguageTaskSample {
                input_id: "ex-rs-1".into(),
                language: "rust".into(),
                task_type: "bugfix".into(),
                revision_a: "rev-a".into(),
                score_a: 70.0,
                revision_b: "rev-b".into(),
                score_b: 92.0,
            },
            LanguageTaskSample {
                input_id: "ex-ts-1".into(),
                language: "typescript".into(),
                task_type: "refactor".into(),
                revision_a: "rev-a".into(),
                score_a: 88.0,
                revision_b: "rev-b".into(),
                score_b: 72.0,
            },
        ]);
        assert_eq!(breakdown.buckets.len(), 2);
        let rs = breakdown
            .buckets
            .iter()
            .find(|b| b.language == "rust")
            .unwrap();
        assert_eq!(rs.highlight, "gain");
        let ts = breakdown
            .buckets
            .iter()
            .find(|b| b.language == "typescript")
            .unwrap();
        assert_eq!(ts.highlight, "regression");
        assert!(breakdown
            .biggest_gain
            .as_deref()
            .unwrap()
            .contains("rust/bugfix"));
        assert!(breakdown
            .biggest_regression
            .as_deref()
            .unwrap()
            .contains("typescript/refactor"));
    }

    #[test]
    fn ot_33_25_exports_reproducible_recipe_without_private_examples() {
        let req = RecipeExportRequest {
            skill_name: "retry-skill".into(),
            revisions: vec!["rev-a".into(), "rev-b".into()],
            pin: BenchmarkPin {
                benchmark_id: "bench-1".into(),
                input_id: "ex-pub".into(),
                revision_id: "rev-b".into(),
                provider: "claude".into(),
                model: "claude-sonnet-4-5".into(),
                cli_version: "1.0.12".into(),
                tool_versions: BTreeMap::new(),
                rubric_sha256: "rub-1".into(),
                pinned_at: "2026-12-20T00:00:00Z".into(),
            },
            criteria: ScoringCriteriaSnapshot {
                weights: ScoreWeights::default(),
                rubric: "Check retry".into(),
                test_cmd: "cargo test".into(),
                lint_cmd: String::new(),
                required_checks: vec![],
            },
            fixture: FixtureSetupSpec {
                fixture_id: "fix-1".into(),
                input_id: "ex-pub".into(),
                base_ref: "abc123".into(),
                seed_files: BTreeMap::new(),
                setup_commands: vec!["cd /Users/alice/secret && cargo fetch".into()],
                env_vars: BTreeMap::new(),
            },
            examples: vec![
                RecipeExampleInput {
                    id: "ex-pub".into(),
                    prompt: "Test retry using /Users/alice/repo with token sk-secret123".into(),
                    language: "rust".into(),
                    task_type: "bugfix".into(),
                    private: false,
                    test_cmd: "cargo test".into(),
                },
                RecipeExampleInput {
                    id: "ex-priv".into(),
                    prompt: "Confidential client payroll formula".into(),
                    language: "rust".into(),
                    task_type: "bugfix".into(),
                    private: true,
                    test_cmd: "cargo test".into(),
                },
            ],
        };
        let recipe = export_reproducible_recipe(&req);
        assert_eq!(recipe.redacted_private_count, 1);
        assert_eq!(recipe.included_example_ids, vec!["ex-pub"]);
        assert!(!recipe.included_examples[0].prompt.contains("alice"));
        assert!(!recipe.included_examples[0].prompt.contains("sk-secret123"));
        assert!(!recipe.fixture_setup_commands[0].contains("alice"));
    }

    #[test]
    fn ot_33_03_missing_reversed_and_unequal_conflicts_withhold_winner() {
        // Missing reversed judgment must NOT count as stable or crown a winner.
        let missing_rev = score_blinded_pairs(
            "skill-a",
            "skill-b",
            7,
            &[PairedExampleInput {
                example_id: "ex-1".into(),
                task: "t1".into(),
                forward_x_is_a: true,
                forward: BlindedJudgmentInput {
                    score_x: 80.0,
                    score_y: 95.0,
                    winner: "y".into(),
                    rationale: "b better".into(),
                },
                reversed: None,
            }],
        );
        assert!(missing_rev.winner_withheld);
        assert!(missing_rev.winner.is_none());
        assert_eq!(missing_rev.stability_rate, 0.0);
        assert_eq!(missing_rev.unstable_count, 1);

        // Unequal margins (+30, +30, -3) where A won 1 and B won 2 MUST conflict.
        let mk_pair = |id: &str, a: f64, b: f64| {
            let w_fwd = if b > a { "y" } else { "x" };
            let w_rev = if b > a { "x" } else { "y" };
            PairedExampleInput {
                example_id: id.into(),
                task: id.into(),
                forward_x_is_a: true,
                forward: BlindedJudgmentInput {
                    score_x: a,
                    score_y: b,
                    winner: w_fwd.into(),
                    rationale: String::new(),
                },
                reversed: Some(BlindedJudgmentInput {
                    score_x: b,
                    score_y: a,
                    winner: w_rev.into(),
                    rationale: String::new(),
                }),
            }
        };
        let conflict = score_blinded_pairs(
            "skill-a",
            "skill-b",
            11,
            &[
                mk_pair("ex-1", 60.0, 90.0), // +30 for B
                mk_pair("ex-2", 60.0, 90.0), // +30 for B
                mk_pair("ex-3", 83.0, 80.0), // -3 for A
            ],
        );
        assert_eq!(conflict.verdict, "conflicting");
        assert!(conflict.winner_withheld);
        assert!(conflict.winner.is_none());
        assert_eq!(conflict.a_wins, 1);
        assert_eq!(conflict.b_wins, 2);
    }

    #[tokio::test]
    async fn ot_33_09_timed_out_test_command_classifies_as_infrastructure_timeout() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        let sig =
            run_cmd_signal_with_timeout(dir.path().to_str().unwrap(), Some("sleep 5"), 1, &cancel)
                .await
                .unwrap();
        assert!(sig.ran);
        assert_eq!(sig.score, 0.0);
        assert!(
            sig.detail.to_ascii_lowercase().contains("timed out"),
            "timeout must be preserved in detail: {}",
            sig.detail
        );
        let score = EvalScore {
            tests: sig,
            proof_status: "failed".into(),
            ..Default::default()
        };
        let cls = classify_eval_failure("ex-to", "rev-1", "done", "", Some(&score));
        assert_eq!(cls.failure_class, "infrastructure");
        assert_eq!(cls.category, "timeout");
        assert!(!cls.counts_as_quality_regression);
        assert!(cls.retryable);
    }

    #[test]
    fn ot_33_10_minimal_failure_retains_context_input_and_long_suffix() {
        let mut iter = EvalIteration {
            id: "it-1".into(),
            eval_id: "ev-1".into(),
            iter: 1,
            base_iter: None,
            skill_name: "retry".into(),
            skill_before: String::new(),
            skill_after: None,
            skill_diff: String::new(),
            impl_provider: "claude".into(),
            worktree_path: None,
            impl_session_id: None,
            impl_summary: String::new(),
            agents: vec![],
            score: 0.0,
            scoring: Some(EvalScore {
                tests: signal_from_cmd(true, false, "`cargo test` → failed (exit 1)"),
                proof_status: "failed".into(),
                ..Default::default()
            }),
            human_rating: None,
            human_note: String::new(),
            human_rater: String::new(),
            improvement_summary: String::new(),
            status: "done".into(),
            note: String::new(),
            created_at: chrono::Utc::now(),
        };
        let prompt1 = "Reproduce this failure\nContext: input is 429 with Retry-After 0";
        let cap1 =
            capture_minimal_failing_input("ex-1", "iter-1", "retry", prompt1, "cargo test", &iter)
                .expect("captured");
        assert!(
            cap1.minimal_prompt.contains("429") && cap1.minimal_prompt.contains("Retry-After 0"),
            "must retain Context failing input: {}",
            cap1.minimal_prompt
        );

        let padding = "A".repeat(300);
        let prompt2 = format!("{padding}\nCritical failing suffix: status=503 retry_after=0");
        iter.note = String::new();
        let cap2 =
            capture_minimal_failing_input("ex-2", "iter-1", "retry", &prompt2, "cargo test", &iter)
                .expect("captured");
        assert!(
            cap2.minimal_prompt.contains("status=503 retry_after=0"),
            "must retain critical suffix past 280 chars: {}",
            cap2.minimal_prompt
        );
    }

    #[test]
    fn ot_33_11_two_separate_edits_or_mismatched_inputs_are_not_isolated() {
        let before = "Line 1: alpha\nLine 2: beta\nLine 3: gamma\nLine 4: delta\n";
        let two_edits = "Line 1: alpha\nLine 1b: NEW FIRST RULE\nLine 2: beta\nLine 3: gamma\nLine 4: delta\nLine 5: NEW SECOND RULE\n";
        let attr_two = track_single_edit_behavior_changes(
            before,
            two_edits,
            &SingleEditOutcome {
                input_id: "task-1".into(),
                revision_id: "r1".into(),
                score: 70.0,
                tests_passed: true,
                findings: vec![],
            },
            &SingleEditOutcome {
                input_id: "task-1".into(),
                revision_id: "r2".into(),
                score: 75.0,
                tests_passed: true,
                findings: vec![],
            },
        );
        assert!(!attr_two.single_edit_isolated);
        assert_eq!(attr_two.attribution_confidence, "low");

        let one_edit =
            "Line 1: alpha\nLine 2: beta\nLine 2b: ONE RULE\nLine 3: gamma\nLine 4: delta\n";
        let attr_mismatch = track_single_edit_behavior_changes(
            before,
            one_edit,
            &SingleEditOutcome {
                input_id: "task-1".into(),
                revision_id: "r1".into(),
                score: 50.0,
                tests_passed: false,
                findings: vec![],
            },
            &SingleEditOutcome {
                input_id: "task-2".into(),
                revision_id: "r2".into(),
                score: 90.0,
                tests_passed: true,
                findings: vec![],
            },
        );
        assert!(!attr_mismatch.single_edit_isolated);
        assert_eq!(attr_mismatch.attribution_confidence, "low");
    }
}
