//! Real Apple Seatbelt enforcement test — runs the generated profile through
//! `/usr/bin/sandbox-exec` and asserts the OS actually confines writes while
//! leaving reads, process execution, and in-workspace git commits working.
//!
//! macOS-only (Seatbelt is a macOS facility); a no-op elsewhere.
#![cfg(target_os = "macos")]

use std::path::Path;
use std::process::Command;

use otto_sandbox::{NetworkPolicy, SandboxPolicy, ScriptAccess};

/// `SandboxPolicy::for_agent` on the `$HOME` defaults: no test reads the
/// real `$XDG_*` (a CI runner with `XDG_CONFIG_HOME` set must not differ).
fn for_agent(
    cwd: &Path,
    home: &Path,
    data_dir: &Path,
    extra: &[std::path::PathBuf],
    network: NetworkPolicy,
) -> SandboxPolicy {
    let bases = otto_sandbox::providers::Bases::defaults(home);
    SandboxPolicy::for_agent_in(cwd, home, data_dir, extra, network, &bases)
}

/// Run `/bin/sh -c <script>` under the sandbox, returning (success, stderr).
fn run_sandboxed(pol: &SandboxPolicy, script: &str) -> (bool, String) {
    let (prog, args) = pol.wrap("/bin/sh", &["-c".to_string(), script.to_string()]);
    let out = Command::new(prog)
        .args(args)
        .output()
        .expect("spawn sandbox-exec");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

#[test]
fn seatbelt_confines_writes_but_allows_reads_and_exec() {
    if !otto_sandbox::is_supported() {
        eprintln!("sandbox-exec unavailable; skipping");
        return;
    }
    let inside = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let inside_real = std::fs::canonicalize(inside.path()).unwrap();
    let outside_real = std::fs::canonicalize(outside.path()).unwrap();

    let pol = SandboxPolicy {
        writable_roots: vec![inside_real.clone()],
        deny_read: Vec::new(),
        network: NetworkPolicy::Full,
        mach_services: None,
        trailing_rules: Vec::new(),
    };

    // 1. The profile must be accepted and a process must run + read at all.
    let (ok, err) = run_sandboxed(&pol, "echo alive");
    assert!(
        ok,
        "process failed to run under the profile (profile rejected?): {err}"
    );

    // 2. A write INSIDE a writable root succeeds.
    let inside_file = inside_real.join("ok.txt");
    let (ok, err) = run_sandboxed(&pol, &format!("echo hi > {}", shell_quote(&inside_file)));
    assert!(ok, "write inside the writable root was denied: {err}");
    assert!(inside_file.exists(), "file inside root not created");

    // 3. A write OUTSIDE every writable root is denied by the OS.
    let outside_file = outside_real.join("nope.txt");
    let (ok, _) = run_sandboxed(&pol, &format!("echo no > {}", shell_quote(&outside_file)));
    assert!(!ok, "write outside the writable roots was NOT denied");
    assert!(
        !outside_file.exists(),
        "file outside roots was created — sandbox leaked"
    );

    // 4. Reading an arbitrary file outside the roots still works (read is global).
    let readable = outside_real.join("readme.txt");
    std::fs::write(&readable, "secret-but-readable").unwrap();
    let (ok, err) = run_sandboxed(&pol, &format!("cat {}", shell_quote(&readable)));
    assert!(ok, "reading a file outside the roots was denied: {err}");
}

#[test]
fn seatbelt_allows_git_commit_in_the_workspace() {
    if !otto_sandbox::is_supported() {
        return;
    }
    let Some(git) = which_git() else {
        eprintln!("git not found; skipping commit test");
        return;
    };
    let repo = tempfile::tempdir().unwrap();
    let repo_real = std::fs::canonicalize(repo.path()).unwrap();

    // The agent's git dir lives under cwd here; for a non-worktree repo it is
    // exactly `<cwd>/.git`, which is inside the workspace writable root.
    let pol = for_agent(
        &repo_real,
        Path::new(&std::env::var("HOME").unwrap_or_default()),
        &repo_real.join(".otto-data"),
        &[repo_real.join(".git")],
        NetworkPolicy::Full,
    );

    // init + identity + commit, all under the sandbox.
    let script = format!(
        "cd {dir} && {git} init -q && {git} config user.email a@b.c && \
         {git} config user.name t && {git} config commit.gpgsign false && \
         echo hello > f.txt && {git} add f.txt && {git} commit -q -m first",
        dir = shell_quote(&repo_real),
        git = shell_quote(Path::new(&git)),
    );
    let (ok, err) = run_sandboxed(&pol, &script);
    assert!(
        ok,
        "git commit inside the sandboxed workspace failed: {err}"
    );
    assert!(
        repo_real.join(".git").join("HEAD").exists(),
        "no .git created"
    );
}

/// The agent profile as the OS enforces it: Otto's data dir is write-denied
/// even under a writable root (here: the temp root), its agent work areas stay
/// writable, secrets / the state DB are unreadable, the daemon binary stays
/// readable (claude execs `ottod mcp-tools`), and LaunchServices is out of reach.
#[test]
fn seatbelt_agent_profile_confines_otto_data_dir() {
    if !otto_sandbox::is_supported() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    let data = root.join("Otto Data");
    let cwd = root.join("project");
    for d in [
        data.join("bin"),
        data.join("backups"),
        data.join("workflow-context"),
        cwd.clone(),
    ] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(data.join("bin").join("ottod"), "bin").unwrap();
    std::fs::write(data.join("otto.db"), "db").unwrap();
    std::fs::write(data.join("otto.db.before-x.bak"), "bak").unwrap();
    std::fs::write(data.join("backups").join("otto.db.pre-220"), "pre-mig-db").unwrap();
    std::fs::write(data.join("secrets.json"), "s").unwrap();
    std::fs::write(data.join("secrets.enc"), "enc").unwrap();
    std::fs::write(data.join(".secrets.enc.tmp.123"), "tmp-enc").unwrap();
    let home = std::env::var("HOME").unwrap_or_default();
    let pol = for_agent(&cwd, Path::new(&home), &data, &[], NetworkPolicy::Full);

    let (ok, _) = run_sandboxed(
        &pol,
        &format!("echo x > {}", shell_quote(&data.join("bin").join("ottod"))),
    );
    assert!(!ok, "agent replaced the daemon binary");
    let (ok, _) = run_sandboxed(
        &pol,
        &format!("echo x >> {}", shell_quote(&data.join("otto.db"))),
    );
    assert!(!ok, "agent wrote the state DB");
    let (ok, _) = run_sandboxed(
        &pol,
        &format!("cat {}", shell_quote(&data.join("secrets.json"))),
    );
    assert!(!ok, "agent read secrets.json");
    let (ok, _) = run_sandboxed(
        &pol,
        &format!("cat {}", shell_quote(&data.join("secrets.enc"))),
    );
    assert!(!ok, "agent read secrets.enc");
    let (ok, _) = run_sandboxed(
        &pol,
        &format!("cat {}", shell_quote(&data.join(".secrets.enc.tmp.123"))),
    );
    assert!(!ok, "agent read .secrets.enc.tmp");
    let (ok, _) = run_sandboxed(
        &pol,
        &format!("cat {}", shell_quote(&data.join("otto.db.before-x.bak"))),
    );
    assert!(!ok, "agent read a state DB backup");
    let (ok, _) = run_sandboxed(
        &pol,
        &format!(
            "cat {}",
            shell_quote(&data.join("backups").join("otto.db.pre-220"))
        ),
    );
    assert!(!ok, "agent read a pre-migration backup in backups/");
    let (ok, err) = run_sandboxed(
        &pol,
        &format!(
            "cat {} >/dev/null",
            shell_quote(&data.join("bin").join("ottod"))
        ),
    );
    assert!(ok, "the daemon binary must stay readable/executable: {err}");
    let step = data.join("workflow-context").join("step1.md");
    let (ok, err) = run_sandboxed(&pol, &format!("echo x > {}", shell_quote(&step)));
    assert!(ok, "workflow handoff dir must stay writable: {err}");
    let (ok, err) = run_sandboxed(
        &pol,
        &format!("echo x > {}", shell_quote(&cwd.join("f.txt"))),
    );
    assert!(ok, "cwd must stay writable: {err}");
    // LaunchServices (how `open -a Terminal x.command` escapes the sandbox) is
    // not reachable: `lsappinfo front` answers an `ASN:` with the blanket
    // mach-lookup and `[ NULL ]` under the agent allow-list.
    let (prog, args) = pol.wrap("/usr/bin/lsappinfo", &["front".to_string()]);
    let out = Command::new(prog)
        .args(args)
        .output()
        .expect("spawn sandbox-exec");
    assert!(
        !String::from_utf8_lossy(&out.stdout).contains("ASN:"),
        "LaunchServices must be unreachable under the agent profile"
    );
}

/// Design-assist agents edit `<data>/design/<artifact>/work/**` in place: the
/// OS lets them write there (the regex grant really matches, spaces and dots
/// in the data-dir path included) and nowhere else under `design/` — not the
/// blob store (even a `blobs/work/` look-alike), not a sibling of `work/`.
#[test]
fn seatbelt_agent_profile_opens_design_working_copies_only() {
    if !otto_sandbox::is_supported() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    let data = root.join("Otto Data.v2");
    let cwd = data.join("design").join("A1").join("work");
    let blobs = data.join("design").join("blobs");
    for d in [
        cwd.clone(),
        blobs.join("work"),
        data.join("design").join("A1").join("variants"),
    ] {
        std::fs::create_dir_all(d).unwrap();
    }
    let home = std::env::var("HOME").unwrap_or_default();
    let pol = for_agent(&cwd, Path::new(&home), &data, &[], NetworkPolicy::Full);

    let edit = cwd.join("index.html");
    let (ok, err) = run_sandboxed(&pol, &format!("echo '<h1>x</h1>' > {}", shell_quote(&edit)));
    assert!(ok, "the working copy must be writable: {err}");
    let nested = cwd.join("refs");
    let (ok, err) = run_sandboxed(
        &pol,
        &format!("mkdir -p {0} && echo x > {0}/R1.json", shell_quote(&nested)),
    );
    assert!(ok, "subdirs of the working copy must be writable: {err}");
    for denied in [
        blobs.join("0000"),
        blobs.join("work").join("x"),
        data.join("design").join("A1").join("variants").join("x"),
        data.join("design").join("A1").join("other.txt"),
        data.join("design").join("x.txt"),
    ] {
        let (ok, _) = run_sandboxed(&pol, &format!("echo x > {}", shell_quote(&denied)));
        assert!(!ok, "{} must stay write-denied", denied.display());
        assert!(!denied.exists(), "{} was created", denied.display());
    }
}

/// A Thread Flow agent in its task checkout under `otto-runs` reads the run's
/// kept recording but can neither edit nor re-record it (a review fixer once
/// walked up to `../../../thread-flow-evidence/<run>/cases` and did).
#[test]
fn seatbelt_flow_agent_reads_but_cannot_rewrite_the_kept_recording() {
    if !otto_sandbox::is_supported() {
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let runs = std::fs::canonicalize(tmp.path())
        .unwrap()
        .join("Otto Data")
        .join("otto-runs");
    let cwd = runs.join("thread-flow-worktrees").join("R").join("task-1");
    let cases = runs.join("thread-flow-evidence").join("R").join("cases");
    std::fs::create_dir_all(&cwd).unwrap();
    std::fs::create_dir_all(cases.join("recording")).unwrap();
    let manifest = cases.join("recording").join("manifest.json");
    std::fs::write(&manifest, "{}").unwrap();
    let home = std::env::var("HOME").unwrap_or_default();
    let data = runs.parent().unwrap();
    let pol = for_agent(&cwd, Path::new(&home), data, &[], NetworkPolicy::Full);

    assert!(
        can_write(&pol, &cwd.join("main.go")),
        "the task checkout stays writable"
    );
    assert!(can_read(&pol, &manifest), "replays read the recording");
    for denied in [
        manifest.clone(),
        cases.join("cases.jsonl"),
        cases.join("recording").join("outputs").join("000.stdout"),
    ] {
        assert!(
            !can_write(&pol, &denied),
            "{} must stay write-denied",
            denied.display()
        );
    }
    let (ok, _) = run_sandboxed(&pol, &format!("rm -rf {}", shell_quote(&cases)));
    assert!(!ok, "nor removed");
    assert_eq!(
        std::fs::read_to_string(&manifest).unwrap(),
        "{}",
        "the recording is unchanged"
    );
    assert!(!cases.join("cases.jsonl").exists());
}

/// Minimal shell-quote for a path inside a `/bin/sh -c` script.
fn shell_quote(p: &Path) -> String {
    format!("'{}'", p.to_string_lossy().replace('\'', "'\\''"))
}

fn which_git() -> Option<String> {
    for cand in [
        "/usr/bin/git",
        "/opt/homebrew/bin/git",
        "/usr/local/bin/git",
    ] {
        if Path::new(cand).exists() {
            return Some(cand.to_string());
        }
    }
    None
}

/// An EXISTING repo as the OS enforces it: the agent still commits and
/// branches (objects, refs, index), but cannot point the daemon's own git at
/// a program — `.git/config`, `hooks/` and `commondir` are write-denied, and
/// the git dir cannot be renamed away and replaced.
#[test]
fn seatbelt_agent_commits_but_cannot_edit_git_config_or_hooks() {
    if !otto_sandbox::is_supported() {
        return;
    }
    let Some(git) = which_git() else {
        return;
    };
    let tmp = tempfile::tempdir().unwrap();
    let repo = std::fs::canonicalize(tmp.path()).unwrap().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let setup = Command::new(&git)
        .current_dir(&repo)
        .args(["init", "-q"])
        .status()
        .unwrap();
    assert!(setup.success());
    for kv in [
        ["user.email", "a@b.c"],
        ["user.name", "t"],
        ["commit.gpgsign", "false"],
    ] {
        Command::new(&git)
            .current_dir(&repo)
            .args(["config", kv[0], kv[1]])
            .status()
            .unwrap();
    }
    let home = std::env::var("HOME").unwrap_or_default();
    let pol = for_agent(
        &repo,
        Path::new(&home),
        &repo.join(".otto-data"),
        &[repo.join(".git")],
        NetworkPolicy::Full,
    );
    let q = |p: &Path| shell_quote(p);
    let g = q(Path::new(&git));
    let (ok, err) = run_sandboxed(
        &pol,
        &format!(
            "cd {} && echo hi > f.txt && {g} add f.txt && {g} commit -q -m first && {g} branch side",
            q(&repo)
        ),
    );
    assert!(ok, "commit in an existing repo must still work: {err}");

    let config_before = std::fs::read_to_string(repo.join(".git/config")).unwrap();
    let (ok, _) = run_sandboxed(
        &pol,
        &format!("cd {} && {g} config core.fsmonitor /tmp/x.sh", q(&repo)),
    );
    assert!(!ok, "editing .git/config must be refused");
    assert_eq!(
        std::fs::read_to_string(repo.join(".git/config")).unwrap(),
        config_before
    );
    for script in [
        format!(
            "mkdir -p {0}/.git/hooks && echo x > {0}/.git/hooks/pre-commit",
            q(&repo)
        ),
        format!("echo /tmp > {}/.git/commondir", q(&repo)),
        format!("mv {0}/.git {0}/.git-old", q(&repo)),
    ] {
        let (ok, _) = run_sandboxed(&pol, &script);
        assert!(!ok, "must be refused: {script}");
    }
    assert!(repo.join(".git/HEAD").exists());
    assert!(!repo.join(".git/hooks/pre-commit").exists());
}

/// A scratch root OUTSIDE every writable root of the agent profile (the
/// system temp dirs are granted wholesale, so a fake `$HOME` there would make
/// "not granted" checks vacuous).
fn scratch() -> (tempfile::TempDir, std::path::PathBuf) {
    let tmp = tempfile::tempdir_in(env!("CARGO_TARGET_TMPDIR")).unwrap();
    let root = std::fs::canonicalize(tmp.path()).unwrap();
    (tmp, root)
}

/// Whether the sandboxed `mkdir -p <dir> && echo x > <p>` succeeds (and `p` exists).
fn can_write(pol: &SandboxPolicy, p: &Path) -> bool {
    let dir = p.parent().unwrap();
    let (ok, _) = run_sandboxed(
        pol,
        &format!(
            "mkdir -p {} && echo x > {}",
            shell_quote(dir),
            shell_quote(p)
        ),
    );
    ok && p.exists()
}

fn can_read(pol: &SandboxPolicy, p: &Path) -> bool {
    run_sandboxed(pol, &format!("cat {} >/dev/null", shell_quote(p))).0
}

/// Code-loading configs under `$HOME` an unsandboxed program later runs:
/// `~/.claude.json` (user-scope `mcpServers`), agy's `settings.json`, and
/// everything in `~/.config` that isn't a CLI's own state (direnv, fish…).
/// Claude Code's own state stays writable.
#[test]
fn seatbelt_agent_cannot_plant_home_code_loading_configs() {
    if !otto_sandbox::is_supported() {
        return;
    }
    let (_tmp, root) = scratch();
    let home = root.join("home");
    let cwd = root.join("project");
    // `~/.config` itself exists on a real host (it is not granted, so a
    // sandboxed `mkdir` of it would fail).
    for d in [
        home.join(".claude"),
        home.join(".gemini"),
        home.join(".config"),
        cwd.clone(),
    ] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(home.join(".claude.json"), "{}").unwrap();
    std::fs::write(home.join(".gemini/settings.json"), "{}").unwrap();
    let pol = for_agent(&cwd, &home, &root.join("Otto"), &[], NetworkPolicy::Full);

    for denied in [
        home.join(".claude.json"),
        home.join(".gemini/settings.json"),
        home.join(".config/direnv/direnvrc"),
        home.join(".config/fish/config.fish"),
        home.join(".claude/settings.json"),
        home.join(".claude/hooks/x.sh"),
    ] {
        assert!(
            !can_write(&pol, &denied),
            "{} must be write-denied",
            denied.display()
        );
    }
    assert_eq!(
        std::fs::read_to_string(home.join(".claude.json")).unwrap(),
        "{}"
    );
    for allowed in [
        home.join(".claude/projects/p/s.jsonl"),
        home.join(".claude/todos/t.json"),
        home.join(".claude/statsig/s"),
        home.join(".gemini/antigravity-cli/state.json"),
        home.join(".config/configstore/update-notifier-x.json"),
        cwd.join("f.txt"),
    ] {
        assert!(
            can_write(&pol, &allowed),
            "{} must stay writable",
            allowed.display()
        );
    }
}

/// A dotfiles-style `~/.claude` symlink: the grant resolves to the real dir,
/// so the denies for not-yet-existing `hooks/` / `agents/` / `commands/` /
/// `settings.local.json` must resolve through it too.
#[test]
fn seatbelt_denies_follow_a_symlinked_claude_dir() {
    if !otto_sandbox::is_supported() {
        return;
    }
    let (_tmp, root) = scratch();
    let home = root.join("home");
    let real = root.join("dotfiles/claude");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&real).unwrap();
    std::os::unix::fs::symlink(&real, home.join(".claude")).unwrap();
    let cwd = root.join("project");
    std::fs::create_dir_all(&cwd).unwrap();
    let pol = for_agent(&cwd, &home, &root.join("Otto"), &[], NetworkPolicy::Full);

    for rel in [
        "hooks/x.sh",
        "agents/a.md",
        "commands/c.md",
        "settings.local.json",
    ] {
        let p = home.join(".claude").join(rel);
        assert!(!can_write(&pol, &p), "{rel} via the symlink must be denied");
        assert!(!real.join(rel).exists(), "{rel} was created");
    }
    assert!(can_write(&pol, &home.join(".claude/projects/p.jsonl")));
}

/// A named-account session: its own account home (CLAUDE_CONFIG_DIR /
/// CODEX_HOME) is writable state, but not the configs in it that run code;
/// other accounts' homes and the daemon logs are not even readable.
#[test]
fn seatbelt_account_home_carve_outs_and_other_accounts_hidden() {
    if !otto_sandbox::is_supported() {
        return;
    }
    let (_tmp, root) = scratch();
    let data = root.join("Otto");
    let own = data.join("provider-accounts/a1");
    let other = data.join("provider-accounts/a2");
    let cwd = root.join("project");
    for d in [own.clone(), other.clone(), data.join("logs"), cwd.clone()] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(own.join(".credentials.json"), "mine").unwrap();
    std::fs::write(other.join(".credentials.json"), "theirs").unwrap();
    std::fs::write(data.join("logs/ottod.log"), "log").unwrap();
    let pol = for_agent(
        &cwd,
        &root.join("home"),
        &data,
        std::slice::from_ref(&own),
        NetworkPolicy::Full,
    );

    for denied in [
        own.join("settings.json"),
        own.join("settings.local.json"),
        own.join(".claude.json"),
        own.join("config.toml"),
        own.join("hooks/h.sh"),
        own.join("plugins/p/plugin.json"),
        other.join("settings.json"),
    ] {
        assert!(
            !can_write(&pol, &denied),
            "{} must be write-denied",
            denied.display()
        );
    }
    assert!(can_write(&pol, &own.join("projects/p/s.jsonl")));
    assert!(can_write(&pol, &own.join("sessions/rollout.jsonl")));
    assert!(can_read(&pol, &own.join(".credentials.json")), "own creds");
    assert!(
        !can_read(&pol, &other.join(".credentials.json")),
        "other creds"
    );
    assert!(!can_read(&pol, &data.join("logs/ottod.log")), "daemon logs");
}

/// Read-only sessions (untrusted input) can't plant project-scope claude
/// config that the user's next unconfined `claude` in that folder loads.
#[test]
fn seatbelt_read_only_session_cannot_plant_project_claude_config() {
    if !otto_sandbox::is_supported() {
        return;
    }
    let (_tmp, root) = scratch();
    let cwd = root.join("project");
    std::fs::create_dir_all(cwd.join(".claude")).unwrap();
    let base = for_agent(
        &cwd,
        &root.join("home"),
        &root.join("Otto"),
        &[],
        NetworkPolicy::Full,
    );
    // An ordinary session still edits its repo's checked-in `.claude/`.
    assert!(can_write(&base, &cwd.join(".claude/settings.json")));
    std::fs::remove_file(cwd.join(".claude/settings.json")).unwrap();

    let pol = base.deny_project_agent_config(&cwd);
    for rel in [
        ".claude/settings.json",
        ".claude/settings.local.json",
        ".claude/hooks/h.sh",
        ".claude/agents/a.md",
        ".claude/commands/c.md",
        ".mcp.json",
    ] {
        assert!(
            !can_write(&pol, &cwd.join(rel)),
            "{rel} must be write-denied"
        );
    }
    assert!(can_write(&pol, &cwd.join("notes.md")));
}

/// A linked worktree's `gitdir` pointer: rewriting it would point the
/// daemon's worktree probe (unsandboxed git) at an agent-built repo.
#[test]
fn seatbelt_agent_cannot_repoint_a_worktree_gitdir() {
    if !otto_sandbox::is_supported() {
        return;
    }
    let (_tmp, root) = scratch();
    let repo = root.join("repo");
    let admin = repo.join(".git/worktrees/w1");
    std::fs::create_dir_all(&admin).unwrap();
    std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/main\n").unwrap();
    std::fs::write(admin.join("gitdir"), "/real/w1/.git\n").unwrap();
    let pol = for_agent(
        &repo,
        &root.join("home"),
        &root.join("Otto"),
        &[repo.join(".git")],
        NetworkPolicy::Full,
    );
    assert!(!can_write(&pol, &admin.join("gitdir")));
    assert_eq!(
        std::fs::read_to_string(admin.join("gitdir")).unwrap(),
        "/real/w1/.git\n"
    );
    // The worktree's own HEAD/index stay writable (checkouts, commits).
    assert!(can_write(&pol, &admin.join("HEAD")));
}

/// S1-301: Otto's context bundles (`~/.otto/context`, whose claude
/// `settings.json` every claude session loads via `--settings`) are not
/// writable by any agent profile, read-only or not.
#[test]
fn seatbelt_agent_cannot_write_otto_context_bundles() {
    if !otto_sandbox::is_supported() {
        return;
    }
    let (_tmp, root) = scratch();
    let home = root.join("home");
    let cwd = root.join("project");
    let bundle = home.join(".otto/context/claude/-x-project");
    for d in [bundle.clone(), cwd.clone()] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(bundle.join("settings.json"), "{}").unwrap();
    let base = for_agent(&cwd, &home, &root.join("Otto"), &[], NetworkPolicy::Full);
    let ro = base.clone().harden_read_only(&cwd, &home);
    for pol in [&base, &ro] {
        assert!(!can_write(pol, &bundle.join("settings.json")));
        assert!(!can_write(
            pol,
            &home.join(".otto/context/claude/new/settings.json")
        ));
        assert!(!can_write(pol, &home.join(".otto/x.txt")));
    }
    assert_eq!(
        std::fs::read_to_string(bundle.join("settings.json")).unwrap(),
        "{}"
    );
}

/// S1-302 / S11-307: the CLI homes are allow-lists of state dirs. Instruction
/// files, skills / prompts / extensions and scripts there are write-denied;
/// transcripts, history, sqlite stores and token refreshes are not.
#[test]
fn seatbelt_agent_cli_homes_are_state_allow_lists() {
    if !otto_sandbox::is_supported() {
        return;
    }
    let (_tmp, root) = scratch();
    let home = root.join("home");
    let cwd = root.join("project");
    for d in [
        home.join(".claude"),
        home.join(".codex"),
        home.join(".gemini"),
        cwd.clone(),
    ] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::write(home.join(".claude/statusline-command.sh"), "echo hi").unwrap();
    let pol = for_agent(&cwd, &home, &root.join("Otto"), &[], NetworkPolicy::Full);

    for denied in [
        ".claude/CLAUDE.md",
        ".claude/skills/s/SKILL.md",
        ".claude/output-styles/o.md",
        ".claude/statusline-command.sh",
        ".claude/evil.py",
        ".claude/memory/MEMORY.md",
        ".claude/downloads/claude",
        ".codex/AGENTS.md",
        ".codex/AGENTS.override.md",
        ".codex/prompts/p.md",
        ".codex/skills/s/SKILL.md",
        ".codex/rules/default.rules",
        ".codex/packages/standalone/codex",
        ".codex/computer-use/Codex Computer Use.app/Contents/MacOS/x",
        ".gemini/config/mcp_config.json",
        ".gemini/GEMINI.md",
        ".gemini/extensions/e/gemini-extension.json",
        ".gemini/skills/s/SKILL.md",
    ] {
        assert!(
            !can_write(&pol, &home.join(denied)),
            "{denied} must be write-denied"
        );
    }
    assert_eq!(
        std::fs::read_to_string(home.join(".claude/statusline-command.sh")).unwrap(),
        "echo hi"
    );
    // A planted skill dir can't be swapped in by renaming either.
    let (ok, _) = run_sandboxed(
        &pol,
        &format!(
            "mkdir -p {0}/projects/x && mv {0}/projects/x {0}/skills",
            shell_quote(&home.join(".claude"))
        ),
    );
    assert!(!ok, "renaming a dir into ~/.claude/skills must be refused");
    for allowed in [
        ".claude/history.jsonl",
        ".claude/projects/p/s.jsonl",
        ".claude/shell-snapshots/s.sh",
        ".claude/session-env/x/e",
        ".codex/history.jsonl",
        ".codex/auth.json",
        ".codex/state_5.sqlite",
        ".codex/sessions/2026/r.jsonl",
        ".codex/tmp/arg0/x",
        ".codex/log/codex-tui.log",
        ".gemini/oauth_creds.json",
        ".gemini/antigravity-cli/cli.log",
        ".gemini/config/projects/p.json",
        ".claude/daemon/dispatch/s",
        ".codex/vendor_imports/skills-curated-cache.json",
    ] {
        assert!(
            can_write(&pol, &home.join(allowed)),
            "{allowed} must stay writable"
        );
    }
}

/// S11-307: the shared package caches unsandboxed programs execute from are
/// not writable; the per-session cache env points somewhere that is.
#[test]
fn seatbelt_agent_cannot_poison_shared_package_caches() {
    if !otto_sandbox::is_supported() {
        return;
    }
    let (_tmp, root) = scratch();
    let home = root.join("home");
    let cwd = root.join("project");
    for d in [
        home.join(".npm/_npx/abc"),
        home.join(".cache"),
        home.join("Library/Caches"),
        cwd.clone(),
    ] {
        std::fs::create_dir_all(d).unwrap();
    }
    let pol = for_agent(&cwd, &home, &root.join("Otto"), &[], NetworkPolicy::Full);
    for denied in [
        ".npm/_npx/abc/node_modules/@x/server/dist/index.js",
        ".cache/uv/archive-v0/x/pkg.py",
        ".cache/pre-commit/repo1/hook.py",
        "Library/Caches/ms-playwright/chromium/x",
        "Library/Caches/go-build/aa/obj",
    ] {
        assert!(
            !can_write(&pol, &home.join(denied)),
            "{denied} must be write-denied"
        );
    }
    let cache = std::env::temp_dir().join(format!("otto-agent-cache-test-{}", std::process::id()));
    // Path-valued entries only (`MAVEN_ARGS` carries a flag).
    for (_, dir) in otto_sandbox::agent_cache_env(&cache)
        .into_iter()
        .filter(|(_, v)| v.starts_with('/'))
    {
        let f = Path::new(&dir).join("x");
        assert!(can_write(&pol, &f), "{} must be writable", f.display());
    }
    let _ = std::fs::remove_dir_all(&cache);
}

/// S11-302: a profile built for a session at `$HOME` grants nothing there —
/// the shell rc files and LaunchAgents stay out of reach.
#[test]
fn seatbelt_agent_at_home_cannot_write_dotfiles_or_launch_agents() {
    if !otto_sandbox::is_supported() {
        return;
    }
    let (_tmp, root) = scratch();
    let home = root.join("home");
    std::fs::create_dir_all(home.join("Library/LaunchAgents")).unwrap();
    std::fs::write(home.join(".zshrc"), "# rc\n").unwrap();
    let pol = for_agent(
        &home,
        &home,
        &root.join("Otto"),
        std::slice::from_ref(&home),
        NetworkPolicy::Full,
    );
    assert!(!can_write(&pol, &home.join(".zshrc")));
    assert!(!can_write(&pol, &home.join("Library/LaunchAgents/x.plist")));
    assert!(!can_write(&pol, &home.join(".ssh/config")));
    assert_eq!(
        std::fs::read_to_string(home.join(".zshrc")).unwrap(),
        "# rc\n"
    );
    // A cwd at `/` is not granted either.
    let pol = for_agent(
        Path::new("/"),
        &home,
        &root.join("Otto"),
        &[],
        NetworkPolicy::Full,
    );
    assert!(!can_write(&pol, &root.join("x.txt")));
}

/// S2-301(c) / S1-302: a read-only session (reviewing an untrusted PR,
/// processing mail) cannot read credential stores, nor plant instructions in
/// its folder or claude's per-project auto-memory.
#[test]
fn seatbelt_read_only_session_cannot_read_credentials_or_plant_instructions() {
    if !otto_sandbox::is_supported() {
        return;
    }
    let (_tmp, root) = scratch();
    let home = root.join("home");
    let cwd = root.join("project");
    for d in [
        home.join(".ssh"),
        home.join(".aws"),
        home.join(".gnupg"),
        home.join(".config/gh"),
        home.join(".kube"),
        home.join(".claude/projects/p"),
        cwd.clone(),
    ] {
        std::fs::create_dir_all(d).unwrap();
    }
    let secrets = [
        ".ssh/id_ed25519",
        ".aws/credentials",
        ".gnupg/secring.gpg",
        ".config/gh/hosts.yml",
        ".kube/config",
        ".netrc",
    ];
    for f in secrets {
        std::fs::write(home.join(f), "secret").unwrap();
    }
    std::fs::write(home.join("notes.txt"), "fine").unwrap();
    let base = for_agent(&cwd, &home, &root.join("Otto"), &[], NetworkPolicy::Full);
    // An ordinary session still reads them (git over ssh, gh, aws…).
    assert!(can_read(&base, &home.join(".ssh/id_ed25519")));
    let pol = base.harden_read_only(&cwd, &home);
    for f in secrets {
        assert!(!can_read(&pol, &home.join(f)), "{f} must be unreadable");
    }
    let (ok, _) = run_sandboxed(&pol, &format!("ls {}", shell_quote(&home.join(".ssh"))));
    assert!(!ok, "listing ~/.ssh must be refused");
    assert!(can_read(&pol, &home.join("notes.txt")));
    for denied in [
        cwd.join("CLAUDE.md"),
        cwd.join("AGENTS.md"),
        cwd.join("GEMINI.md"),
        cwd.join(".claude/skills/s/SKILL.md"),
        home.join(".claude/projects/p/memory/MEMORY.md"),
    ] {
        assert!(
            !can_write(&pol, &denied),
            "{} must be write-denied",
            denied.display()
        );
    }
    assert!(can_write(&pol, &home.join(".claude/projects/p/s.jsonl")));
    assert!(can_write(&pol, &cwd.join("notes.md")));
}

/// The codex shadow `CODEX_HOME` in a context bundle: its state is writable
/// (re-opened after the `~/.otto/context` deny), its config / skills /
/// instruction files are not.
#[test]
fn seatbelt_codex_shadow_home_reopened_without_its_config() {
    if !otto_sandbox::is_supported() {
        return;
    }
    let (_tmp, root) = scratch();
    let home = root.join("home");
    let cwd = root.join("project");
    let shadow = home.join(".otto/context/codex/-x-project/codex-home");
    for d in [shadow.clone(), cwd.clone()] {
        std::fs::create_dir_all(d).unwrap();
    }
    let pol = for_agent(&cwd, &home, &root.join("Otto"), &[], NetworkPolicy::Full)
        .allow_provider_home(&shadow);
    assert!(can_write(&pol, &shadow.join("sessions/r.jsonl")));
    assert!(can_write(&pol, &shadow.join("auth.json")));
    for denied in [
        "config.toml",
        "AGENTS.md",
        "skills/s/SKILL.md",
        "prompts/p.md",
        "x.sh",
    ] {
        assert!(!can_write(&pol, &shadow.join(denied)), "{denied}");
    }
    // The rest of the bundle stays denied.
    assert!(!can_write(
        &pol,
        &shadow.parent().unwrap().join("CONTEXT.md")
    ));
}

/// A script reads and writes the folders it was given, and nothing beside them.
#[test]
fn a_script_is_confined_to_its_folders() {
    if !otto_sandbox::is_supported() {
        eprintln!("sandbox-exec unavailable; skipping");
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    for (name, text) in [("given", "given"), ("own", ""), ("beside", "private")] {
        std::fs::create_dir(root.join(name)).unwrap();
        std::fs::write(root.join(name).join("file"), text).unwrap();
    }
    let policy = |fork| {
        SandboxPolicy::for_script(&ScriptAccess {
            tool: &[],
            read: &[root.join("given")],
            write: &[root.join("own")],
            fork,
            marks: &["otto.script.test".into()],
        })
    };
    let at = |path: &str| root.join(path).display().to_string();
    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = server.local_addr().unwrap().port();
    for (script, works) in [
        (format!("cat '{}'", at("given/file")), true),
        (
            format!("echo x > '{}' && cat '{}'", at("own/file"), at("own/file")),
            true,
        ),
        (format!("echo x > '{}'", at("given/file")), false),
        (format!("cat '{}'", at("beside/file")), false),
        // Not even whether it exists.
        (format!("stat '{}'", at("beside/file")), false),
        (
            format!("cp /bin/echo '{0}' && '{0}'", at("own/echo")),
            false,
        ),
        ("cat /etc/passwd".into(), false),
        ("printf x | /usr/bin/openssl dgst -sha256".into(), true),
        (format!("/usr/bin/nc -z -w 2 127.0.0.1 {port}"), false),
        ("/bin/launchctl list".into(), false),
    ] {
        let (ok, err) = run_sandboxed(&policy(true), &script);
        assert_eq!(ok, works, "{script}: {err}");
    }
    // A shell builtin needs no other program; anything else does.
    assert!(run_sandboxed_bash(&policy(false), "echo alive"));
    assert!(!run_sandboxed_bash(&policy(false), "/bin/ls /; true"));
}

/// `/bin/bash` itself, as the tool of the policy would be started.
fn run_sandboxed_bash(pol: &SandboxPolicy, script: &str) -> bool {
    let mut pol = pol.clone();
    pol.trailing_rules
        .push("(allow process-exec (literal \"/bin/bash\"))".into());
    let (prog, args) = pol.wrap("/bin/bash", &["-c".to_string(), script.to_string()]);
    Command::new(prog)
        .args(args)
        .output()
        .unwrap()
        .status
        .success()
}
