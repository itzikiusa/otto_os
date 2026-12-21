//! Provision isolated finding worktrees and verify fixes at specific revisions.
//!
//! New worktrees use an otto/fix branch. Existing worktrees retain dirty user
//! changes. Verification runs the linked test in the checkout of the resulting
//! fix revision, and can also run it against a baseline for comparison.

use std::path::{Path, PathBuf};
use std::time::Duration;

use otto_core::finding::Finding;
use otto_core::Error;

/// Upper bound on a verify run's linked-test execution (compile included).
const VERIFY_TEST_TIMEOUT: Duration = Duration::from_secs(20 * 60);

/// Explicit outcome of evidence-based verification. Unsupported runners and
/// zero-test runs are ALWAYS [`VerifyVerdict::Unverified`] (never `Verified`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyVerdict {
    /// At least one real test executed and passed against the resulting fix revision.
    Verified {
        evidence: String,
        runner: &'static str,
        tests_passed: u64,
    },
    /// A supported test runner executed and exited non-zero (or timed out).
    Failed {
        reason: String,
        runner: &'static str,
    },
    /// Verification could not substantiate the fix: missing fix commit, missing
    /// linked test, unsupported runner, missing runner binary, or 0 tests executed.
    Unverified { reason: String },
}

impl VerifyVerdict {
    pub fn into_result(self) -> Result<String, String> {
        match self {
            Self::Verified { evidence, .. } => Ok(evidence),
            Self::Failed { reason, .. } | Self::Unverified { reason } => Err(reason),
        }
    }
}

/// Target metadata for provisioning a finding fix worktree.
#[derive(Debug, Clone, Default)]
pub struct FixWorktreeTarget<'a> {
    /// PR number when the finding belongs to a PR review (`None` or `Some(0)` for local reviews).
    pub pr_number: Option<u64>,
    /// Reviewed head commit SHA (`B`) recorded by the PR review run.
    pub reviewed_head_sha: Option<&'a str>,
    /// Optional git credential so a missing reviewed commit can be fetched from `origin`.
    pub transport_credential: Option<otto_git::transport::TransportCredential>,
}

/// A resolved checkout directory for running verification against a concrete
/// fix revision. When `temporary` is true, [`Self::cleanup`] removes the
/// detached worktree after verification completes.
#[derive(Debug)]
pub struct VerifyCheckout {
    pub path: PathBuf,
    pub commit_sha: String,
    temporary: bool,
    repo_path: String,
}

impl VerifyCheckout {
    /// Remove a temporary detached verification worktree (no-op for persistent fix worktrees).
    pub async fn cleanup(self) {
        if !self.temporary {
            return;
        }
        let git = otto_git::LocalGit::new(&self.repo_path);
        let path_str = self.path.to_string_lossy().into_owned();
        let _ = git.worktree_remove(&path_str).await;
        if tokio::fs::try_exists(&self.path).await.unwrap_or(false) {
            let _ = tokio::fs::remove_dir_all(&self.path).await;
        }
    }
}

/// Whether a verify run passes: `Ok(evidence)` or `Err(why not)`.
///
/// Verification needs EVIDENCE. It used to pass with no linked test at all
/// (Fix → Verify went green before the fix agent had done anything), and with
/// a linked test *file* it ran `cargo test <file path>` in the user's checkout
/// — a filter no test name matches, so zero tests ran, cargo exited 0, and the
/// finding was "verified". Now: no linked test → unverified; the test runs in
/// the resulting fix revision's checkout; unsupported runners and runs that
/// execute zero tests are explicitly unverified. Deterministic under `OTTO_E2E`
/// (pass) so the hermetic E2E can reach `verified`.
pub async fn judge_verify(finding: &Finding, worktree: Option<&Path>) -> Result<String, String> {
    judge_verify_verdict(finding, worktree).await.into_result()
}

/// Structured twin of [`judge_verify`] distinguishing [`VerifyVerdict::Verified`],
/// [`VerifyVerdict::Failed`], and [`VerifyVerdict::Unverified`].
pub async fn judge_verify_verdict(finding: &Finding, worktree: Option<&Path>) -> VerifyVerdict {
    if e2e_mode() {
        return VerifyVerdict::Verified {
            evidence: "e2e".to_string(),
            runner: "e2e",
            tests_passed: 1,
        };
    }
    let Some(worktree) = worktree else {
        return VerifyVerdict::Unverified {
            reason: "unverified: fix worktree unavailable — cannot run the linked test".to_string(),
        };
    };
    let Some(test) = finding
        .linked_test
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return VerifyVerdict::Unverified {
            reason:
                "unverified: no linked test — nothing substantiates the fix; add a regression test first"
                    .to_string(),
        };
    };
    run_linked_test(worktree, test).await
}

fn e2e_mode() -> bool {
    otto_core::e2e::isolated()
}

/// Supported automated test runners Otto can vouch for during finding verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TestRunnerKind {
    Cargo,
    Go,
    Node,
}

impl TestRunnerKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Cargo => "cargo",
            Self::Go => "go",
            Self::Node => "node",
        }
    }
}

/// Concrete command plan to run a finding's `linked_test` inside a checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
struct TestRunnerPlan {
    kind: TestRunnerKind,
    program: &'static str,
    args: Vec<String>,
    cwd: PathBuf,
    /// When `Some`, only `--- PASS:` / passed test names matching one of these
    /// expected test names count as verification (prevents unrelated sibling
    /// tests in the same package from falsely verifying a missing/skipped test).
    expected_go_tests: Option<Vec<String>>,
}

/// Extract exported Go `Test*` function names declared in a `*_test.go` file
/// (Go's `testing` package requires `func TestXxx(*testing.T)` where the char
/// after `Test` is not an ASCII lowercase letter, or `func Test(`).
fn extract_go_test_names(source: &str) -> Vec<String> {
    let mut names = Vec::new();
    for line in source.lines() {
        let trimmed = line.trim_start();
        let Some(rest) = trimmed.strip_prefix("func ") else {
            continue;
        };
        let rest = rest.trim_start();
        if !rest.starts_with("Test") {
            continue;
        }
        let name: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        let after = rest[name.len()..].trim_start();
        if !after.starts_with('(') {
            continue;
        }
        let valid_go_test_name = name == "Test"
            || name
                .as_bytes()
                .get(4)
                .is_some_and(|b| !b.is_ascii_lowercase());
        if valid_go_test_name && !names.contains(&name) {
            names.push(name);
        }
    }
    names
}

/// Outcome of planning a `linked_test` against the verified checkout.
#[derive(Debug, Clone, PartialEq, Eq)]
enum LinkedTestPlanOutcome {
    Ready(TestRunnerPlan),
    /// The linked test file does not exist in the verified revision or has no
    /// runnable test cases.
    Unverified(String),
}

/// How to run a linked test with cargo: `(manifest_path, args)` relative to
/// the worktree. A linked test is either a test NAME (`mod::name` / `name`)
/// or a test FILE (what the regression watcher records):
/// - `<pkg>/tests/<stem>.rs` → `--manifest-path <pkg>/Cargo.toml --test <stem>`
///   (that integration-test target, every test in it);
/// - any other `.rs` file → the nearest package's tests filtered by the file
///   stem (unit-test names carry their module path, e.g. `foo::tests::…`);
/// - `<file>.rs::name` → the file's plan, filtered to `name`;
/// - a name → `cargo test <last :: segment>` at the root.
///
/// `None` for a non-Rust test — there is no cargo runner for it.
fn cargo_test_plan(worktree: &Path, test: &str) -> Option<(Option<String>, Vec<String>)> {
    // `path/to/file.rs::test_name` — a file plus a name filter.
    let (file, name_filter) = match test.split_once(".rs::") {
        Some((f, n)) if !n.trim().is_empty() => (
            format!("{f}.rs"),
            Some(n.rsplit("::").next().unwrap_or(n).to_string()),
        ),
        _ => (test.to_string(), None),
    };
    if !file.ends_with(".rs") {
        if file.contains('/') || file.contains('.') {
            return None;
        }
        let name = file.rsplit("::").next().unwrap_or(&file).to_string();
        return Some((None, vec![name]));
    }
    let rel = Path::new(&file);
    let stem = rel.file_stem()?.to_string_lossy().into_owned();
    // Nearest ancestor directory holding a Cargo.toml (within the worktree).
    let mut pkg: Option<&Path> = None;
    let mut cur = rel.parent();
    while let Some(dir) = cur {
        if worktree.join(dir).join("Cargo.toml").is_file() {
            pkg = Some(dir);
            break;
        }
        cur = dir.parent();
    }
    let pkg_dir = pkg.unwrap_or(Path::new(""));
    let manifest = if pkg_dir.as_os_str().is_empty() {
        None
    } else {
        Some(pkg_dir.join("Cargo.toml").to_string_lossy().into_owned())
    };
    let tests_dir = pkg_dir.join("tests");
    let in_tests_dir = rel.parent() == Some(tests_dir.as_path());
    let mut args = if in_tests_dir {
        vec!["--test".to_string(), stem]
    } else {
        vec![name_filter.clone().unwrap_or(stem)]
    };
    if in_tests_dir {
        if let Some(n) = name_filter {
            args.push(n);
        }
    }
    Some((manifest, args))
}

/// Dispatch a `linked_test` to a supported runner (`cargo`, `go test`, or
/// `node --test`), requiring any file-based linked test to actually exist at
/// the verified revision and restricting execution to the linked test's own
/// test cases (never letting unrelated sibling passes in the same package
/// count as verification — OT-15.28).
fn plan_linked_test_strict(worktree: &Path, test: &str) -> LinkedTestPlanOutcome {
    let trimmed = test.trim();
    if trimmed.is_empty() {
        return LinkedTestPlanOutcome::Unverified(
            "unverified: empty linked test reference".to_string(),
        );
    }

    // 1. Rust (`cargo test`): requires the referenced `.rs` file (when a path
    //    is given) to exist at the verified revision, plus a `Cargo.toml`.
    let rs_file = match trimmed.split_once(".rs::") {
        Some((f, _)) => Some(format!("{f}.rs")),
        None if trimmed.ends_with(".rs") => Some(trimmed.to_string()),
        None => None,
    };
    if let Some(ref f) = rs_file {
        if !worktree.join(f).is_file() {
            return LinkedTestPlanOutcome::Unverified(format!(
                "unverified: linked test file `{f}` does not exist at the verified revision"
            ));
        }
    }
    if let Some((manifest, mut cargo_args)) = cargo_test_plan(worktree, trimmed) {
        let manifest_ok = match &manifest {
            Some(m) => worktree.join(m).is_file(),
            None => worktree.join("Cargo.toml").is_file(),
        };
        if manifest_ok {
            let mut args = vec!["test".to_string()];
            if let Some(m) = manifest {
                args.push("--manifest-path".to_string());
                args.push(m);
            }
            args.append(&mut cargo_args);
            return LinkedTestPlanOutcome::Ready(TestRunnerPlan {
                kind: TestRunnerKind::Cargo,
                program: "cargo",
                args,
                cwd: worktree.to_path_buf(),
                expected_go_tests: None,
            });
        }
    }

    // 2. Go (`go test -v`): `path/to/foo_test.go` or `path/to/foo_test.go::TestName`
    //    within a module that holds a `go.mod`. The linked file MUST exist at
    //    the verified revision and we pin `-run` to the chosen test(s) defined
    //    in that file so unrelated sibling passes never satisfy verification.
    let (go_file, go_filter) = match trimmed.split_once("_test.go::") {
        Some((prefix, name)) if !name.trim().is_empty() => {
            (format!("{prefix}_test.go"), Some(name.trim().to_string()))
        }
        _ => (trimmed.to_string(), None),
    };
    if go_file.ends_with("_test.go") {
        let full_go_file = worktree.join(&go_file);
        if !full_go_file.is_file() {
            return LinkedTestPlanOutcome::Unverified(format!(
                "unverified: linked test file `{go_file}` does not exist at the verified revision"
            ));
        }
        let rel = Path::new(&go_file);
        let mut mod_dir: Option<&Path> = None;
        let mut cur = rel.parent();
        while let Some(dir) = cur {
            if worktree.join(dir).join("go.mod").is_file() {
                mod_dir = Some(dir);
                break;
            }
            cur = dir.parent();
        }
        let Some(mod_dir) = mod_dir else {
            return LinkedTestPlanOutcome::Unverified(format!(
                "unverified: no go.mod found for `{go_file}`"
            ));
        };
        let declared = std::fs::read_to_string(&full_go_file)
            .map(|src| extract_go_test_names(&src))
            .unwrap_or_default();
        let expected_tests: Vec<String> = match go_filter {
            Some(name) => {
                if !declared.is_empty() && !declared.iter().any(|d| d == &name) {
                    return LinkedTestPlanOutcome::Unverified(format!(
                        "unverified: linked test `{name}` is not defined in `{go_file}` at the verified revision"
                    ));
                }
                vec![name]
            }
            None => {
                if declared.is_empty() {
                    return LinkedTestPlanOutcome::Unverified(format!(
                        "unverified: linked test file `{go_file}` defines no Go Test functions"
                    ));
                }
                declared
            }
        };
        let pkg_dir = rel.parent().unwrap_or(Path::new(""));
        let rel_pkg = pkg_dir.strip_prefix(mod_dir).unwrap_or(Path::new(""));
        let pkg_arg = if rel_pkg.as_os_str().is_empty() {
            ".".to_string()
        } else {
            format!("./{}", rel_pkg.to_string_lossy())
        };
        let run_regex = if expected_tests.len() == 1 {
            format!("^{}$", expected_tests[0])
        } else {
            format!("^({})$", expected_tests.join("|"))
        };
        let args = vec![
            "test".to_string(),
            "-v".to_string(),
            pkg_arg,
            "-run".to_string(),
            run_regex,
        ];
        return LinkedTestPlanOutcome::Ready(TestRunnerPlan {
            kind: TestRunnerKind::Go,
            program: "go",
            args,
            cwd: worktree.join(mod_dir),
            expected_go_tests: Some(expected_tests),
        });
    }

    // 3. Node built-in test runner (`node --test`): `*.test.{js,mjs,cjs,ts}`
    //    (excludes `*.spec.*` e.g. Playwright/Jest which require framework harnesses).
    let (node_file, node_filter) = match trimmed.split_once("::") {
        Some((f, n)) if !n.trim().is_empty() => (f.trim(), Some(n.trim().to_string())),
        _ => (trimmed, None),
    };
    let lower = node_file.to_ascii_lowercase();
    let is_node_test = lower.ends_with(".test.js")
        || lower.ends_with(".test.mjs")
        || lower.ends_with(".test.cjs")
        || lower.ends_with(".test.ts");
    if is_node_test {
        if !worktree.join(node_file).is_file() {
            return LinkedTestPlanOutcome::Unverified(format!(
                "unverified: linked test file `{node_file}` does not exist at the verified revision"
            ));
        }
        let mut args = vec!["--test".to_string()];
        if let Some(filter) = node_filter {
            args.push(format!("--test-name-pattern={filter}"));
        }
        args.push(node_file.to_string());
        return LinkedTestPlanOutcome::Ready(TestRunnerPlan {
            kind: TestRunnerKind::Node,
            program: "node",
            args,
            cwd: worktree.to_path_buf(),
            expected_go_tests: None,
        });
    }

    LinkedTestPlanOutcome::Unverified(format!(
        "unverified: unsupported test runner for `{trimmed}` — only Rust (cargo), Go (go test), and Node (`*.test.*`) tests can be verified automatically"
    ))
}

/// Dispatch a `linked_test` to a supported runner (`cargo`, `go test`, or
/// `node --test`). Returns `None` for any unsupported test file, missing test
/// file at the verified revision, or missing project manifest so callers
/// explicitly report **unverified**.
#[cfg(test)]
fn plan_linked_test(worktree: &Path, test: &str) -> Option<TestRunnerPlan> {
    match plan_linked_test_strict(worktree, test) {
        LinkedTestPlanOutcome::Ready(plan) => Some(plan),
        LinkedTestPlanOutcome::Unverified(_) => None,
    }
}

/// Total tests cargo reports as passed, summed over every `test result:` line
/// (one per test binary; a filter that matches nothing yields `0 passed`).
fn cargo_tests_passed(output: &str) -> u64 {
    output
        .lines()
        .filter_map(|l| l.trim().strip_prefix("test result: "))
        .filter_map(|rest| {
            let idx = rest.find(" passed")?;
            rest[..idx]
                .rsplit(|c: char| !c.is_ascii_digit())
                .next()?
                .parse::<u64>()
                .ok()
        })
        .sum()
}

/// Total tests `go test -v` reports as passed (`--- PASS: <Name>` lines).
/// Skipped tests (`--- SKIP:`) and `[no tests to run]` yield `0`.
#[cfg(test)]
fn go_tests_passed(output: &str) -> u64 {
    go_matching_tests_passed(output, None)
}

/// Count `go test -v` passed tests restricted to `expected` test names when
/// provided (ensuring unrelated sibling tests in the package cannot satisfy
/// verification — OT-15.28).
fn go_matching_tests_passed(output: &str, expected: Option<&[String]>) -> u64 {
    output
        .lines()
        .filter_map(|l| l.trim_start().strip_prefix("--- PASS:"))
        .filter_map(|rest| rest.split_whitespace().next())
        .filter(|name| match expected {
            Some(allowed) => allowed
                .iter()
                .any(|exp| *name == exp.as_str() || name.starts_with(&format!("{exp}/"))),
            None => true,
        })
        .count() as u64
}

/// Total tests `node --test` reports as passed from its TAP summary (`# pass N`).
fn node_tests_passed(output: &str) -> u64 {
    output
        .lines()
        .filter_map(|l| l.trim().strip_prefix("# pass "))
        .filter_map(|rest| rest.split_whitespace().next()?.parse::<u64>().ok())
        .sum()
}

fn runner_tests_passed(plan: &TestRunnerPlan, output: &str) -> u64 {
    match plan.kind {
        TestRunnerKind::Cargo => cargo_tests_passed(output),
        TestRunnerKind::Go => go_matching_tests_passed(output, plan.expected_go_tests.as_deref()),
        TestRunnerKind::Node => node_tests_passed(output),
    }
}

/// Run a linked test in `worktree` (async — never blocks the runtime) and
/// require the linked test file to exist and execute at least one passing test.
async fn run_linked_test(worktree: &Path, test: &str) -> VerifyVerdict {
    let plan = match plan_linked_test_strict(worktree, test) {
        LinkedTestPlanOutcome::Ready(p) => p,
        LinkedTestPlanOutcome::Unverified(reason) => return VerifyVerdict::Unverified { reason },
    };
    let runner = plan.kind.as_str();
    let mut cmd = tokio::process::Command::new(plan.program);
    cmd.args(&plan.args)
        .current_dir(&plan.cwd)
        .kill_on_drop(true);
    let out = match tokio::time::timeout(VERIFY_TEST_TIMEOUT, cmd.output()).await {
        Ok(Ok(o)) => o,
        Ok(Err(e)) if e.kind() == std::io::ErrorKind::NotFound => {
            return VerifyVerdict::Unverified {
                reason: format!(
                    "unverified: test runner `{}` is not installed on PATH",
                    plan.program
                ),
            };
        }
        Ok(Err(e)) => {
            return VerifyVerdict::Unverified {
                reason: format!("unverified: could not run `{}`: {e}", plan.program),
            };
        }
        Err(_) => {
            return VerifyVerdict::Failed {
                reason: format!(
                    "linked test `{test}` timed out after {}m",
                    VERIFY_TEST_TIMEOUT.as_secs() / 60
                ),
                runner,
            };
        }
    };
    let text = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    if !out.status.success() {
        return VerifyVerdict::Failed {
            reason: format!("linked test `{test}` failed ({runner})"),
            runner,
        };
    }
    match runner_tests_passed(&plan, &text) {
        0 => VerifyVerdict::Unverified {
            reason: format!(
                "unverified: linked test `{test}` matched no executed passing tests (0 passed / skipped) — not evidence of a fix"
            ),
        },
        n => VerifyVerdict::Verified {
            evidence: format!(
                "{n} test{} passed ({runner})",
                if n == 1 { "" } else { "s" }
            ),
            runner,
            tests_passed: n,
        },
    }
}

/// Evaluate the linked test on a baseline commit (e.g. the reviewed head `B`
/// or parent commit `C~1`) in a clean temporary detached checkout so
/// verification can report before-and-after behavior (OT-15.10).
pub async fn evaluate_baseline_revision(
    data_dir: &Path,
    repo_path: &str,
    finding: &Finding,
    baseline_rev: &str,
) -> Option<(String, VerifyVerdict)> {
    let git = otto_git::LocalGit::new(repo_path);
    let resolved = resolve_commit_locally(&git, baseline_rev).await?;
    let co = create_temp_verify_checkout(
        data_dir,
        repo_path,
        &format!("{}-base", finding.id),
        &resolved,
    )
    .await
    .ok()?;
    let verdict = judge_verify_verdict(finding, Some(&co.path)).await;
    co.cleanup().await;
    Some((resolved, verdict))
}

fn sha_matches_any(a: &str, b: &str) -> bool {
    otto_git::causal_diff::sha_matches(a, b) || otto_git::causal_diff::sha_matches(b, a)
}

fn short_sha(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
}

async fn resolve_commit_locally(git: &otto_git::LocalGit, rev: &str) -> Option<String> {
    let rev = rev.trim();
    if rev.is_empty() {
        return None;
    }
    let spec = format!("{rev}^{{commit}}");
    let full = git.rev_parse(&spec).await.ok()?;
    let full = full.trim().to_string();
    if full.len() >= 7
        && (sha_matches_any(&full, rev) || !rev.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        Some(full)
    } else {
        None
    }
}

async fn fetch_commit_if_missing(
    git: &otto_git::LocalGit,
    repo_path: &str,
    pr_number: Option<u64>,
    sha: &str,
    cred: Option<otto_git::transport::TransportCredential>,
) -> Option<String> {
    if let Some(full) = resolve_commit_locally(git, sha).await {
        return Some(full);
    }
    if let Some(pr) = pr_number.filter(|n| *n > 0) {
        let _ = git.fetch_pr_head(pr, Some(sha), cred.clone()).await;
        if let Some(full) = resolve_commit_locally(git, sha).await {
            return Some(full);
        }
    }
    let _ = git.fetch(cred).await;
    if let Some(full) = resolve_commit_locally(git, sha).await {
        return Some(full);
    }
    // Last-ditch direct commit fetch for hosts that allow uploadpack.allowReachableSHA1InWant.
    if sha.len() >= 7 && sha.bytes().all(|b| b.is_ascii_hexdigit()) {
        let _ = tokio::process::Command::from(otto_git::hardened_std_command())
            .args(["fetch", "--no-tags", "origin", sha])
            .current_dir(repo_path)
            .output()
            .await;
        if let Some(full) = resolve_commit_locally(git, sha).await {
            return Some(full);
        }
    }
    None
}

async fn worktree_path_for(git: &otto_git::LocalGit, data_dir: &Path, finding_id: &str) -> String {
    let legacy = std::env::temp_dir().join(format!("otto-fix-{finding_id}"));
    let legacy = legacy.to_string_lossy().into_owned();
    if git.worktree_exists(&legacy).await {
        legacy
    } else {
        data_dir
            .join("finding-fixes")
            .join(finding_id)
            .to_string_lossy()
            .into_owned()
    }
}

async fn worktree_is_dirty(dir: &Path) -> bool {
    match tokio::process::Command::from(otto_git::hardened_std_command())
        .args(["status", "--porcelain"])
        .current_dir(dir)
        .output()
        .await
    {
        Ok(out) if out.status.success() => !String::from_utf8_lossy(&out.stdout).trim().is_empty(),
        _ => false,
    }
}

async fn is_commit_ancestor(repo_path: &str, ancestor: &str, descendant: &str) -> bool {
    tokio::process::Command::from(otto_git::hardened_std_command())
        .args(["merge-base", "--is-ancestor", ancestor, descendant])
        .current_dir(repo_path)
        .status()
        .await
        .is_ok_and(|s| s.success())
}

async fn create_temp_verify_checkout(
    data_dir: &Path,
    repo_path: &str,
    finding_id: &str,
    commit_sha: &str,
) -> Result<VerifyCheckout, String> {
    let dir = data_dir
        .join("finding-verify")
        .join(format!("{finding_id}-{}", otto_core::new_id()));
    if let Some(parent) = dir.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("unverified: could not prepare verify dir: {e}"))?;
    }
    let dir_str = dir.to_string_lossy().into_owned();
    let out = tokio::process::Command::from(otto_git::hardened_std_command())
        .args(["worktree", "add", "--detach", "--", &dir_str, commit_sha])
        .current_dir(repo_path)
        .output()
        .await
        .map_err(|e| format!("unverified: could not checkout fix commit: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "unverified: could not checkout fix commit {}: {}",
            short_sha(commit_sha),
            stderr.trim()
        ));
    }
    Ok(VerifyCheckout {
        path: dir,
        commit_sha: commit_sha.to_string(),
        temporary: true,
        repo_path: repo_path.to_string(),
    })
}

/// Resolve the exact checkout directory and commit SHA that `POST /findings/{id}/verify`
/// must verify.
///
/// Guarantees:
/// - NEVER silently verifies local repo `HEAD` (A) when no fix exists.
/// - Verifies against the resulting fix commit (C), NOT the reviewed base (B) or local (A).
/// - Preserves any dirty WIP in the fix worktree untouched (if the worktree has
///   uncommitted edits on top of a fix commit C, verifies a clean detached checkout
///   of C while keeping the fix worktree's dirty files intact).
/// - If the fix worktree was pruned/absent but `finding.linked_commit` points to a
///   commit C in the repo, verifies a clean detached checkout of C.
pub async fn resolve_verify_checkout(
    data_dir: &Path,
    repo_path: &str,
    finding: &Finding,
    target: FixWorktreeTarget<'_>,
) -> Result<VerifyCheckout, String> {
    let git = otto_git::LocalGit::new(repo_path);
    let branch = format!("otto/fix/{}", finding.id);
    let wt = worktree_path_for(&git, data_dir, &finding.id).await;
    let reviewed = target
        .reviewed_head_sha
        .map(str::trim)
        .filter(|s| !s.is_empty());

    // Re-attach a surviving fix branch non-destructively if its worktree was pruned.
    if !git.worktree_exists(&wt).await && git.branch_exists(&branch).await {
        let _ = git.worktree_attach(&wt, &branch).await;
    }

    let linked_raw = finding
        .linked_commit
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let linked_full = match linked_raw {
        Some(sha) => {
            fetch_commit_if_missing(
                &git,
                repo_path,
                target.pr_number,
                sha,
                target.transport_credential.clone(),
            )
            .await
        }
        None => None,
    };

    if git.worktree_exists(&wt).await {
        let wt_path = PathBuf::from(&wt);
        let wt_head = otto_git::LocalGit::new(&wt)
            .rev_parse("HEAD")
            .await
            .map_err(|e| format!("unverified: could not read fix worktree HEAD: {e}"))?;
        let wt_head = wt_head.trim().to_string();

        // If linked_commit points to a real commit that is NOT on wt_head's
        // ancestry (e.g. fix was recorded on another commit), verify linked_commit
        // in an isolated detached worktree without touching wt's files.
        if let Some(ref linked) = linked_full {
            if linked != &wt_head && !is_commit_ancestor(repo_path, linked, &wt_head).await {
                if reviewed.is_some_and(|b| sha_matches_any(linked, b)) {
                    return Err(format!(
                        "unverified: linked commit {} matches the reviewed commit — no fix commit found",
                        short_sha(linked)
                    ));
                }
                return create_temp_verify_checkout(data_dir, repo_path, &finding.id, linked).await;
            }
        }

        let dirty = worktree_is_dirty(&wt_path).await;
        // If this is a PR finding and the worktree is still at the reviewed
        // commit B (no fix commit has been made yet), refuse to stamp B as verified.
        if let Some(b) = reviewed {
            if sha_matches_any(&wt_head, b) {
                return Err(if dirty {
                    format!(
                        "unverified: fix worktree has uncommitted changes at reviewed commit {} — commit the fix before verifying",
                        short_sha(b)
                    )
                } else {
                    format!(
                        "unverified: no fix commit yet — worktree is still at reviewed commit {}",
                        short_sha(b)
                    )
                });
            }
        }

        // Resulting fix commit C exists at wt_head. If the worktree also has
        // uncommitted edits on top of C, verify a clean detached checkout of C
        // so the verdict proves C itself while preserving the user's dirty WIP.
        if dirty {
            return create_temp_verify_checkout(data_dir, repo_path, &finding.id, &wt_head).await;
        }
        return Ok(VerifyCheckout {
            path: wt_path,
            commit_sha: wt_head,
            temporary: false,
            repo_path: repo_path.to_string(),
        });
    }

    // No fix worktree or surviving branch: verify linked_commit directly if available.
    if let Some(linked) = linked_full {
        if let Some(b) = reviewed {
            if sha_matches_any(&linked, b) {
                return Err(format!(
                    "unverified: linked commit {} is still the reviewed commit — no fix commit found",
                    short_sha(b)
                ));
            }
        }
        return create_temp_verify_checkout(data_dir, repo_path, &finding.id, &linked).await;
    }

    if let Some(raw) = linked_raw {
        return Err(format!(
            "unverified: linked fix commit `{}` is not available in this repository",
            short_sha(raw)
        ));
    }

    Err(
        "unverified: no fix commit or fix worktree exists yet — apply a fix before verifying"
            .to_string(),
    )
}

/// Provision an isolated worktree on `otto/fix/<finding_id>`, under
/// `<data_dir>/finding-fixes/` (G-307: the OS may clear the temp folder,
/// and a fix's uncommitted work with it; an older temp worktree is reused).
///
/// - When the finding's worktree or fix branch already exists, reopens it
///   non-destructively so uncommitted/dirty WIP and existing commits are preserved.
/// - When creating a new worktree for a PR finding with a recorded reviewed
///   commit (`target.reviewed_head_sha`), starts from that reviewed commit `B`
///   (fetching if needed) and fails closed if `B` cannot be resolved — NEVER
///   silently starting from local repo `HEAD` `A`.
///
/// Returns `(worktree_path, base_head)`.
pub async fn provision_worktree_at(
    data_dir: &std::path::Path,
    repo_path: &str,
    finding_id: &str,
    target: FixWorktreeTarget<'_>,
) -> otto_core::Result<(String, String)> {
    let git = otto_git::LocalGit::new(repo_path);
    let branch = format!("otto/fix/{finding_id}");
    let wt = worktree_path_for(&git, data_dir, finding_id).await;

    // 1. Reopen existing worktree untouched — preserves uncommitted/staged/untracked dirty work.
    if git.worktree_exists(&wt).await {
        let head = otto_git::LocalGit::new(&wt)
            .rev_parse("HEAD")
            .await
            .unwrap_or_else(|_| "HEAD".to_string());
        return Ok((wt, head));
    }

    // 2. Re-attach a surviving fix branch without resetting it to any base.
    if git.branch_exists(&branch).await {
        git.worktree_attach(&wt, &branch).await?;
        let head = otto_git::LocalGit::new(&wt)
            .rev_parse("HEAD")
            .await
            .unwrap_or_else(|_| "HEAD".to_string());
        return Ok((wt, head));
    }

    // 3. New fix worktree: start from the reviewed commit B when recorded.
    let reviewed = target
        .reviewed_head_sha
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let start_rev = if let Some(sha) = reviewed {
        match fetch_commit_if_missing(
            &git,
            repo_path,
            target.pr_number,
            sha,
            target.transport_credential,
        )
        .await
        {
            Some(full) => full,
            None => {
                return Err(Error::Invalid(format!(
                    "reviewed commit {} is not available locally and could not be fetched — cannot start fix from local HEAD",
                    short_sha(sha)
                )));
            }
        }
    } else if let Some(pr) = target.pr_number.filter(|n| *n > 0) {
        match git
            .fetch_pr_head(pr, None, target.transport_credential)
            .await
        {
            Ok(fetched_ref) => git.rev_parse(&fetched_ref).await.unwrap_or(fetched_ref),
            Err(_) => git
                .rev_parse("HEAD")
                .await
                .unwrap_or_else(|_| "HEAD".to_string()),
        }
    } else {
        git.rev_parse("HEAD")
            .await
            .unwrap_or_else(|_| "HEAD".to_string())
    };

    // Never resets an existing branch (no `-B`).
    git.worktree_add_if_absent(&wt, &branch, &start_rev).await?;
    let base = otto_git::LocalGit::new(&wt)
        .rev_parse("HEAD")
        .await
        .unwrap_or(start_rev);
    Ok((wt, base))
}

/// Provision an isolated worktree off the repo HEAD on `otto/fix/<finding_id>`.
/// Callers with a PR review's recorded `head_sha` should use [`provision_worktree_at`].
pub async fn provision_worktree(
    data_dir: &std::path::Path,
    repo_path: &str,
    finding_id: &str,
) -> otto_core::Result<(String, String)> {
    provision_worktree_at(
        data_dir,
        repo_path,
        finding_id,
        FixWorktreeTarget::default(),
    )
    .await
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)] // tests: plain sync fs / process / secret store is fine
mod tests {
    use super::*;
    use crate::fix_stamp::{detect_new_test, head_of, is_test_path, list_test_files, stamp_fix};
    use std::process::Command;

    fn git(dir: &Path, args: &[&str]) {
        let ok = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?} failed");
    }

    /// G-307: a fix worktree lives under the data dir and is reused.
    #[tokio::test]
    async fn fix_worktrees_live_under_the_data_dir() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q"]);
        git(
            &repo,
            &[
                "-c",
                "user.email=t@e.x",
                "-c",
                "user.name=T",
                "commit",
                "-q",
                "--allow-empty",
                "-m",
                "base",
            ],
        );
        let data = tmp.path().join("data");
        let repo = repo.to_string_lossy();
        let (wt, _) = provision_worktree(&data, &repo, "f-g307").await.unwrap();
        assert!(
            Path::new(&wt).starts_with(data.join("finding-fixes")),
            "{wt}"
        );
        assert_eq!(
            provision_worktree(&data, &repo, "f-g307").await.unwrap().0,
            wt
        );
    }

    fn init_repo() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        git(dir.path(), &["init", "-q"]);
        git(dir.path(), &["config", "user.email", "t@t.io"]);
        git(dir.path(), &["config", "user.name", "t"]);
        std::fs::write(dir.path().join("a.txt"), "hello").unwrap();
        git(dir.path(), &["add", "."]);
        git(dir.path(), &["commit", "-qm", "init"]);
        dir
    }

    #[test]
    fn stamp_fix_detects_new_commit() {
        let repo = init_repo();
        let before = head_of(repo.path());
        assert!(before.is_some());
        // no change yet
        assert!(stamp_fix(before.as_deref(), repo.path()).is_none());
        // make a commit → HEAD advances
        std::fs::write(repo.path().join("b.txt"), "x").unwrap();
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-qm", "fix"]);
        let after = stamp_fix(before.as_deref(), repo.path());
        assert!(after.is_some());
        assert_ne!(after, before);
    }

    #[test]
    fn detect_new_test_finds_added_file() {
        let repo = init_repo();
        let before = list_test_files(repo.path());
        assert!(before.is_empty());
        std::fs::create_dir_all(repo.path().join("tests")).unwrap();
        std::fs::write(
            repo.path().join("tests/regress_test.rs"),
            "#[test] fn t(){}",
        )
        .unwrap();
        git(repo.path(), &["add", "."]);
        git(repo.path(), &["commit", "-qm", "add test"]);
        let found = detect_new_test(&before, repo.path());
        assert_eq!(found.as_deref(), Some("tests/regress_test.rs"));
    }

    #[test]
    fn cargo_plan_maps_files_and_names_to_real_filters() {
        let wt = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(wt.path().join("crates/foo/tests")).unwrap();
        std::fs::create_dir_all(wt.path().join("crates/foo/src")).unwrap();
        std::fs::write(wt.path().join("crates/foo/Cargo.toml"), "").unwrap();
        std::fs::write(wt.path().join("Cargo.toml"), "").unwrap();
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();

        // Integration-test file → that --test target (the old code passed the
        // whole path as a name filter, which matched nothing and "passed").
        assert_eq!(
            cargo_test_plan(wt.path(), "crates/foo/tests/regress_test.rs"),
            Some((
                Some("crates/foo/Cargo.toml".to_string()),
                s(&["--test", "regress_test"])
            ))
        );
        // …plus a name filter.
        assert_eq!(
            cargo_test_plan(wt.path(), "crates/foo/tests/db_test.rs::no_injection"),
            Some((
                Some("crates/foo/Cargo.toml".to_string()),
                s(&["--test", "db_test", "no_injection"])
            ))
        );
        // A src file → filtered by its module stem.
        assert_eq!(
            cargo_test_plan(wt.path(), "crates/foo/src/parser.rs"),
            Some((Some("crates/foo/Cargo.toml".to_string()), s(&["parser"])))
        );
        // Root-package tests dir → no manifest override.
        assert_eq!(
            cargo_test_plan(wt.path(), "tests/top.rs"),
            Some((None, s(&["--test", "top"])))
        );
        // A bare test name.
        assert_eq!(
            cargo_test_plan(wt.path(), "db::tests::no_injection"),
            Some((None, s(&["no_injection"])))
        );
        // Non-Rust tests have no runner Otto can vouch for.
        assert_eq!(cargo_test_plan(wt.path(), "ui/e2e/login.spec.ts"), None);
    }

    #[test]
    fn zero_tests_run_is_not_a_pass() {
        let none = "running 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 12 filtered out; finished in 0.00s\n";
        assert_eq!(cargo_tests_passed(none), 0);
        let some = "test result: ok. 2 passed; 0 failed; 0 ignored\n   Doc-tests x\ntest result: ok. 1 passed; 0 failed\n";
        assert_eq!(cargo_tests_passed(some), 3);
    }

    #[test]
    fn is_test_path_heuristic() {
        assert!(is_test_path("tests/foo_test.rs"));
        assert!(is_test_path("ui/e2e/login.spec.ts"));
        assert!(is_test_path("src/__tests__/x.js"));
        assert!(!is_test_path("src/main.rs"));
        assert!(!is_test_path("README.md"));
    }

    fn git_out(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn dummy_finding(id: &str, linked_commit: Option<&str>, linked_test: Option<&str>) -> Finding {
        Finding {
            id: id.into(),
            review_id: "rev-1".into(),
            workspace_id: "ws-1".into(),
            repo_id: "repo-1".into(),
            pr_number: Some(42),
            fingerprint: "fp-1".into(),
            severity: otto_core::finding::FindingSeverity::High,
            category: Some("bug".into()),
            path: Some("src/lib.rs".into()),
            line: Some(10),
            line_end: None,
            title: "Fix bug".into(),
            body: "Bug body".into(),
            evidence: "evidence".into(),
            agent_reasoning_summary: "reasoning".into(),
            suggested_fix: None,
            status: otto_core::finding::FindingStatus::Accepted,
            linked_commit: linked_commit.map(str::to_string),
            linked_test: linked_test.map(str::to_string),
            reviewer: "owner".into(),
            state: "open".into(),
            regressed: false,
            requires_human_approval: false,
            approval_decision: None,
            approved_by: None,
            approved_at: None,
            jira_key: None,
            jira_url: None,
            produced_by_agent: None,
            repo_rule_id: None,
            fix_session_id: None,
            occurrence_count: 1,
            created_at: "2026-12-20T00:00:00Z".into(),
            updated_at: "2026-12-20T00:00:00Z".into(),
        }
    }

    /// OT-15.28: Local repo is at commit A; PR review ran on commit B.
    /// A new fix worktree MUST start from B (not local HEAD A) and leave local A untouched.
    #[tokio::test]
    async fn pr_finding_fix_starts_from_reviewed_commit_not_local_head() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "--initial-branch=main"]);
        git(&repo, &["config", "user.email", "t@t.io"]);
        git(&repo, &["config", "user.name", "t"]);

        std::fs::write(repo.join("app.txt"), "base\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "base"]);

        // Branch B: reviewed PR commit.
        git(&repo, &["checkout", "-q", "-b", "pr-branch"]);
        std::fs::write(repo.join("app.txt"), "reviewed-B\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "reviewed B"]);
        let sha_b = git_out(&repo, &["rev-parse", "HEAD"]);

        // Switch local repo to branch main and advance to commit A.
        git(&repo, &["checkout", "-q", "main"]);
        std::fs::write(repo.join("app.txt"), "local-A\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "local A"]);
        let sha_a = git_out(&repo, &["rev-parse", "HEAD"]);
        assert_ne!(sha_a, sha_b);

        let data = tmp.path().join("data");
        let (wt, base) = provision_worktree_at(
            &data,
            repo.to_str().unwrap(),
            "f-ot1528-b",
            FixWorktreeTarget {
                pr_number: Some(42),
                reviewed_head_sha: Some(&sha_b),
                transport_credential: None,
            },
        )
        .await
        .unwrap();

        assert_eq!(base, sha_b, "new fix must start from reviewed commit B");
        assert_eq!(git_out(Path::new(&wt), &["rev-parse", "HEAD"]), sha_b);
        assert_eq!(
            std::fs::read_to_string(Path::new(&wt).join("app.txt")).unwrap(),
            "reviewed-B\n"
        );
        // Local checkout must stay untouched at commit A.
        assert_eq!(git_out(&repo, &["rev-parse", "HEAD"]), sha_a);
        assert_eq!(
            std::fs::read_to_string(repo.join("app.txt")).unwrap(),
            "local-A\n"
        );
    }

    /// OT-15.28: When reviewed commit B is not yet in the local clone, fetch it
    /// from origin (e.g. refs/pull/42/head) and start the fix worktree from B.
    #[tokio::test]
    async fn pr_finding_fix_fetches_reviewed_commit_when_missing_locally() {
        let tmp = tempfile::tempdir().unwrap();
        let origin = tmp.path().join("origin.git");
        std::fs::create_dir_all(&origin).unwrap();
        git(&origin, &["init", "-q", "--bare", "--initial-branch=main"]);

        // Author clone pushes base + PR head B (under refs/pull/42/head).
        let author = tmp.path().join("author");
        git(
            tmp.path(),
            &["clone", "-q", origin.to_str().unwrap(), "author"],
        );
        git(&author, &["config", "user.email", "t@t.io"]);
        git(&author, &["config", "user.name", "t"]);
        std::fs::write(author.join("app.txt"), "base\n").unwrap();
        git(&author, &["add", "."]);
        git(&author, &["commit", "-qm", "base"]);
        git(&author, &["push", "-q", "-u", "origin", "main"]);

        // Reviewer clone starts at base and moves locally to A.
        let reviewer = tmp.path().join("reviewer");
        git(
            tmp.path(),
            &["clone", "-q", origin.to_str().unwrap(), "reviewer"],
        );
        git(&reviewer, &["config", "user.email", "t@t.io"]);
        git(&reviewer, &["config", "user.name", "t"]);
        std::fs::write(reviewer.join("app.txt"), "local-A\n").unwrap();
        git(&reviewer, &["add", "."]);
        git(&reviewer, &["commit", "-qm", "local A"]);

        // Author commits reviewed B on a PR ref only on origin.
        git(&author, &["checkout", "-q", "-b", "pr-42"]);
        std::fs::write(author.join("app.txt"), "reviewed-remote-B\n").unwrap();
        git(&author, &["add", "."]);
        git(&author, &["commit", "-qm", "reviewed B"]);
        let sha_b = git_out(&author, &["rev-parse", "HEAD"]);
        git(&author, &["push", "-q", "origin", "HEAD:refs/pull/42/head"]);

        // Sanity: reviewer clone does not have B yet.
        assert!(!Command::new("git")
            .arg("-C")
            .arg(&reviewer)
            .args(["cat-file", "-e", &format!("{sha_b}^{{commit}}")])
            .status()
            .unwrap()
            .success());

        let data = tmp.path().join("data");
        let (wt, base) = provision_worktree_at(
            &data,
            reviewer.to_str().unwrap(),
            "f-ot1528-fetch",
            FixWorktreeTarget {
                pr_number: Some(42),
                reviewed_head_sha: Some(&sha_b),
                transport_credential: None,
            },
        )
        .await
        .unwrap();

        assert_eq!(base, sha_b);
        assert_eq!(
            std::fs::read_to_string(Path::new(&wt).join("app.txt")).unwrap(),
            "reviewed-remote-B\n"
        );
    }

    /// OT-15.28: When reviewed commit B does not exist anywhere, fail closed —
    /// never silently start a PR finding fix from local repo HEAD A.
    #[tokio::test]
    async fn pr_finding_fix_fails_closed_when_reviewed_commit_is_missing() {
        let repo = init_repo();
        let data = tempfile::tempdir().unwrap();
        let err = provision_worktree_at(
            data.path(),
            repo.path().to_str().unwrap(),
            "f-ot1528-missing",
            FixWorktreeTarget {
                pr_number: Some(42),
                reviewed_head_sha: Some("deadbeefdeadbeefdeadbeefdeadbeefdeadbeef"),
                transport_credential: None,
            },
        )
        .await
        .unwrap_err();
        assert!(
            err.to_string().contains("deadbeefdead"),
            "error should name missing reviewed commit: {err}"
        );
    }

    /// OT-15.28: Reopening an existing fix worktree MUST preserve unstaged,
    /// staged, and untracked dirty WIP changes untouched.
    #[tokio::test]
    async fn reopening_fix_worktree_preserves_dirty_work() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "--initial-branch=main"]);
        git(&repo, &["config", "user.email", "t@t.io"]);
        git(&repo, &["config", "user.name", "t"]);
        std::fs::write(repo.join("tracked.txt"), "reviewed-B\n").unwrap();
        std::fs::write(repo.join("staged.txt"), "orig\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "reviewed B"]);
        let sha_b = git_out(&repo, &["rev-parse", "HEAD"]);

        let data = tmp.path().join("data");
        let (wt, base1) = provision_worktree_at(
            &data,
            repo.to_str().unwrap(),
            "f-ot1528-dirty",
            FixWorktreeTarget {
                pr_number: Some(42),
                reviewed_head_sha: Some(&sha_b),
                transport_credential: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(base1, sha_b);

        // Leave unstaged, staged, and untracked WIP work inside the worktree.
        let wt_path = Path::new(&wt);
        std::fs::write(wt_path.join("tracked.txt"), "dirty-unstaged-wip\n").unwrap();
        std::fs::write(wt_path.join("staged.txt"), "dirty-staged-wip\n").unwrap();
        git(wt_path, &["add", "staged.txt"]);
        std::fs::write(wt_path.join("notes.tmp"), "untracked-wip\n").unwrap();

        // Reopen the same finding fix worktree.
        let (wt2, base2) = provision_worktree_at(
            &data,
            repo.to_str().unwrap(),
            "f-ot1528-dirty",
            FixWorktreeTarget {
                pr_number: Some(42),
                reviewed_head_sha: Some(&sha_b),
                transport_credential: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(wt2, wt);
        assert_eq!(base2, sha_b);
        assert_eq!(
            std::fs::read_to_string(wt_path.join("tracked.txt")).unwrap(),
            "dirty-unstaged-wip\n"
        );
        assert_eq!(
            std::fs::read_to_string(wt_path.join("staged.txt")).unwrap(),
            "dirty-staged-wip\n"
        );
        assert_eq!(
            std::fs::read_to_string(wt_path.join("notes.tmp")).unwrap(),
            "untracked-wip\n"
        );
    }

    /// OT-15.28: Verification targets the resulting fix commit C (never stale
    /// local A or unfixed reviewed B), and verifies clean commit C even when
    /// the fix worktree holds extra dirty WIP on top of C.
    #[tokio::test]
    async fn resolve_verify_checkout_targets_resulting_fix_commit() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "--initial-branch=main"]);
        git(&repo, &["config", "user.email", "t@t.io"]);
        git(&repo, &["config", "user.name", "t"]);
        std::fs::write(repo.join("app.txt"), "base\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "base"]);

        git(&repo, &["checkout", "-q", "-b", "pr-branch"]);
        std::fs::write(repo.join("app.txt"), "reviewed-B\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "reviewed B"]);
        let sha_b = git_out(&repo, &["rev-parse", "HEAD"]);

        git(&repo, &["checkout", "-q", "main"]);
        std::fs::write(repo.join("app.txt"), "local-A\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-qm", "local A"]);

        let data = tmp.path().join("data");
        let f_no_wt = dummy_finding("f-ot1528-verify", None, Some("tests/fix.rs"));

        // 1. Before any fix worktree or commit exists → unverified (never verifies local A).
        let err = resolve_verify_checkout(
            &data,
            repo.to_str().unwrap(),
            &f_no_wt,
            FixWorktreeTarget {
                pr_number: Some(42),
                reviewed_head_sha: Some(&sha_b),
                transport_credential: None,
            },
        )
        .await
        .unwrap_err();
        assert!(err.starts_with("unverified:"), "{err}");

        // 2. Worktree exists at reviewed B with no fix commit yet → unverified.
        let (wt, _) = provision_worktree_at(
            &data,
            repo.to_str().unwrap(),
            "f-ot1528-verify",
            FixWorktreeTarget {
                pr_number: Some(42),
                reviewed_head_sha: Some(&sha_b),
                transport_credential: None,
            },
        )
        .await
        .unwrap();
        let err = resolve_verify_checkout(
            &data,
            repo.to_str().unwrap(),
            &f_no_wt,
            FixWorktreeTarget {
                pr_number: Some(42),
                reviewed_head_sha: Some(&sha_b),
                transport_credential: None,
            },
        )
        .await
        .unwrap_err();
        assert!(err.starts_with("unverified:"), "{err}");

        // 3. Commit resulting fix C inside the fix worktree → resolves directly to C!
        let wt_path = Path::new(&wt);
        std::fs::write(wt_path.join("app.txt"), "fixed-C\n").unwrap();
        git(wt_path, &["add", "app.txt"]);
        git(wt_path, &["commit", "-qm", "fix C"]);
        let sha_c = git_out(wt_path, &["rev-parse", "HEAD"]);
        assert_ne!(sha_c, sha_b);

        let checkout = resolve_verify_checkout(
            &data,
            repo.to_str().unwrap(),
            &f_no_wt,
            FixWorktreeTarget {
                pr_number: Some(42),
                reviewed_head_sha: Some(&sha_b),
                transport_credential: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(checkout.commit_sha, sha_c);
        assert_eq!(
            std::fs::read_to_string(checkout.path.join("app.txt")).unwrap(),
            "fixed-C\n"
        );
        checkout.cleanup().await;

        // 4. Add dirty WIP on top of C → verify runs against clean detached checkout of C
        //    while preserving the fix worktree's dirty WIP untouched.
        std::fs::write(wt_path.join("app.txt"), "dirty-after-C\n").unwrap();
        let checkout = resolve_verify_checkout(
            &data,
            repo.to_str().unwrap(),
            &f_no_wt,
            FixWorktreeTarget {
                pr_number: Some(42),
                reviewed_head_sha: Some(&sha_b),
                transport_credential: None,
            },
        )
        .await
        .unwrap();
        assert_eq!(checkout.commit_sha, sha_c);
        assert_ne!(checkout.path, wt_path);
        assert_eq!(
            std::fs::read_to_string(checkout.path.join("app.txt")).unwrap(),
            "fixed-C\n"
        );
        assert_eq!(
            std::fs::read_to_string(wt_path.join("app.txt")).unwrap(),
            "dirty-after-C\n"
        );
        let temp_path = checkout.path.clone();
        checkout.cleanup().await;
        assert!(!temp_path.exists());
    }

    /// OT-15.28: Multi-language runner dispatch, unsupported runner → unverified,
    /// and zero-test outputs → 0 passed (unverified).
    #[tokio::test]
    async fn verify_marks_unsupported_and_zero_test_results_as_unverified() {
        let wt = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(wt.path().join("pkg/auth")).unwrap();
        std::fs::create_dir_all(wt.path().join("ui/unit")).unwrap();
        std::fs::write(wt.path().join("go.mod"), "module example.com/app\n").unwrap();
        std::fs::write(wt.path().join("pkg/auth/auth_test.go"), "package auth\n").unwrap();
        std::fs::write(wt.path().join("ui/unit/check.test.mjs"), "").unwrap();

        // Go plan
        let go_plan = plan_linked_test(wt.path(), "pkg/auth/auth_test.go::TestGuard").unwrap();
        assert_eq!(go_plan.kind, TestRunnerKind::Go);
        assert_eq!(go_plan.program, "go");
        assert_eq!(
            go_plan.args,
            vec!["test", "-v", "./pkg/auth", "-run", "^TestGuard$"]
        );

        // Node plan
        let node_plan = plan_linked_test(wt.path(), "ui/unit/check.test.mjs").unwrap();
        assert_eq!(node_plan.kind, TestRunnerKind::Node);
        assert_eq!(node_plan.program, "node");
        assert_eq!(node_plan.args, vec!["--test", "ui/unit/check.test.mjs"]);

        // Unsupported runners return None and judge as Unverified.
        for unsupported in [
            "ui/e2e/login.spec.ts",
            "tests/test_auth.py",
            "spec/auth_spec.rb",
            "crates/foo/tests/missing_manifest.rs",
        ] {
            assert_eq!(
                plan_linked_test(wt.path(), unsupported),
                None,
                "{unsupported}"
            );
            let f = dummy_finding("f-unsup", Some("c1"), Some(unsupported));
            let v = judge_verify_verdict(&f, Some(wt.path())).await;
            assert!(
                matches!(v, VerifyVerdict::Unverified { ref reason } if reason.starts_with("unverified:")),
                "{unsupported}: {v:?}"
            );
        }

        // Zero-test outputs across all runners parse to 0 passed.
        assert_eq!(
            go_tests_passed(
                "testing: warning: no tests to run\nPASS\nok  \texample.com/app\t0.001s\n"
            ),
            0
        );
        assert_eq!(
            go_tests_passed("=== RUN   TestA\n--- PASS: TestA (0.00s)\n=== RUN   TestB\n--- PASS: TestB (0.00s)\nPASS\n"),
            2
        );
        assert_eq!(node_tests_passed("# tests 0\n# pass 0\n# fail 0\n"), 0);
        assert_eq!(node_tests_passed("# tests 2\n# pass 2\n# fail 0\n"), 2);
    }

    /// OT-15.28 blocker: a missing Go linked test file MUST be unverified even
    /// when another sibling test in the same package exists and passes, and a
    /// skipped linked test MUST NOT count as verified when a sibling passes.
    #[tokio::test]
    async fn missing_or_skipped_go_linked_test_never_counts_unrelated_sibling_pass() {
        let wt = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(wt.path().join("pkg/auth")).unwrap();
        std::fs::write(
            wt.path().join("go.mod"),
            "module example.com/app\n\ngo 1.21\n",
        )
        .unwrap();
        // Sibling test exists and would pass if the whole package were run.
        std::fs::write(
            wt.path().join("pkg/auth/other_test.go"),
            "package auth\nimport \"testing\"\nfunc TestUnrelatedSibling(t *testing.T) {}\n",
        )
        .unwrap();

        // 1. Linked regression_test.go is absent from the verified checkout.
        let missing = dummy_finding(
            "f-go-missing",
            Some("c1"),
            Some("pkg/auth/regression_test.go"),
        );
        assert_eq!(
            plan_linked_test(wt.path(), "pkg/auth/regression_test.go"),
            None
        );
        let verdict = judge_verify_verdict(&missing, Some(wt.path())).await;
        assert!(
            matches!(verdict, VerifyVerdict::Unverified { ref reason } if reason.contains("does not exist at the verified revision")),
            "expected Unverified for missing Go file, got {verdict:?}"
        );

        // 2. Present regression_test.go pins -run to ONLY its own Test functions.
        std::fs::write(
            wt.path().join("pkg/auth/regression_test.go"),
            "package auth\nimport \"testing\"\nfunc helper() {}\nfunc testLowercase() {}\nfunc TestAuthExpiry(t *testing.T) {}\nfunc TestAuthEmpty(t *testing.T) {}\n",
        )
        .unwrap();
        let plan = plan_linked_test(wt.path(), "pkg/auth/regression_test.go").unwrap();
        assert_eq!(
            plan.expected_go_tests,
            Some(vec![
                "TestAuthExpiry".to_string(),
                "TestAuthEmpty".to_string()
            ])
        );
        assert_eq!(
            plan.args,
            vec![
                "test",
                "-v",
                "./pkg/auth",
                "-run",
                "^(TestAuthExpiry|TestAuthEmpty)$"
            ]
        );

        // 3. Output where only the sibling passed and the linked test was skipped -> 0 passed!
        let skipped_out = "=== RUN   TestUnrelatedSibling\n--- PASS: TestUnrelatedSibling (0.00s)\n=== RUN   TestAuthExpiry\n--- SKIP: TestAuthExpiry (0.00s)\nPASS\n";
        assert_eq!(
            go_matching_tests_passed(skipped_out, plan.expected_go_tests.as_deref()),
            0
        );
        let passed_out = "=== RUN   TestAuthExpiry\n--- PASS: TestAuthExpiry (0.00s)\nPASS\n";
        assert_eq!(
            go_matching_tests_passed(passed_out, plan.expected_go_tests.as_deref()),
            1
        );

        // 4. Missing Rust linked test file also fails closed as Unverified.
        std::fs::write(wt.path().join("Cargo.toml"), "[package]\nname = \"x\"\n").unwrap();
        let missing_rs = dummy_finding("f-rs-missing", Some("c1"), Some("tests/absent_test.rs"));
        let rs_verdict = judge_verify_verdict(&missing_rs, Some(wt.path())).await;
        assert!(
            matches!(rs_verdict, VerifyVerdict::Unverified { ref reason } if reason.contains("does not exist at the verified revision")),
            "expected Unverified for missing Rust file, got {rs_verdict:?}"
        );
    }
}
