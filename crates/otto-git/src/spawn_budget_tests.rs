//! Spawn budgets per user action (perf G10): a `LocalGit` pointed at a shim
//! that appends each argv to a log before exec'ing the real git. A change that
//! quietly adds a git process to a hot path (status runs on every watcher
//! event, in every window) fails here instead of in a profile months later.
//!
//! Plus an `#[ignore]`d large-tree timing guard for `status()` — run it with
//! `cargo test -p otto-git --lib large_tree_status -- --ignored --nocapture`.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::local::LocalGit;

fn sh(dir: &Path, args: &[&str]) {
    let out = otto_git_cmd::test_git()
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(args)
        .output()
        .expect("spawn git");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A repo with a few commits, a remote, and the counting shim.
struct Fixture {
    _tmp: tempfile::TempDir,
    repo: PathBuf,
    log: PathBuf,
    git: LocalGit,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        let remote = root.join("remote.git");
        let repo = root.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        sh(&root, &["init", "-q", "--bare", "-b", "main", "remote.git"]);
        sh(&repo, &["init", "-q", "-b", "main"]);
        sh(&repo, &["config", "user.email", "t@example.com"]);
        sh(&repo, &["config", "user.name", "T"]);
        sh(&repo, &["config", "commit.gpgsign", "false"]);
        for i in 0..5 {
            std::fs::write(repo.join("a.txt"), format!("v{i}\n")).unwrap();
            sh(&repo, &["add", "a.txt"]);
            sh(&repo, &["commit", "-q", "-m", &format!("c{i}")]);
        }
        sh(
            &repo,
            &["remote", "add", "origin", remote.to_str().unwrap()],
        );
        sh(&repo, &["push", "-q", "-u", "origin", "main"]);
        let log = root.join("spawns.log");
        let shim = root.join("git-shim.sh");
        std::fs::write(
            &shim,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec git \"$@\"\n",
                log.display()
            ),
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();
        let git = LocalGit::new(&repo).with_git_bin(&shim);
        Fixture {
            _tmp: tmp,
            repo,
            log,
            git,
        }
    }

    /// Foreground spawns since the last call (and reset the log). The
    /// background commit-graph seed is excluded — it has its own test.
    fn take_fg(&self) -> Vec<String> {
        self.take()
            .into_iter()
            .filter(|l| !l.starts_with("commit-graph"))
            .collect()
    }

    /// Every spawn since the last call (and reset the log).
    fn take(&self) -> Vec<String> {
        let text = std::fs::read_to_string(&self.log).unwrap_or_default();
        let _ = std::fs::remove_file(&self.log);
        text.lines().map(str::to_string).collect()
    }
}

#[tokio::test]
async fn spawn_budget_per_action() {
    let f = Fixture::new();

    std::fs::write(f.repo.join("b.txt"), "new\n").unwrap();
    f.git.status().await.unwrap();
    let s = f.take_fg();
    assert_eq!(s.len(), 1, "status = 1 spawn: {s:?}");

    f.git.stage(&["b.txt".to_string()]).await.unwrap();
    let s = f.take_fg();
    assert!(s.len() <= 2, "stage ≤ 2 spawns: {s:?}");

    f.git.log(50, 0, true).await.unwrap();
    let s = f.take_fg();
    assert_eq!(s.len(), 1, "graph page = 1 spawn: {s:?}");

    f.git.blame("a.txt", "HEAD").await.unwrap();
    let s = f.take_fg();
    assert_eq!(s.len(), 1, "blame = 1 spawn: {s:?}");

    // Cold: three ref lists + default-branch resolution + the two
    // `branch --merged` sets. Warm (nothing moved): the merged sets are
    // memoized, so only the lists and the resolution run.
    f.git.refs().await.unwrap();
    let s = f.take_fg();
    assert!(s.len() <= 8, "cold refs ≤ 8 spawns: {s:?}");
    f.git.refs().await.unwrap();
    let s = f.take_fg();
    assert!(s.len() <= 6, "warm refs ≤ 6 spawns: {s:?}");

    f.git.pull_mode_default().await;
    let s = f.take_fg();
    assert!(s.len() <= 2, "pull mode ≤ 2 spawns: {s:?}");

    f.git.fetch(None).await.unwrap();
    let s = f.take_fg();
    assert!(s.len() <= 2, "fetch ≤ 2 spawns: {s:?}");
}

/// A push preflight ran two git processes per outgoing commit (133 for a
/// 64-commit push, one after another).
#[tokio::test]
async fn preflight_spawns_do_not_grow_with_the_commit_count() {
    let f = Fixture::new();
    let mut shas = Vec::new();
    for i in 0..12 {
        let (name, body) = match i {
            4 => (
                "cfg.txt".to_string(),
                format!("token=ghp_{}\n", "C".repeat(36)),
            ),
            8 => (".env".to_string(), "X=1\n".to_string()),
            _ => (format!("f{i}.txt"), "x\n".to_string()),
        };
        std::fs::write(f.repo.join(name), body).unwrap();
        sh(&f.repo, &["add", "."]);
        sh(&f.repo, &["commit", "-q", "-m", &format!("p{i}")]);
        let out = otto_git_cmd::test_git()
            .current_dir(&f.repo)
            .args(["rev-parse", "--short=7", "HEAD"])
            .output()
            .unwrap();
        shas.push(String::from_utf8_lossy(&out.stdout).trim().to_string());
    }
    f.take();
    let r = f.git.push_preflight(&Default::default()).await.unwrap();
    let s = f.take_fg();
    assert!(s.len() <= 8, "preflight of 12 commits ≤ 8 spawns: {s:?}");
    assert_eq!(r.commits_ahead, 12);
    // Findings still name the commit that introduced them.
    assert_eq!(r.secrets.len(), 1, "{r:?}");
    assert_eq!(
        (r.secrets[0].path.as_str(), r.secrets[0].commit.as_deref()),
        ("cfg.txt", Some(shas[4].as_str()))
    );
    assert_eq!(r.control_paths.len(), 1, "{r:?}");
    assert_eq!(r.control_paths[0].commit.as_deref(), Some(shas[8].as_str()));
}

/// A bulk remote delete where one branch is already gone on the remote: git
/// refuses the whole push, and the caller fell back to one push per branch.
#[tokio::test]
async fn bulk_remote_delete_skips_a_branch_already_gone() {
    let f = Fixture::new();
    for b in ["y", "z"] {
        sh(&f.repo, &["branch", b]);
        sh(&f.repo, &["push", "-q", "origin", b]);
    }
    f.take();
    let names: Vec<String> = ["y", "gone", "z"].map(String::from).to_vec();
    f.git
        .delete_remote_branches_on("origin", &names, None)
        .await
        .unwrap();
    let pushes = f.take_fg().iter().filter(|l| l.starts_with("push")).count();
    assert!(
        (1..=2).contains(&pushes),
        "qualified --delete succeeds in 1 push (or 1 refused + 1 retry): got {pushes}"
    );
    let out = otto_git_cmd::test_git()
        .current_dir(&f.repo)
        .args(["ls-remote", "--heads", "origin"])
        .output()
        .unwrap();
    let heads = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        !heads.contains("refs/heads/y") && !heads.contains("refs/heads/z"),
        "{heads}"
    );
}

/// Every repo open paid for `git submodule status` (a shell script, ~80 ms)
/// in a repo without submodules.
#[tokio::test]
async fn submodule_list_without_gitmodules_spawns_nothing() {
    let f = Fixture::new();
    assert!(f.git.submodule_list().await.unwrap().is_empty());
    let s = f.take_fg();
    assert!(s.is_empty(), "no .gitmodules = no spawn: {s:?}");
}

#[tokio::test]
async fn commit_graph_seed_runs_once_while_in_flight() {
    let f = Fixture::new();
    let info = f.repo.join(".git/objects/info");
    assert!(!info.join("commit-graph").exists() && !info.join("commit-graphs").exists());
    // Three triggers back to back (log --all, blame, the first status): one
    // write, never three concurrent ones.
    f.git.seed_commit_graph();
    f.git.seed_commit_graph();
    f.git.seed_commit_graph();
    let deadline = Instant::now() + Duration::from_secs(20);
    while LocalGit::seeding_now() > 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let writes = f
        .take()
        .into_iter()
        .filter(|l| l.starts_with("commit-graph write"))
        .count();
    assert!(writes <= 1, "concurrent commit-graph writes: {writes}");
    if std::env::var("OTTO_GIT_COMMIT_GRAPH").map_or(true, |v| v.trim() != "0") {
        assert_eq!(writes, 1);
        assert!(
            info.join("commit-graph").exists() || info.join("commit-graphs").exists(),
            "the split graph was written"
        );
        // Present now: later triggers spawn nothing.
        f.git.seed_commit_graph();
        tokio::time::sleep(Duration::from_millis(200)).await;
        assert!(f.take().is_empty());
    }
}

/// Whole-flow spawn counts (G-491): what one user scenario costs, not one
/// endpoint. The UI refreshes status after each mutation, so a click is the
/// verb plus a status. Printed with `--nocapture` for the perf notes
/// (docs/testing/git-performance.md).
#[tokio::test]
async fn spawn_budget_per_scenario() {
    let f = Fixture::new();
    f.take();

    // Open a repository: status, the first graph page, the refs.
    f.git.status().await.unwrap();
    f.git.log(200, 0, true).await.unwrap();
    f.git.refs().await.unwrap();
    let open = f.take_fg().len();

    // Stage ten files one by one, the status refresh after each click.
    for i in 0..10 {
        std::fs::write(f.repo.join(format!("s{i}.txt")), "x\n").unwrap();
    }
    for i in 0..10 {
        f.git.stage(&[format!("s{i}.txt")]).await.unwrap();
        f.git.status().await.unwrap();
    }
    let stage10 = f.take_fg().len();

    // Step through the five commits of the history, each one's diff.
    let shas: Vec<String> = f
        .git
        .log(50, 0, false)
        .await
        .unwrap()
        .into_iter()
        .map(|c| c.sha)
        .collect();
    f.take();
    for sha in &shas {
        f.git
            .diff(crate::local::DiffTarget::Commit(sha.clone()), None)
            .await
            .unwrap();
    }
    let step = f.take_fg().len();

    eprintln!(
        "scenario spawns: open={open} stage10={stage10} step{}={step}",
        shas.len()
    );
    // Measured 2026-12-09: open=2 (refs read in-process), stage10=20, step5=5.
    assert!(open <= 3, "open a repository ≤ 3 spawns: {open}");
    assert!(
        stage10 <= 20,
        "stage ten files one by one ≤ 20 spawns: {stage10}"
    );
    assert!(
        step <= shas.len(),
        "stepping commits ≤ 1 spawn each: {step}"
    );
}

/// The `OTTO_PERF_BUDGET_SCALE` factor the UI perf specs use (a slow shared
/// runner widens timings, never counts).
fn budget(ms: u64) -> Duration {
    let k: f64 = std::env::var("OTTO_PERF_BUDGET_SCALE")
        .ok()
        .and_then(|v| v.parse().ok())
        .filter(|k: &f64| *k > 0.0)
        .unwrap_or(1.0);
    Duration::from_millis((ms as f64 * k) as u64)
}

/// Worst of `n` runs (with five runs that is the p95 by nearest rank).
async fn worst<F, Fut>(n: usize, mut run: F) -> Duration
where
    F: FnMut(usize) -> Fut,
    Fut: std::future::Future<Output = ()>,
{
    let mut max = Duration::ZERO;
    for i in 0..n {
        let t0 = Instant::now();
        run(i).await;
        max = max.max(t0.elapsed());
    }
    max
}

/// Wall-clock budgets (G-451) for stage one file, stage 200 files, commit and
/// a branch switch on a medium tree (2,000 tracked files, two branches that
/// differ in 200). Budgets sit 20-100x above a dev-Mac run (10-60 ms) so
/// only a real regression (a per-file spawn, a lock wait) fails, never a busy
/// machine; the numbers print for the notes.
#[tokio::test]
async fn wall_clock_budgets_medium_tree() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = std::fs::canonicalize(tmp.path()).unwrap();
    sh(&repo, &["init", "-q", "-b", "main"]);
    sh(&repo, &["config", "user.email", "t@example.com"]);
    sh(&repo, &["config", "user.name", "T"]);
    sh(&repo, &["config", "commit.gpgsign", "false"]);
    for d in 0..20 {
        let dir = repo.join(format!("d{d}"));
        std::fs::create_dir_all(&dir).unwrap();
        for f in 0..100 {
            std::fs::write(dir.join(format!("f{f}.txt")), format!("{d}/{f}\n")).unwrap();
        }
    }
    sh(&repo, &["add", "-A"]);
    sh(&repo, &["commit", "-q", "-m", "base"]);
    sh(&repo, &["checkout", "-q", "-b", "side"]);
    for f in 0..100 {
        for d in [0, 1] {
            std::fs::write(repo.join(format!("d{d}/f{f}.txt")), "side\n").unwrap();
        }
    }
    sh(&repo, &["commit", "-q", "-am", "side"]);
    sh(&repo, &["checkout", "-q", "main"]);
    let git = LocalGit::new(&repo);
    git.status().await.unwrap(); // warm the OS caches

    let edit = |round: usize, files: std::ops::Range<usize>| {
        files
            .map(|f| {
                let p = format!("d{}/f{}.txt", 2 + f / 100, f % 100);
                std::fs::write(repo.join(&p), format!("r{round}\n")).unwrap();
                p
            })
            .collect::<Vec<_>>()
    };
    let stage_one = worst(5, |i| {
        let p = edit(i, 0..1);
        let git = &git;
        async move { git.stage(&p).await.unwrap() }
    })
    .await;
    let stage_200 = worst(5, |i| {
        let p = edit(i, 0..200);
        let git = &git;
        async move { git.stage(&p).await.unwrap() }
    })
    .await;
    let commit = worst(5, |i| {
        let p = edit(i + 10, 0..200);
        let git = &git;
        async move {
            git.stage(&p).await.unwrap();
            git.commit(&format!("c{i}"), false).await.unwrap();
        }
    })
    .await;
    let switch = worst(5, |i| {
        let git = &git;
        async move {
            git.checkout(if i % 2 == 0 { "side" } else { "main" }, false)
                .await
                .unwrap()
        }
    })
    .await;
    eprintln!(
        "medium tree p95: stage1={stage_one:?} stage200={stage_200:?} commit+stage200={commit:?} switch={switch:?}"
    );
    for (name, took, ms) in [
        ("stage one file", stage_one, 500),
        ("stage 200 files", stage_200, 1_000),
        ("stage 200 + commit", commit, 1_500),
        ("branch switch (200 files differ)", switch, 1_500),
    ] {
        assert!(
            took < budget(ms),
            "{name} took {took:?} (budget {:?})",
            budget(ms)
        );
    }
}

/// Idle means idle (G-489): ten watched repositories, each opened once (a
/// status, which may refresh the index's stat cache), and a reactor that
/// re-reads status on every change event as the UI does. With nothing
/// changing, the next seconds must bring no event and no git process — our
/// own status writing `.git/index` must not wake the watcher into a loop.
#[tokio::test]
async fn idle_watched_repos_spawn_nothing() {
    use std::collections::HashMap;
    let (tx, mut rx) = tokio::sync::broadcast::channel(256);
    let w = crate::watch::RepoWatchers::new(tx);
    let mut repos = HashMap::new();
    for i in 0..10 {
        let f = Fixture::new();
        // Dirty, with a stale stat cache: the case where status rewrites the index.
        std::fs::write(f.repo.join("a.txt"), "dirty\n").unwrap();
        let id = format!("r{i}");
        w.touch(&id, &"w".to_string(), &f.repo, None);
        repos.insert(id, f);
    }
    tokio::time::sleep(Duration::from_millis(500)).await;
    for f in repos.values() {
        f.git.status().await.unwrap();
    }
    /// Events seen in `within`, re-reading status for each (as the UI does).
    async fn react(
        rx: &mut tokio::sync::broadcast::Receiver<otto_core::event::Event>,
        repos: &HashMap<String, Fixture>,
        within: Duration,
    ) -> usize {
        let deadline = tokio::time::Instant::now() + within;
        let mut events = 0;
        while let Ok(Ok(ev)) = tokio::time::timeout_at(deadline, rx.recv()).await {
            if let otto_core::event::Event::RepoStatusChanged { repo_id, .. } = ev {
                events += 1;
                repos[&repo_id].git.status().await.unwrap();
            }
        }
        events
    }
    let settle = react(&mut rx, &repos, Duration::from_secs(3)).await;
    for f in repos.values() {
        f.take();
    }
    let idle = react(&mut rx, &repos, Duration::from_secs(3)).await;
    let spawns: usize = repos.values().map(|f| f.take_fg().len()).sum();
    eprintln!("idle: {settle} events while settling, then {idle} events / {spawns} spawns in 3 s");
    assert_eq!((idle, spawns), (0, 0), "idle repos woke up");
    // Not vacuous: the watchers are live, a real edit is heard.
    std::fs::write(repos["r3"].repo.join("a.txt"), "edit\n").unwrap();
    assert!(
        react(&mut rx, &repos, Duration::from_secs(3)).await >= 1,
        "the watcher heard nothing"
    );
}

/// (user+system CPU of this process, of its waited-for children) so far.
fn cpu_times() -> (Duration, Duration) {
    let take = |who| {
        // SAFETY: getrusage only writes the zeroed struct we hand it.
        let mut u: libc::rusage = unsafe { std::mem::zeroed() };
        unsafe { libc::getrusage(who, &mut u) };
        let tv = |t: libc::timeval| Duration::new(t.tv_sec as u64, t.tv_usec as u32 * 1000);
        tv(u.ru_utime) + tv(u.ru_stime)
    };
    (take(libc::RUSAGE_SELF), take(libc::RUSAGE_CHILDREN))
}

/// This process's resident set now, in MB (`ps`, so no extra dependency).
fn rss_mb() -> u64 {
    let out = std::process::Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .trim()
        .parse::<u64>()
        .unwrap_or(0)
        / 1024
}

/// Load scenario (G-452): N scripted agents edit and commit in their own
/// linked worktrees while a person works in the main checkout — status and
/// the first graph page every 250 ms (what the page re-reads after a change
/// event), a stage + unstage every second — with the main checkout watched.
/// Prints one markdown row per N for docs/testing/git-performance.md:
/// `OTTO_LOAD_SECS=60 cargo test -p otto-git --lib load_scenario -- --ignored --nocapture`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore]
async fn load_scenario_agents_commit_while_a_person_works() {
    let secs: u64 = std::env::var("OTTO_LOAD_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(20);
    eprintln!("| writers | person status+graph p50 / p95 / max | stage+unstage p95 | change events/min | person git spawns/min (the harness's own reads) | agent commits/min | Otto CPU % | git CPU % (all children) | RSS MB start → end |");
    eprintln!("|---|---|---|---|---|---|---|---|---|");
    for writers in [1usize, 5, 10] {
        let f = Fixture::new();
        let root = f.repo.parent().unwrap().to_path_buf();
        let wts: Vec<PathBuf> = (0..writers)
            .map(|i| {
                let wt = root.join(format!("agent{i}"));
                sh(
                    &f.repo,
                    &[
                        "worktree",
                        "add",
                        "-q",
                        "-b",
                        &format!("agent{i}"),
                        wt.to_str().unwrap(),
                    ],
                );
                wt
            })
            .collect();
        let (tx, mut rx) = tokio::sync::broadcast::channel(4096);
        let w = crate::watch::RepoWatchers::new(tx);
        w.touch(&"main".to_string(), &"w".to_string(), &f.repo, None);
        tokio::time::sleep(Duration::from_millis(300)).await;
        f.take();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let commits = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let threads: Vec<_> = wts
            .into_iter()
            .enumerate()
            .map(|(i, wt)| {
                let (stop, commits) = (stop.clone(), commits.clone());
                std::thread::spawn(move || {
                    let mut n = 0;
                    while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                        std::fs::write(wt.join(format!("agent{i}.txt")), format!("{n}\n")).unwrap();
                        sh(&wt, &["add", "-A"]);
                        sh(&wt, &["commit", "-q", "-m", &format!("agent{i} step {n}")]);
                        commits.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        n += 1;
                        std::thread::sleep(Duration::from_millis(500));
                    }
                })
            })
            .collect();
        let (rss0, cpu0, t0) = (rss_mb(), cpu_times(), Instant::now());
        let (mut reads, mut stages, mut events) = (Vec::new(), Vec::new(), 0usize);
        let mut tick = 0u64;
        while t0.elapsed() < Duration::from_secs(secs) {
            while let Ok(ev) = rx.try_recv() {
                events += matches!(ev, otto_core::event::Event::RepoStatusChanged { .. }) as usize;
            }
            let t = Instant::now();
            f.git.status().await.unwrap();
            f.git.log(200, 0, true).await.unwrap();
            reads.push(t.elapsed());
            if tick.is_multiple_of(4) {
                std::fs::write(f.repo.join("person.txt"), format!("{tick}\n")).unwrap();
                let t = Instant::now();
                f.git.stage(&["person.txt".to_string()]).await.unwrap();
                f.git.unstage(&["person.txt".to_string()]).await.unwrap();
                stages.push(t.elapsed());
            }
            tick += 1;
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        stop.store(true, std::sync::atomic::Ordering::Relaxed);
        for t in threads {
            t.join().unwrap();
        }
        let wall = t0.elapsed();
        let cpu1 = cpu_times();
        let per_min = |n: usize| n as f64 * 60.0 / wall.as_secs_f64();
        let pct = |d: Duration| 100.0 * d.as_secs_f64() / wall.as_secs_f64();
        let q = |v: &mut Vec<Duration>, p: f64| {
            v.sort();
            v.get(((v.len() as f64 * p).ceil() as usize).saturating_sub(1))
                .copied()
                .unwrap_or_default()
        };
        let spawns = f.take_fg().len();
        let ms = |d: Duration| d.as_millis();
        eprintln!(
            "| {writers} | {} / {} / {} ms | {} ms | {:.0} | {:.0} | {:.0} | {:.0} | {:.0} | {rss0} → {} |",
            ms(q(&mut reads, 0.5)),
            ms(q(&mut reads, 0.95)),
            ms(q(&mut reads, 1.0)),
            ms(q(&mut stages, 0.95)),
            per_min(events),
            per_min(spawns),
            per_min(commits.load(std::sync::atomic::Ordering::Relaxed)),
            pct(cpu1.0 - cpu0.0),
            pct(cpu1.1 - cpu0.1),
            rss_mb(),
        );
    }
}

/// Large-tree guard: 100k tracked files + 10k untracked, `status()` under a
/// generous budget and the untracked rows capped. Slow to build (~20 s), so
/// ignored per PR; `.github/workflows/nightly-bench.yml` runs it nightly.
#[tokio::test]
#[ignore]
async fn large_tree_status_timing() {
    let tmp = tempfile::tempdir().unwrap();
    let repo = tmp.path();
    sh(repo, &["init", "-q", "-b", "main"]);
    sh(repo, &["config", "user.email", "t@example.com"]);
    sh(repo, &["config", "user.name", "T"]);
    sh(repo, &["config", "commit.gpgsign", "false"]);
    for d in 0..100 {
        let dir = repo.join(format!("d{d}"));
        std::fs::create_dir_all(&dir).unwrap();
        for f in 0..1000 {
            std::fs::write(dir.join(format!("f{f}.txt")), "x\n").unwrap();
        }
    }
    // Track a sentinel file inside `untracked/` so `--untracked-files=normal`
    // descends into the directory and enumerates all 10k untracked files
    // (an entirely-untracked directory collapses to 1 entry under `normal`).
    let un = repo.join("untracked");
    std::fs::create_dir_all(&un).unwrap();
    std::fs::write(un.join(".keep"), "").unwrap();
    sh(repo, &["add", "-A"]);
    sh(repo, &["commit", "-q", "-m", "big"]);
    for f in 0..10_000 {
        std::fs::write(un.join(format!("u{f}.txt")), "u\n").unwrap();
    }
    let git = LocalGit::new(repo);
    git.status().await.unwrap(); // warm the OS caches
    let t0 = Instant::now();
    let st = git.status().await.unwrap();
    let took = t0.elapsed();
    eprintln!("status on 100k tracked + 10k untracked: {took:?}");
    assert!(st.untracked_truncated);
    assert_eq!(st.untracked_total, Some(10_000));
    assert_eq!(st.changes.len(), crate::parse::UNTRACKED_ROW_CAP);
    let budget_ms: u64 = std::env::var("OTTO_STATUS_BUDGET_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3_000);
    assert!(
        took < Duration::from_millis(budget_ms),
        "status took {took:?} (budget {budget_ms} ms)"
    );
}

/// G-033: however many reads start at once, no more than the daemon-wide
/// read cap run at the same time (a shim records the live count).
#[tokio::test]
async fn concurrent_reads_stay_under_the_machine_wide_cap() {
    use std::os::unix::fs::PermissionsExt;
    let fx = Fixture::new();
    let tmp = tempfile::tempdir().unwrap();
    let (live, log) = (tmp.path().join("live"), tmp.path().join("peaks"));
    std::fs::create_dir(&live).unwrap();
    let shim = tmp.path().join("git");
    std::fs::write(
        &shim,
        format!(
            "#!/bin/sh\ntouch '{l}/'$$\nls '{l}' | wc -l >> '{p}'\nsleep 0.3\nrm -f '{l}/'$$\nexec git \"$@\"\n",
            l = live.display(),
            p = log.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();
    let git = LocalGit::new(&fx.repo).with_git_bin(&shim);
    let cap = crate::local::read_slot_count();
    let reads = (0..cap * 3).map(|_| {
        let g = git.clone();
        tokio::spawn(async move { g.run_read(&["rev-parse", "HEAD"]).await })
    });
    for r in futures_util::future::join_all(reads).await {
        r.unwrap().expect("read");
    }
    let peak = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .filter_map(|l| l.trim().parse::<usize>().ok())
        .max()
        .unwrap();
    assert!(peak <= cap, "peak {peak} > cap {cap}");
}

#[tokio::test]
async fn perf_guard_warm_git_caches_zero_spawns() {
    let f = Fixture::new();

    // 1. Warm worktree_cache: 0 git spawns on cached read.
    let wt_id = format!("perf-guard-wt-{}", otto_core::new_id());
    let _cold_wt = crate::worktree_cache::get_nonblocking(&wt_id, &f.git)
        .await
        .unwrap();
    let _ = f.take_fg();
    let _warm_wt = crate::worktree_cache::get_nonblocking(&wt_id, &f.git)
        .await
        .unwrap();
    assert!(
        f.take_fg().is_empty(),
        "warm worktree_cache hit must spawn 0 git processes"
    );

    // 2. Warm push_target and pull_mode: 0 git spawns on mtime-cached read.
    let _ = f.git.push_target().await.unwrap();
    let _ = f.git.pull_mode_config().await;
    let _ = f.take_fg();
    let _ = f.git.push_target().await.unwrap();
    let _ = f.git.pull_mode_config().await;
    assert!(
        f.take_fg().is_empty(),
        "warm push_target + pull_mode must spawn 0 git processes"
    );

    // 3. Warm refs_summary and log_fast: 0 git spawns.
    let _ = crate::plumbing::refs_summary(f.repo.clone(), None)
        .await
        .unwrap();
    let _ = crate::plumbing::log_fast(f.repo.clone(), 50, 0, true, None)
        .await
        .unwrap();
    let _ = f.take_fg();
    let _ = crate::plumbing::refs_summary(f.repo.clone(), None)
        .await
        .unwrap();
    let _ = crate::plumbing::log_fast(f.repo.clone(), 50, 0, true, None)
        .await
        .unwrap();
    assert!(
        f.take_fg().is_empty(),
        "warm refs_summary + log_fast must spawn 0 git processes"
    );

    // 4. Write-seeded status_cache suppresses self-echo and serves warm hit with 0 git spawns.
    let st_key = format!("perf-guard-st-{}", otto_core::new_id());
    crate::status_cache::set_watched(&st_key, true);
    let _ = crate::status_cache::seed_after_write(&st_key, &f.git).await;
    let _ = f.take_fg();
    assert!(
        crate::status_cache::is_self_echo(&st_key, &f.repo.join(".git")),
        "write-seeded status_cache must suppress immediate .git/index self-echo"
    );
    let _ = crate::status_cache::status_body(&st_key, &f.git)
        .await
        .unwrap();
    assert!(
        f.take_fg().is_empty(),
        "warm status_cache hit must spawn 0 git processes"
    );
}
