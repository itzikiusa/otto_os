use super::*;

async fn repo(dir: &Path) -> PathBuf {
    let path = dir.join("repo");
    fs::create_dir_all(path.join("app")).await.unwrap();
    let git = LocalGit::new(&path);
    git.run(&["init", "-q", "--template=", "-b", "main"])
        .await
        .unwrap();
    fs::write(path.join("app/file"), "initial").await.unwrap();
    fs::write(path.join(".gitignore"), "private.txt\n")
        .await
        .unwrap();
    git.run(&["add", "--", "app/file", ".gitignore"])
        .await
        .unwrap();
    git.run(&[
        "-c",
        "user.name=Fixture",
        "-c",
        "user.email=fixture@otto.invalid",
        "-c",
        "core.hooksPath=/dev/null",
        "commit",
        "--no-gpg-sign",
        "-qm",
        "initial",
    ])
    .await
    .unwrap();
    path
}

#[tokio::test]
async fn confines_the_checkout_and_keeps_the_parent_and_branch_on_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let repo = repo(&root).await;
    let host = GitWorktrees::new(root.clone());
    let mut request = Request::new(repo.join("app").to_str().unwrap(), "child01");
    let outside = root.join("requested");
    request.worktrees_root = Some(outside.to_string_lossy().into_owned());
    let result = host.provision(&request).await;
    let Provision::Provisioned(wt) = result else {
        panic!("{result:?}")
    };
    let path = Path::new(&wt.worktree_path);
    assert_eq!(path.parent().unwrap(), root.join("subagent-worktrees"));
    assert!(!outside.exists());
    assert_eq!(Path::new(&wt.child_cwd), path.join("app"));
    assert_eq!(wt.branch, "otto/subagent/child01");
    assert_eq!(wt.base_branch.as_deref(), Some("main"));
    assert_eq!(wt.relative_cwd.as_deref(), Some("app"));
    assert!(matches!(
        host.provision(&request).await,
        Provision::Fallback {
            code: Code::BranchConflict,
            ..
        }
    ));
    let mut stale = wt.clone();
    stale.base_sha = "mismatch".into();
    host.rollback(&stale).await;
    assert!(path.exists());
    host.rollback(&wt).await;
    assert!(!path.exists());
    let git = LocalGit::new(&repo);
    assert!(git.branch_exists(&wt.branch).await);
    assert_eq!(git.current_branch().await.unwrap(), "main");
    assert_eq!(
        fs::read_to_string(repo.join("app/file")).await.unwrap(),
        "initial"
    );
}

#[tokio::test]
async fn rollback_retains_ignored_and_tracked_edits() {
    let dir = tempfile::tempdir().unwrap();
    let repo = repo(dir.path()).await;
    let host = GitWorktrees::new(dir.path().into());
    for (id, file) in [("ignored", "private.txt"), ("tracked", "app/file")] {
        let request = Request::new(repo.to_str().unwrap(), id);
        let result = host.provision(&request).await;
        let Provision::Provisioned(wt) = result else {
            panic!("{result:?}")
        };
        let edited = Path::new(&wt.worktree_path).join(file);
        fs::write(&edited, "keep me").await.unwrap();
        host.rollback(&wt).await;
        assert_eq!(fs::read_to_string(edited).await.unwrap(), "keep me");
    }
}

#[tokio::test]
async fn reports_non_repository_and_refuses_symlinked_daemon_directory() {
    let dir = tempfile::tempdir().unwrap();
    let host = GitWorktrees::new(dir.path().into());
    let request = Request::new(dir.path().to_str().unwrap(), "plain");
    assert!(matches!(
        host.provision(&request).await,
        Provision::Fallback { code: Code::NotAGitRepo, fallback_cwd, .. }
            if fallback_cwd == request.repo_path
    ));
    let data = tempfile::tempdir().unwrap();
    let other = GitWorktrees::new(data.path().into());
    std::os::unix::fs::symlink(dir.path(), data.path().join("subagent-worktrees")).unwrap();
    assert!(matches!(
        other.provision(&request).await,
        Provision::Fallback {
            code: Code::PathConflict,
            ..
        }
    ));
}
