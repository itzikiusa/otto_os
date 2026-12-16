//! Git engine safety fixes (batch GE1): each test fails without its fix.
//! Real throwaway repositories under the system temp dir.

use super::*;

fn sh(dir: &Path, args: &[&str]) -> String {
    let mut cmd = std::process::Command::new("git");
    test_hermetic(&mut cmd);
    let out = cmd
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
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn repo() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = std::fs::canonicalize(tmp.path()).unwrap().join("repo");
    std::fs::create_dir(&dir).unwrap();
    sh(&dir, &["init", "-q", "-b", "main"]);
    sh(&dir, &["config", "user.email", "otto@test.local"]);
    sh(&dir, &["config", "user.name", "Otto Test"]);
    sh(&dir, &["config", "commit.gpgsign", "false"]);
    std::fs::write(dir.join("a.txt"), "a\n").unwrap();
    sh(&dir, &["add", "."]);
    sh(&dir, &["commit", "-qm", "init"]);
    (tmp, dir)
}

/// G-062: "Complete merge" with no merge (and no squash) pending must not
/// commit whatever happens to be staged.
#[tokio::test]
async fn complete_merge_without_a_merge_commits_nothing() {
    let (_tmp, dir) = repo();
    std::fs::write(dir.join("next.txt"), "next commit\n").unwrap();
    sh(&dir, &["add", "next.txt"]);
    let head = sh(&dir, &["rev-parse", "HEAD"]);
    let err = LocalGit::new(&dir)
        .merge_commit(Some("Merge x".into()))
        .await
        .unwrap_err();
    assert!(matches!(err, Error::Conflict(_)), "{err:?}");
    assert_eq!(sh(&dir, &["rev-parse", "HEAD"]), head);
}

/// G-011: a registered root that lost its `.git` must fail, not act on the
/// enclosing repository.
#[tokio::test]
async fn a_root_without_git_never_acts_on_the_enclosing_repo() {
    let (_tmp, outer) = repo();
    let inner = outer.join("inner");
    std::fs::create_dir(&inner).unwrap();
    std::fs::write(inner.join("f.txt"), "tracked\n").unwrap();
    sh(&outer, &["add", "."]);
    sh(&outer, &["commit", "-qm", "inner file"]);
    std::fs::write(inner.join("f.txt"), "edited by the person\n").unwrap();
    let git = LocalGit::new(&inner).at_root();
    let err = git.status().await.unwrap_err();
    assert!(matches!(err, Error::NotFound(_)), "{err:?}");
    assert!(git.discard(&["f.txt".to_string()]).await.is_err());
    assert_eq!(
        std::fs::read_to_string(inner.join("f.txt")).unwrap(),
        "edited by the person\n"
    );
}

/// G-013: an ignored `.env` that the other branch tracks is never silently
/// replaced by a branch switch or a merge.
#[tokio::test]
async fn switch_and_merge_refuse_to_overwrite_an_ignored_file() {
    let (_tmp, dir) = repo();
    sh(&dir, &["checkout", "-qb", "b"]);
    std::fs::write(dir.join(".env"), "TOKEN=from-branch\n").unwrap();
    sh(&dir, &["add", ".env"]);
    sh(&dir, &["commit", "-qm", "track .env"]);
    sh(&dir, &["checkout", "-q", "main"]);
    std::fs::write(dir.join(".gitignore"), ".env\n").unwrap();
    sh(&dir, &["add", ".gitignore"]);
    sh(&dir, &["commit", "-qm", "ignore .env"]);
    std::fs::write(dir.join(".env"), "TOKEN=mine\n").unwrap();
    let git = LocalGit::new(&dir);

    let err = git.checkout("b", false).await.unwrap_err();
    assert!(
        matches!(&err, Error::Conflict(m) if m.contains(".env")),
        "{err:?}"
    );
    let head = sh(&dir, &["rev-parse", "HEAD"]);
    let err = git
        .merge_branch("b", "main", LocalMergeStrategy::MergeCommit, false)
        .await
        .unwrap_err();
    assert!(matches!(&err, Error::Conflict(_)), "{err:?}");
    assert_eq!(sh(&dir, &["rev-parse", "HEAD"]), head);
    assert_eq!(
        std::fs::read_to_string(dir.join(".env")).unwrap(),
        "TOKEN=mine\n"
    );
}

/// G-255: a merge-tree that fails for a reason other than conflicts (an old
/// git: exit 129) is "couldn't tell", not "no conflicts".
#[tokio::test]
async fn merge_preview_that_could_not_tell_says_so() {
    let (tmp, dir) = repo();
    sh(&dir, &["checkout", "-qb", "b"]);
    std::fs::write(dir.join("b.txt"), "b\n").unwrap();
    sh(&dir, &["add", "b.txt"]);
    sh(&dir, &["commit", "-qm", "b"]);
    sh(&dir, &["checkout", "-q", "main"]);
    let shim = tmp.path().join("old-git");
    std::fs::write(
        &shim,
        "#!/bin/sh\nif [ \"$1\" = merge-tree ]; then echo 'error: unknown option write-tree' >&2; exit 129; fi\nexec git \"$@\"\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();
    let p = LocalGit::new(&dir)
        .with_git_bin(&shim)
        .merge_preview("b", "main", None)
        .await
        .unwrap();
    assert!(!p.conflicts);
    assert_eq!(
        p.unknown.as_deref(),
        Some("error: unknown option write-tree")
    );
    let clean = LocalGit::new(&dir)
        .merge_preview("b", "main", None)
        .await
        .unwrap();
    assert_eq!(clean.unknown, None);
}

/// G-262: "Keep working file" refuses a file still holding conflict markers
/// (unless asked to) and every side refuses a stale fingerprint.
#[tokio::test]
async fn keep_refuses_leftover_markers_and_sides_check_staleness() {
    let (_tmp, dir) = repo();
    sh(&dir, &["checkout", "-qb", "b"]);
    std::fs::write(dir.join("a.txt"), "theirs\n").unwrap();
    sh(&dir, &["commit", "-qam", "theirs"]);
    sh(&dir, &["checkout", "-q", "main"]);
    std::fs::write(dir.join("a.txt"), "ours\n").unwrap();
    sh(&dir, &["commit", "-qam", "ours"]);
    let git = LocalGit::new(&dir);
    let _ = git.run(&["merge", "b"]).await;
    let (_, fp) = git.conflict_file_with_fingerprint("a.txt").await.unwrap();

    let err = git
        .resolve_take_side("a.txt", "keep", None, false)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, Error::Conflict(m) if m.contains("line 1")),
        "{err:?}"
    );
    std::fs::write(dir.join("a.txt"), "edited in the IDE\n").unwrap();
    let err = git
        .resolve_take_side("a.txt", "ours", fp.as_deref(), false)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, Error::Conflict(m) if m.contains("changed on disk")),
        "{err:?}"
    );
    assert_eq!(git.conflicted_paths().await.unwrap(), vec!["a.txt"]);

    std::fs::write(
        dir.join("a.txt"),
        "docs: a line starts with\n<<<<<<< like this\n",
    )
    .unwrap();
    git.resolve_take_side("a.txt", "keep", None, true)
        .await
        .unwrap();
    assert!(git.conflicted_paths().await.unwrap().is_empty());
}

/// G-060: the status a write returns never comes from a walk that started
/// before the write (a GET /status in flight when the user clicked Stage).
#[tokio::test]
async fn status_after_a_write_never_joins_an_older_walk() {
    let (tmp, dir) = repo();
    std::fs::write(dir.join("new.txt"), "new\n").unwrap();
    std::fs::write(dir.join("slow"), "").unwrap();
    std::fs::write(dir.join(".git/info/exclude"), "slow\nwalk.out\n").unwrap();
    // The first status walks at once, then sits on its answer for 1 s.
    let shim = tmp.path().join("slow-status");
    std::fs::write(
        &shim,
        "#!/bin/sh\nif [ \"$1\" = status ] && [ -f slow ]; then rm slow; git \"$@\" > walk.out; s=$?; sleep 1; cat walk.out; exit $s; fi\nexec git \"$@\"\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();
    let git = LocalGit::new(&dir).with_git_bin(&shim);
    let early = tokio::spawn({
        let git = git.clone();
        async move { git.status().await }
    });
    while dir.join("slow").exists() {
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    git.stage(&["new.txt".to_string()]).await.unwrap();
    let after = git.status().await.unwrap();
    let row = after.changes.iter().find(|c| c.path == "new.txt").unwrap();
    assert!(row.staged, "{row:?}");
    early.await.unwrap().unwrap();
}

/// G-035: a write whose trailing status read fails answers with
/// `status_error` instead of an error (the write already happened).
#[tokio::test]
async fn a_failed_status_after_a_write_is_not_an_error() {
    let (tmp, dir) = repo();
    let shim = tmp.path().join("status-fails");
    std::fs::write(
        &shim,
        "#!/bin/sh\nif [ \"$1\" = status ]; then echo 'fatal: status timed out' >&2; exit 128; fi\nexec git \"$@\"\n",
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();
    let st = LocalGit::new(&dir)
        .with_git_bin(&shim)
        .status_after_write()
        .await;
    assert!(
        st.status_error
            .as_deref()
            .is_some_and(|e| e.contains("timed out")),
        "{st:?}"
    );
    let ok = LocalGit::new(&dir).status_after_write().await;
    assert_eq!((ok.status_error, ok.branch.as_str()), (None, "main"));
}

/// G-030: verbs that run the repo's hooks get minutes, not the 30 s a
/// hook-less write keeps.
#[test]
fn hook_running_writes_get_their_own_budget() {
    let local = budget_for(SpawnClass::LocalWrite, "add");
    for verb in [
        "commit",
        "merge",
        "rebase",
        "cherry-pick",
        "revert",
        "checkout",
    ] {
        let hooked = budget_for(SpawnClass::LocalWrite, verb);
        assert!(
            hooked >= std::time::Duration::from_secs(600),
            "{verb}: {hooked:?}"
        );
    }
    assert!(local < std::time::Duration::from_secs(600), "{local:?}");
    assert_eq!(
        budget_for(SpawnClass::LocalRead, "commit"),
        budget_for(SpawnClass::LocalRead, "log")
    );
}

/// G-015: a failed git is logged by verb and argument count — a commit a
/// hook rejected never writes its message into the daemon log.
#[tokio::test]
async fn failed_git_logs_never_carry_the_commit_message() {
    #[derive(Clone, Default)]
    struct Buf(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
    impl std::io::Write for Buf {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let buf = Buf::default();
    let writer = buf.clone();
    let sub = tracing_subscriber::fmt()
        .with_writer(move || writer.clone())
        .with_ansi(false)
        .finish();
    let _log = tracing::subscriber::set_default(sub);
    let (_tmp, dir) = repo();
    let hook = dir.join(".git/hooks/pre-commit");
    std::fs::create_dir_all(hook.parent().unwrap()).unwrap();
    std::fs::write(&hook, "#!/bin/sh\necho 'rejected by policy' >&2\nexit 1\n").unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(dir.join("a.txt"), "changed\n").unwrap();
    sh(&dir, &["add", "a.txt"]);
    let canary = "PRIVATE_canary_subject_7f3a";
    let err = LocalGit::new(&dir)
        .person_initiated()
        .commit(canary, false)
        .await;
    assert!(err.is_err());
    let log = String::from_utf8_lossy(&buf.0.lock().unwrap()).into_owned();
    assert!(log.contains("git failed"), "the failure is logged: {log}");
    assert!(!log.contains(canary), "{log}");
}

/// G-031: a remote that accepts and never answers ends as a stall well under
/// the wall-clock backstop.
#[tokio::test]
async fn a_silent_remote_fails_as_a_stall() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let _hold = std::thread::spawn(move || {
        let held: Vec<_> = listener.incoming().take(4).collect();
        std::thread::sleep(std::time::Duration::from_secs(60));
        drop(held);
    });
    let (_tmp, dir) = repo();
    let url = format!("http://127.0.0.1:{port}/r.git");
    sh(&dir, &["remote", "add", "origin", &url]);
    let started = std::time::Instant::now();
    let err = LocalGit::new(&dir)
        .run_automation(&["fetch", "origin"], true)
        .await
        .unwrap_err();
    assert!(
        started.elapsed() < std::time::Duration::from_secs(40),
        "{:?}",
        started.elapsed()
    );
    assert!(err.to_string().contains("connection stalled"), "{err}");
}

/// G-001: a whole-file discard of a modified and an untracked file is undone
/// byte-for-byte by applying the backup it keeps.
#[tokio::test]
async fn discard_backup_restores_modified_and_untracked_files() {
    let (_tmp, dir) = repo();
    std::fs::write(dir.join("a.txt"), "edited\r\nno newline").unwrap();
    std::fs::write(dir.join("new.bin"), [0u8, 159, 146, 150, 10]).unwrap();
    std::fs::write(dir.join("other.txt"), "not discarded\n").unwrap();
    let git = LocalGit::new(&dir);
    let paths = vec!["a.txt".to_string(), "new.bin".to_string()];
    let sha = git.discard_backup(&paths).await.unwrap().expect("a backup");
    // G-243: the backup stays out of the person's stash list.
    assert!(git.stash_list().await.unwrap().is_empty());
    git.discard_with(&paths, false).await.unwrap();
    assert!(!dir.join("new.bin").exists());
    git.stash_apply(&sha).await.unwrap();
    assert_eq!(
        std::fs::read(dir.join("a.txt")).unwrap(),
        b"edited\r\nno newline"
    );
    assert_eq!(
        std::fs::read(dir.join("new.bin")).unwrap(),
        [0u8, 159, 146, 150, 10]
    );
    assert_eq!(
        std::fs::read_to_string(dir.join("other.txt")).unwrap(),
        "not discarded\n"
    );
}

#[tokio::test]
async fn discard_collapsed_folder_roundtrips_through_recovery() {
    let (_tmp, dir) = repo();
    let git = LocalGit::new(&dir);
    std::fs::create_dir_all(dir.join(".github/hooks/deep")).unwrap();
    std::fs::write(dir.join(".github/tracked"), "keep").unwrap();
    sh(&dir, &["add", ".github/tracked"]);
    sh(&dir, &["commit", "-qm", "existing workflow"]);
    let hook = dir.join(".github/hooks/impeccable.json");
    let nested = dir.join(".github/hooks/deep/a [b].bin");
    std::fs::write(&hook, "hook\r\n").unwrap();
    std::fs::write(&nested, [0, 255, 1]).unwrap();
    std::fs::create_dir_all(dir.join(".impeccable/surfaces")).unwrap();
    std::fs::write(dir.join(".impeccable/surfaces/note.md"), "keep").unwrap();
    let paths = vec![".github/hooks/".to_owned()];
    let st = git.status().await.unwrap();
    assert!(st.changes.iter().any(|c| c.path == paths[0]));
    let sha = git
        .discard_selected(&paths, false, true)
        .await
        .unwrap()
        .unwrap();
    assert!(!hook.exists() && !nested.exists());
    assert_eq!(sh(&dir, &["status", "--porcelain"]), "?? .impeccable/");
    git.stash_apply(&sha).await.unwrap();
    assert_eq!(std::fs::read(hook).unwrap(), b"hook\r\n");
    assert_eq!(std::fs::read(nested).unwrap(), [0, 255, 1]);
}

#[tokio::test]
async fn discard_folder_keeps_ignored_tracked_staged_and_sibling_files() {
    for keep_staged in [false, true] {
        let (_tmp, dir) = repo();
        let git = LocalGit::new(&dir);
        for folder in ["app/[id]", "app/i", "app/[id]-other"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
            std::fs::write(dir.join(folder).join("new"), "new").unwrap();
        }
        std::fs::write(dir.join(".gitignore"), "*.ignored\n").unwrap();
        std::fs::write(dir.join("app/[id]/private.ignored"), "keep").unwrap();
        std::fs::write(dir.join("app/[id]/tracked"), "base").unwrap();
        sh(&dir, &["add", ".gitignore", "app/[id]/tracked"]);
        sh(&dir, &["commit", "-qm", "tracked"]);
        std::fs::write(dir.join("app/[id]/tracked"), "edit").unwrap();
        std::fs::write(dir.join("app/[id]/staged"), "staged").unwrap();
        sh(&dir, &["add", "app/[id]/staged"]);
        let paths = vec!["app/[id]/".to_owned()];
        git.discard_with(&paths, keep_staged).await.unwrap();
        assert!(!dir.join("app/[id]/new").exists());
        assert_eq!(sh(&dir, &["show", ":app/[id]/staged"]), "staged");
        assert_eq!(
            std::fs::read(dir.join("app/[id]/tracked")).unwrap(),
            b"edit"
        );
        assert!(dir.join("app/[id]/private.ignored").exists());
        assert!(dir.join("app/i/new").exists());
        assert!(dir.join("app/[id]-other/new").exists());
        assert!(matches!(
            git.discard_with(&paths, keep_staged).await,
            Err(Error::Conflict(_))
        ));
    }
}

#[tokio::test]
async fn discard_untracked_replacement_preserves_staged_deletion() {
    let (_tmp, dir) = repo();
    let git = LocalGit::new(&dir);
    sh(&dir, &["rm", "a.txt"]);
    std::fs::write(dir.join("a.txt"), "replacement").unwrap();
    let sha = git
        .discard_selected(&["a.txt".into()], true, true)
        .await
        .unwrap()
        .unwrap();
    assert!(!dir.join("a.txt").exists());
    assert_eq!(sh(&dir, &["diff", "--cached", "--name-status"]), "D\ta.txt");
    git.stash_apply(&sha).await.unwrap();
    assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"replacement");
}

#[tokio::test]
async fn discard_folder_batched_selection_handles_duplicates_and_literal_names() {
    let (_tmp, dir) = repo();
    let git = LocalGit::new(&dir);
    for d in ["[id]", "i", "[id]-copy"] {
        std::fs::create_dir(dir.join(d)).unwrap();
        std::fs::write(dir.join(d).join("a?"), "hi").unwrap();
    }
    let mut paths: Vec<String> = (0..201).map(|i| format!("not-present-{i}")).collect();
    paths.extend(["[id]/".into(), "[id]/a?".into(), "[id]/".into()]);
    let sha = git
        .discard_selected(&paths, true, true)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        sh(&dir, &["ls-tree", "-r", "--name-only", &format!("{sha}^3")]),
        "[id]/a?"
    );
    assert!(!dir.join("[id]/a?").exists());
    assert!(dir.join("i/a?").exists());
    assert!(dir.join("[id]-copy/a?").exists());
    git.stash_apply(&sha).await.unwrap();
    assert_eq!(std::fs::read(dir.join("[id]/a?")).unwrap(), b"hi");
}

#[tokio::test]
async fn discard_rejects_nested_repository_before_changing_other_paths() {
    let (_tmp, dir) = repo();
    let git = LocalGit::new(&dir);
    std::fs::create_dir_all(dir.join("outer/inner")).unwrap();
    sh(&dir, &["init", "-q", "outer/inner"]);
    std::fs::write(dir.join("outer/inner/keep"), "private").unwrap();
    std::fs::write(dir.join("outer/file"), "unchanged").unwrap();
    std::fs::write(dir.join("a.txt"), "edit").unwrap();
    let result = git
        .discard_selected(&["outer/".into(), "a.txt".into()], false, true)
        .await;
    assert!(matches!(result, Err(Error::Conflict(_))), "{result:?}");
    assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"edit");
    assert!(dir.join("outer/file").exists() && dir.join("outer/inner/keep").exists());
}

#[cfg(unix)]
#[tokio::test]
async fn discard_folder_undo_restores_symlink_and_never_touches_its_target() {
    let (tmp, dir) = repo();
    let git = LocalGit::new(&dir);
    let target = tmp.path().join("outside");
    std::fs::write(&target, "private").unwrap();
    std::fs::create_dir(dir.join("links")).unwrap();
    std::os::unix::fs::symlink(&target, dir.join("links/current")).unwrap();
    let sha = git
        .discard_selected(&["links/".into()], false, true)
        .await
        .unwrap()
        .unwrap();
    assert!(!dir.join("links/current").exists());
    assert_eq!(std::fs::read(&target).unwrap(), b"private");
    git.stash_apply(&sha).await.unwrap();
    assert_eq!(
        std::fs::read_link(dir.join("links/current")).unwrap(),
        target
    );
}

#[tokio::test]
async fn discard_undo_never_replays_unrelated_staged_content() {
    let (_tmp, dir) = repo();
    std::fs::write(dir.join("a.txt"), "unrelated\n").unwrap();
    sh(&dir, &["add", "a.txt"]);
    std::fs::create_dir(dir.join("hooks")).unwrap();
    std::fs::write(dir.join("hooks/x"), "restore me").unwrap();
    let git = LocalGit::new(&dir);
    let sha = git
        .discard_selected(&["hooks/".into()], true, true)
        .await
        .unwrap()
        .unwrap();
    // Simulate the person later deciding to revert the independent edit
    // before restoring the folder via Recovery.
    git.discard(&["a.txt".into()]).await.unwrap();
    git.stash_apply(&sha).await.unwrap();
    assert_eq!(std::fs::read(dir.join("hooks/x")).unwrap(), b"restore me");
    assert_eq!(std::fs::read(dir.join("a.txt")).unwrap(), b"a\n");
}
