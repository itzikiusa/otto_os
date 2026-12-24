use super::*;
use std::path::Path;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = crate::hardened_std_command()
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

fn fixture() -> (tempfile::TempDir, LocalGit) {
    let dir = tempfile::tempdir().unwrap();
    git(dir.path(), &["init", "-q", "-b", "main"]);
    git(dir.path(), &["config", "user.name", "Fixture"]);
    git(
        dir.path(),
        &["config", "user.email", "fixture@example.test"],
    );
    git(dir.path(), &["config", "commit.gpgsign", "false"]);
    git(dir.path(), &["commit", "--allow-empty", "-qm", "base"]);
    git(
        dir.path(),
        &[
            "remote",
            "add",
            "upstream",
            "https://example.invalid/review.git",
        ],
    );
    git(dir.path(), &["config", "branch.main.remote", "upstream"]);
    git(
        dir.path(),
        &["config", "branch.main.merge", "refs/heads/review"],
    );
    git(dir.path(), &["config", "push.default", "upstream"]);
    git(
        dir.path(),
        &["update-ref", "refs/remotes/upstream/review", "HEAD"],
    );
    let local = LocalGit::new(dir.path());
    (dir, local)
}

#[tokio::test]
async fn bound_push_preserves_upstream_and_pins_source_after_preflight() {
    let (dir, local) = fixture();
    let target = local.push_target().await.unwrap();
    assert_eq!(target.remote, "upstream");
    assert_eq!(target.destination_ref, "refs/heads/review");
    let (args, tracking) = local.force_push_args(&target).await.unwrap();
    assert_eq!(tracking, "refs/remotes/upstream/review");
    // The command is captured, not executed: no force push, even to a fixture.
    git(dir.path(), &["checkout", "-qb", "other"]);
    git(
        dir.path(),
        &["commit", "--allow-empty", "-qm", "other work"],
    );
    assert!(args.contains(&format!("{}:refs/heads/review", target.source_sha)));
    assert!(args.contains(&"https://example.invalid/review.git".to_string()));
    assert!(args.contains(&format!(
        "--force-with-lease=refs/heads/review:{}",
        target.remote_sha.clone().unwrap()
    )));
    assert!(!args.contains(&"HEAD".to_string()));
    assert!(matches!(
        local.force_push_args(&target).await,
        Err(Error::Conflict(_))
    ));
}

#[tokio::test]
async fn bound_push_rejects_changed_source_destination_and_tracking_ref() {
    for change in ["source", "destination", "tracking"] {
        let (dir, local) = fixture();
        let target = local.push_target().await.unwrap();
        match change {
            "source" => {
                git(dir.path(), &["commit", "--allow-empty", "-qm", "new work"]);
            }
            "destination" => {
                git(
                    dir.path(),
                    &[
                        "remote",
                        "set-url",
                        "upstream",
                        "https://example.invalid/other.git",
                    ],
                );
            }
            _ => {
                git(
                    dir.path(),
                    &["update-ref", "-d", "refs/remotes/upstream/review"],
                );
            }
        }
        assert!(
            matches!(
                local.force_push_args(&target).await,
                Err(Error::Conflict(_))
            ),
            "{change}"
        );
    }
}

#[tokio::test]
async fn bound_push_refuses_fetched_commits_never_integrated_into_branch() {
    let (dir, local) = fixture();
    git(dir.path(), &["checkout", "-qb", "other"]);
    git(
        dir.path(),
        &["commit", "--allow-empty", "-qm", "someone else's commit"],
    );
    let incoming = git(dir.path(), &["rev-parse", "HEAD"]);
    git(dir.path(), &["checkout", "-q", "main"]);
    git(
        dir.path(),
        &["update-ref", "refs/remotes/upstream/review", &incoming],
    );
    let target = local.push_target().await.unwrap();
    assert!(matches!(
        local.force_push_args(&target).await,
        Err(Error::Conflict(_))
    ));
}

#[tokio::test]
async fn bound_push_allows_our_own_rewrite_and_refuses_multi_ref_config() {
    let (dir, local) = fixture();
    git(dir.path(), &["commit", "--allow-empty", "-qm", "published"]);
    git(
        dir.path(),
        &["update-ref", "refs/remotes/upstream/review", "HEAD"],
    );
    git(
        dir.path(),
        &["commit", "--amend", "--allow-empty", "-qm", "rewritten"],
    );
    let target = local.push_target().await.unwrap();
    assert!(local.force_push_args(&target).await.is_ok());
    git(
        dir.path(),
        &[
            "config",
            "remote.upstream.push",
            "refs/heads/*:refs/heads/*",
        ],
    );
    assert!(
        local.push_target().await.is_err(),
        "multi-ref push needs its own explicit consent"
    );
}

#[tokio::test]
async fn bound_push_refuses_url_rewriting_instead_of_reapplying_it() {
    let (dir, local) = fixture();
    git(
        dir.path(),
        &[
            "config",
            "url.https://other.invalid/.insteadOf",
            "https://example.invalid/",
        ],
    );
    git(
        dir.path(),
        &[
            "config",
            "url.https://third.invalid/.pushInsteadOf",
            "https://other.invalid/",
        ],
    );
    assert!(matches!(local.push_target().await, Err(Error::Conflict(_))));
}

#[tokio::test]
async fn publication_push_pins_proved_revision_and_never_forces_newer_remote() {
    let (dir, local) = fixture();
    let bare = dir.path().join("origin.git");
    std::fs::create_dir(&bare).unwrap();
    git(&bare, &["init", "--bare", "-q"]);
    git(
        dir.path(),
        &["remote", "add", "origin", bare.to_str().unwrap()],
    );
    let proved = git(dir.path(), &["rev-parse", "HEAD"]);
    // Model the branch advancing while a caller awaits credentials.
    git(
        dir.path(),
        &["commit", "--allow-empty", "-qm", "unproved later work"],
    );
    let later = git(dir.path(), &["rev-parse", "HEAD"]);
    git(
        dir.path(),
        &["tag", "-a", "unproved-tag", "-m", "fixture", &proved],
    );
    git(dir.path(), &["config", "push.followTags", "true"]);
    local.push_revision(None, &proved, "main").await.unwrap();
    assert_eq!(git(&bare, &["rev-parse", "refs/heads/main"]), proved);
    assert!(git(&bare, &["tag", "--list"]).is_empty());
    assert_eq!(git(dir.path(), &["rev-parse", "HEAD"]), later);
    // A normal forward publication remains allowed. A subsequent stale proof
    // must be rejected, never overwriting another writer's newer remote commit.
    local.push_revision(None, &later, "main").await.unwrap();
    assert!(matches!(
        local.push_revision(None, &proved, "main").await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(git(&bare, &["rev-parse", "refs/heads/main"]), later);
    assert!(matches!(
        local.push_revision(None, "HEAD", "main").await,
        Err(Error::Invalid(_))
    ));
}

/// A confirmed force push (to a LOCAL bare remote) moves the tracking ref too:
/// pushing to the resolved URL used to leave it on the old sha, so the branch
/// still read ↑1 ↓1 and Push re-offered the rejected push.
#[tokio::test]
async fn confirmed_force_push_moves_the_tracking_ref() {
    let root = tempfile::tempdir().unwrap();
    let bare = root.path().join("remote.git");
    let work = root.path().join("work");
    git(
        root.path(),
        &["init", "-q", "--bare", "-b", "main", bare.to_str().unwrap()],
    );
    git(
        root.path(),
        &["init", "-q", "-b", "main", work.to_str().unwrap()],
    );
    for kv in [
        ["user.name", "Fixture"],
        ["user.email", "fixture@example.test"],
        ["commit.gpgsign", "false"],
    ] {
        git(&work, &["config", kv[0], kv[1]]);
    }
    git(&work, &["remote", "add", "origin", bare.to_str().unwrap()]);
    git(&work, &["commit", "--allow-empty", "-qm", "published"]);
    git(&work, &["push", "-q", "-u", "origin", "main"]);
    git(
        &work,
        &["commit", "--amend", "--allow-empty", "-qm", "rewritten"],
    );
    let local = LocalGit::new(&work);
    let target = local.push_target().await.unwrap();
    local.push_confirmed(None, &target).await.unwrap();
    let head = git(&work, &["rev-parse", "HEAD"]);
    assert_eq!(git(&bare, &["rev-parse", "main"]), head);
    assert_eq!(git(&work, &["rev-parse", "refs/remotes/origin/main"]), head);
}

/// G-014: a plain Push sends only the checked-out branch. `push.default=
/// matching` is refused instead of publishing every matching branch, and a
/// configured `push.followTags` does not ride along.
#[tokio::test]
async fn plain_push_sends_only_the_checked_out_branch() {
    let dir = tempfile::tempdir().unwrap();
    let (bare, work) = (dir.path().join("remote.git"), dir.path().join("work"));
    git(
        dir.path(),
        &["init", "-q", "--bare", "-b", "main", "remote.git"],
    );
    git(dir.path(), &["clone", "-q", bare.to_str().unwrap(), "work"]);
    for (k, v) in [
        ("user.name", "Fixture"),
        ("user.email", "fixture@example.test"),
        ("commit.gpgsign", "false"),
    ] {
        git(&work, &["config", k, v]);
    }
    git(&work, &["commit", "--allow-empty", "-qm", "base"]);
    git(&work, &["push", "-q", "-u", "origin", "main"]);
    git(&work, &["branch", "other"]);
    git(&work, &["push", "-q", "origin", "other"]);
    git(&work, &["checkout", "-q", "other"]);
    git(&work, &["commit", "--allow-empty", "-qm", "other work"]);
    git(&work, &["checkout", "-q", "main"]);
    git(&work, &["commit", "--allow-empty", "-qm", "main work"]);
    git(&work, &["tag", "-a", "v1", "-m", "v1"]);
    let remote_other = git(&bare, &["rev-parse", "refs/heads/other"]);
    let remote_main = git(&bare, &["rev-parse", "refs/heads/main"]);
    let local = LocalGit::new(&work);

    git(&work, &["config", "push.default", "matching"]);
    let err = local.push_with(None, None, false).await.unwrap_err();
    assert!(matches!(err, Error::Conflict(_)), "{err:?}");
    assert_eq!(git(&bare, &["rev-parse", "refs/heads/other"]), remote_other);
    assert_eq!(git(&bare, &["rev-parse", "refs/heads/main"]), remote_main);

    git(&work, &["config", "push.default", "simple"]);
    git(&work, &["config", "push.followTags", "true"]);
    local.push_with(None, None, false).await.unwrap();
    assert_eq!(
        git(&bare, &["rev-parse", "refs/heads/main"]),
        git(&work, &["rev-parse", "main"])
    );
    assert_eq!(git(&bare, &["rev-parse", "refs/heads/other"]), remote_other);
    assert_eq!(git(&bare, &["tag", "-l"]), "");
}

/// G-103: a push whose submodule commit is not on the submodule's remote is a
/// typed 409 naming the path, and nothing is sent.
#[tokio::test]
async fn push_refuses_an_unpublished_submodule_commit() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    git(d, &["init", "-q", "--bare", "-b", "main", "sub.git"]);
    git(d, &["init", "-q", "--bare", "-b", "main", "super.git"]);
    git(
        d,
        &["clone", "-q", d.join("sub.git").to_str().unwrap(), "sub"],
    );
    git(
        d,
        &["clone", "-q", d.join("super.git").to_str().unwrap(), "work"],
    );
    for repo in ["sub", "work"] {
        for (k, v) in [
            ("user.name", "F"),
            ("user.email", "f@example.test"),
            ("commit.gpgsign", "false"),
        ] {
            git(&d.join(repo), &["config", k, v]);
        }
    }
    let sub = d.join("sub");
    git(&sub, &["commit", "--allow-empty", "-qm", "sub base"]);
    git(&sub, &["push", "-q", "origin", "main"]);
    let work = d.join("work");
    git(
        &work,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            d.join("sub.git").to_str().unwrap(),
            "libs/sub",
        ],
    );
    git(&work, &["commit", "-qm", "add sub"]);
    git(&work, &["push", "-q", "-u", "origin", "main"]);
    let inner = work.join("libs/sub");
    for (k, v) in [
        ("user.name", "F"),
        ("user.email", "f@example.test"),
        ("commit.gpgsign", "false"),
    ] {
        git(&inner, &["config", k, v]);
    }
    git(&inner, &["commit", "--allow-empty", "-qm", "unpublished"]);
    git(&work, &["commit", "-qam", "bump sub"]);
    let before = git(&d.join("super.git"), &["rev-parse", "main"]);
    let err = LocalGit::new(&work)
        .push_with(None, None, false)
        .await
        .unwrap_err();
    assert!(
        matches!(&err, Error::Conflict(m) if m.contains("submodule libs/sub")),
        "{err:?}"
    );
    assert_eq!(git(&d.join("super.git"), &["rev-parse", "main"]), before);
}

/// G-196: with `remote.pushDefault=fork`, publishing a branch and pushing a
/// tag land on the fork, not on origin; an explicit remote wins for a tag.
#[tokio::test]
async fn branch_and_tag_pushes_follow_the_push_remote() {
    let (dir, local) = fixture();
    let root = dir.path();
    for name in ["origin.git", "fork.git"] {
        git(
            root,
            &["init", "-q", "--bare", root.join(name).to_str().unwrap()],
        );
        git(
            root,
            &[
                "remote",
                "add",
                name.trim_end_matches(".git"),
                root.join(name).to_str().unwrap(),
            ],
        );
    }
    git(root, &["config", "remote.pushDefault", "fork"]);
    git(root, &["checkout", "-qb", "feat"]);
    git(root, &["tag", "v1"]);
    local.push_branch(None, Some("feat")).await.expect("push");
    local
        .push_tag("v1", &local.push_remote_for("").await, None)
        .await
        .expect("tag");
    let refs = |r: &str| git(&root.join(r), &["for-each-ref", "--format=%(refname)"]);
    assert_eq!(refs("fork.git"), "refs/heads/feat\nrefs/tags/v1");
    assert_eq!(refs("origin.git"), "");
    local
        .push_tag("v1", "origin", None)
        .await
        .expect("tag to origin");
    assert_eq!(refs("origin.git"), "refs/tags/v1");
}

/// A different session can commit, switch branches or retarget the upstream
/// while the preflight dialog is open. The network leg must not follow it.
#[tokio::test]
async fn reviewed_push_refuses_checkout_commit_and_upstream_changes() {
    let (dir, local) = fixture();
    let work = dir.path();
    let bare = work.join("destination.git");
    git(work, &["init", "--bare", "-q", bare.to_str().unwrap()]);
    git(
        work,
        &["remote", "set-url", "upstream", bare.to_str().unwrap()],
    );
    git(
        work,
        &[
            "push",
            "-q",
            "upstream",
            "HEAD:refs/heads/review",
            "HEAD:refs/heads/other",
        ],
    );
    let base = git(work, &["rev-parse", "HEAD"]);
    git(work, &["commit", "--allow-empty", "-qm", "outgoing"]);
    let target = local.push_target().await.unwrap();
    let scan = local
        .push_preflight(&crate::preflight::PushPreflightReq {
            expected_target: Some(target.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(scan.commits_ahead, 1); // the source branch is main, destination is review
    git(work, &["checkout", "-qb", "other"]);
    assert!(matches!(
        local.push_reviewed(None, &target).await,
        Err(Error::Conflict(_))
    ));
    git(work, &["checkout", "-q", "main"]);
    git(work, &["config", "branch.main.merge", "refs/heads/other"]);
    assert!(matches!(
        local.push_reviewed(None, &target).await,
        Err(Error::Conflict(_))
    ));
    git(work, &["config", "branch.main.merge", "refs/heads/review"]);
    git(work, &["commit", "--allow-empty", "-qm", "second commit"]);
    assert!(matches!(
        local.push_reviewed(None, &target).await,
        Err(Error::Conflict(_))
    ));
    for branch in ["review", "other"] {
        assert_eq!(git(&bare, &["rev-parse", branch]), base);
    }
    let fresh = local.push_target().await.unwrap();
    local.push_reviewed(None, &fresh).await.unwrap();
    assert_eq!(git(&bare, &["rev-parse", "review"]), fresh.source_sha);
    assert_eq!(git(&bare, &["rev-parse", "other"]), base);
    assert_eq!(git(work, &["rev-parse", "@{upstream}"]), fresh.source_sha);

    git(work, &["checkout", "-qb", "new-branch"]);
    git(work, &["config", "push.default", "simple"]);
    git(work, &["config", "remote.pushDefault", "upstream"]);
    let new = local.push_target().await.unwrap();
    local.push_reviewed(None, &new).await.unwrap();
    assert_eq!(
        git(work, &["rev-parse", "--abbrev-ref", "@{upstream}"]),
        "upstream/new-branch"
    );
}

#[tokio::test]
async fn first_push_sets_upstream_only_if_the_existing_tracking_tip_matches() {
    let (dir, local) = fixture();
    let work = dir.path();
    git(work, &["checkout", "-qb", "new-branch"]);
    git(work, &["config", "push.default", "simple"]);
    git(work, &["config", "remote.pushDefault", "upstream"]);
    git(work, &["commit", "--allow-empty", "-qm", "outgoing"]);
    let (fresh, _, tracking, publish) = local.push_target_with_url().await.unwrap();
    assert!(publish && fresh.remote_sha.is_none());
    let reference = tracking.as_deref().unwrap();

    // A concurrent fetch of a different tip must not be overwritten.
    git(work, &["update-ref", reference, "main"]);
    local
        .record_reviewed_push(fresh.clone(), tracking.clone(), publish)
        .await;
    assert_eq!(
        git(work, &["rev-parse", reference]),
        git(work, &["rev-parse", "main"])
    );
    assert_eq!(
        git(
            work,
            &[
                "for-each-ref",
                "--format=%(upstream)",
                "refs/heads/new-branch"
            ]
        ),
        ""
    );

    // Git can advance the tracking ref itself on an unambiguous URL push.
    git(work, &["update-ref", reference, "HEAD"]);
    local.record_reviewed_push(fresh, tracking, publish).await;
    assert_eq!(
        git(work, &["rev-parse", "--abbrev-ref", "@{upstream}"]),
        "upstream/new-branch"
    );
}

#[tokio::test]
async fn reviewed_push_accepts_one_stable_ssh_alias_and_binds_effective_url() {
    let (dir, local) = fixture();
    let work = dir.path();
    git(
        work,
        &[
            "remote",
            "set-url",
            "upstream",
            "git@fixture.invalid:team/review.git",
        ],
    );
    git(
        work,
        &[
            "config",
            "url.git@ssh.fixture.invalid:.insteadOf",
            "git@fixture.invalid:",
        ],
    );
    let target = local.push_target().await.unwrap();
    assert_eq!(
        target.destination_hash,
        hex::encode(Sha256::digest(b"git@ssh.fixture.invalid:team/review.git"))
    );
}

#[tokio::test]
async fn reviewed_push_honors_push_alias_and_rejects_changed_destination() {
    let (dir, local) = fixture();
    let work = dir.path();
    let bare = work.join("review.git");
    git(work, &["init", "--bare", "-q", bare.to_str().unwrap()]);
    let before = local.push_target().await.unwrap();
    git(
        work,
        &[
            "config",
            &format!("url.{}/.pushInsteadOf", work.display()),
            "https://example.invalid/",
        ],
    );
    assert!(matches!(
        local.push_reviewed(None, &before).await,
        Err(Error::Conflict(_))
    ));
    assert!(git(&bare, &["for-each-ref"]).is_empty());
    let now = local.push_target().await.unwrap();
    local.push_reviewed(None, &now).await.unwrap();
    assert_eq!(
        git(&bare, &["rev-parse", "refs/heads/review"]),
        now.source_sha
    );
}

#[tokio::test]
async fn new_branch_only_uses_selected_remotes_history_for_preview_and_preflight() {
    let (dir, local) = fixture();
    let work = dir.path();
    git(work, &["config", "push.default", "current"]);
    git(work, &["commit", "--allow-empty", "-qm", "only outgoing"]);
    git(
        work,
        &["update-ref", "refs/remotes/upstream-fork/main", "HEAD"],
    );
    for (expected, name) in [(1, "upstream"), (2, "empty")] {
        if name == "empty" {
            git(work, &["remote", "add", "empty", "https://empty.invalid/"]);
            git(work, &["config", "branch.main.pushRemote", "empty"]);
        }
        let outlook = local.push_outlook().await.unwrap();
        assert_eq!(outlook.target.remote, name);
        assert_eq!(outlook.target.remote_sha, None);
        assert_eq!(outlook.outgoing_total, expected);
        assert_eq!(outlook.outgoing[0].subject, "only outgoing");
        let check = local
            .push_preflight(&crate::preflight::PushPreflightReq {
                expected_target: Some(outlook.target),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(check.commits_ahead, expected);
        assert!(check.ok && !check.incomplete);
    }
}

/// A checkout or a fetch that lands while the destination is being computed
/// must not leave the old answer cached as the current one. The shim makes the
/// change right after the read that the answer already used.
#[tokio::test]
async fn a_change_during_the_read_is_never_served_from_the_cache() {
    use std::os::unix::fs::PermissionsExt;
    for (after, change) in [
        (" get-url ", "checkout -q other"),
        (
            " --verify refs/remotes/upstream/main ",
            "update-ref refs/remotes/upstream/main other",
        ),
    ] {
        let (dir, _) = fixture();
        let work = dir.path();
        git(work, &["config", "push.default", "current"]);
        git(work, &["config", "remote.pushDefault", "upstream"]);
        git(work, &["checkout", "-qb", "other"]);
        git(work, &["commit", "--allow-empty", "-qm", "other work"]);
        git(work, &["checkout", "-q", "main"]);

        let tmp = tempfile::tempdir().unwrap();
        let shim = tmp.path().join("git-shim");
        std::fs::write(
            &shim,
            format!(
                "#!/bin/sh\ngit \"$@\"\ncode=$?\ncase \" $* \" in *'{after}'*) git -C '{}' {change} >/dev/null 2>&1;; esac\nexit $code\n",
                work.display()
            ),
        )
        .unwrap();
        std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();
        let local = LocalGit::new(work).with_git_bin(&shim);

        let during = local.push_target().await.unwrap();
        assert_eq!(during.branch, "main", "{change}");
        assert_eq!(during.remote_sha, None, "{change}");

        let now = local.push_target().await.unwrap();
        if change.starts_with("checkout") {
            assert_eq!(now.branch, "other");
            assert_eq!(now.destination_ref, "refs/heads/other");
        } else {
            assert_eq!(now.remote_sha, Some(git(work, &["rev-parse", "other"])));
        }
    }
}
