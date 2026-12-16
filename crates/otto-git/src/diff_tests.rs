//! Real-git tests for the `/diff` surface: summary mode (`--raw --numstat
//! -z`), per-file `path`/`old_path` requests, the caps/budget, three-dot
//! ranges — each checked against what the uncapped full diff says.

use std::path::{Path, PathBuf};

use otto_core::api::{DiffResp, FileChangeStatus, FileDiff};

use crate::local::{DiffOpts, DiffTarget, LocalGit};
use crate::parse::DiffCaps;

fn sh_git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .args(args)
        .output()
        .expect("spawn git");
    assert!(
        out.status.success(),
        "git {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn write(dir: &Path, rel: &str, content: &[u8]) {
    let p = dir.join(rel);
    if let Some(parent) = p.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(p, content).unwrap();
}

fn lines(prefix: &str, n: usize) -> String {
    (0..n).map(|i| format!("{prefix} line {i}\n")).collect()
}

fn init() -> (tempfile::TempDir, PathBuf) {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path().join("repo");
    std::fs::create_dir(&dir).unwrap();
    sh_git(&dir, &["init", "-q", "-b", "main"]);
    sh_git(&dir, &["config", "user.email", "otto@test.local"]);
    sh_git(&dir, &["config", "user.name", "Otto Test"]);
    sh_git(&dir, &["config", "commit.gpgsign", "false"]);
    (tmp, dir)
}

/// A commit exercising every summary edge: a rename with edits whose names
/// carry spaces, unicode and a tab; a binary change; a delete; an add; a
/// symlink → file type change; a plain modification.
fn edge_repo() -> (tempfile::TempDir, PathBuf, String) {
    let (tmp, dir) = init();
    write(&dir, "sp ace/old name.txt", lines("mv", 40).as_bytes());
    write(&dir, "bin.dat", b"\x00\x01\x02base");
    write(&dir, "gone.rs", b"fn gone() {}\n");
    write(&dir, "plain.rs", lines("plain", 10).as_bytes());
    write(&dir, "caf\u{e9}.md", b"one\n");
    std::os::unix::fs::symlink("plain.rs", dir.join("link")).unwrap();
    sh_git(&dir, &["add", "-A"]);
    sh_git(&dir, &["commit", "-q", "-m", "base"]);

    std::fs::remove_file(dir.join("sp ace/old name.txt")).unwrap();
    let mut moved = lines("mv", 40);
    moved.push_str("appended after move\n");
    write(&dir, "n\u{fc}w dir/new\tname.txt", moved.as_bytes());
    write(&dir, "bin.dat", b"\x00\x01\x02changed");
    std::fs::remove_file(dir.join("gone.rs")).unwrap();
    write(&dir, "fresh file.ts", b"a\nb\nc\n");
    let mut plain = lines("plain", 10);
    plain = plain.replacen("plain line 3\n", "PLAIN LINE 3\n", 1);
    write(&dir, "plain.rs", plain.as_bytes());
    write(&dir, "caf\u{e9}.md", b"one\ntwo\n");
    std::fs::remove_file(dir.join("link")).unwrap();
    write(&dir, "link", b"now a file\n");
    sh_git(&dir, &["add", "-A"]);
    sh_git(&dir, &["commit", "-q", "-m", "edges"]);
    let head = sh_git(&dir, &["rev-parse", "HEAD"]);
    (tmp, dir, head)
}

fn by_path<'a>(d: &'a DiffResp, p: &str) -> &'a FileDiff {
    d.files
        .iter()
        .find(|f| f.path == p)
        .unwrap_or_else(|| panic!("{p} missing from {:?}", paths(d)))
}

fn paths(d: &DiffResp) -> Vec<&str> {
    d.files.iter().map(|f| f.path.as_str()).collect()
}

fn summary() -> DiffOpts {
    DiffOpts {
        summary: true,
        ..DiffOpts::default()
    }
}

#[tokio::test]
async fn summary_covers_renames_binary_and_odd_names_without_a_patch() {
    let (_tmp, dir, head) = edge_repo();
    let git = LocalGit::new(&dir);
    let target = DiffTarget::Commit(head.clone());
    let s = git.diff_with(&target, &summary()).await.unwrap();

    assert!(s.files.iter().all(|f| f.hunks.is_empty()));
    assert!(s.files.iter().all(|f| f.hunks_omitted == Some(true)));

    let ren = by_path(&s, "n\u{fc}w dir/new\tname.txt");
    assert_eq!(ren.status, Some(FileChangeStatus::Renamed));
    assert_eq!(ren.old_path.as_deref(), Some("sp ace/old name.txt"));
    assert_eq!((ren.added, ren.deleted), (Some(1), Some(0)));

    let bin = by_path(&s, "bin.dat");
    assert!(bin.is_binary);
    assert_eq!((bin.added, bin.deleted), (None, None));

    let gone = by_path(&s, "gone.rs");
    assert_eq!(gone.status, Some(FileChangeStatus::Deleted));
    assert_eq!((gone.added, gone.deleted), (Some(0), Some(1)));

    let fresh = by_path(&s, "fresh file.ts");
    assert_eq!(fresh.status, Some(FileChangeStatus::Added));
    assert_eq!(fresh.added, Some(3));
    assert_eq!(fresh.language.as_deref(), Some("typescript"));

    assert_eq!(
        by_path(&s, "link").status,
        Some(FileChangeStatus::Typechange)
    );
    let cafe = by_path(&s, "caf\u{e9}.md");
    assert_eq!(
        (cafe.status, cafe.added),
        (Some(FileChangeStatus::Modified), Some(1))
    );

    // Counts agree with the full parsed patch, file by file (the full diff
    // splits a type change into delete + add, so compare the rest).
    let full = git.diff(target, None).await.unwrap();
    for f in full.files.iter().filter(|f| f.path != "link") {
        let sf = by_path(&s, &f.path);
        assert_eq!((sf.added, sf.deleted), (f.added, f.deleted), "{}", f.path);
        assert_eq!(sf.status, f.status, "{}", f.path);
        assert_eq!(sf.old_path, f.old_path, "{}", f.path);
    }
    assert_eq!(s.total_added, Some(1 + 3 + 1 + 1 + 1));
    assert_eq!(s.total_added, full.total_added);
    assert_eq!(s.total_deleted, full.total_deleted);
}

#[tokio::test]
async fn per_file_request_with_old_path_keeps_the_rename_pairing() {
    let (_tmp, dir, head) = edge_repo();
    let git = LocalGit::new(&dir);
    let target = DiffTarget::Commit(head);
    let new = "n\u{fc}w dir/new\tname.txt";

    // The new path alone: git sees only an add.
    let alone = git
        .diff_with(
            &target,
            &DiffOpts {
                path: Some(new.into()),
                ..DiffOpts::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(alone.files.len(), 1);
    assert_eq!(alone.files[0].status, Some(FileChangeStatus::Added));

    // With old_path: one renamed file with just the edit, and the same bytes
    // (fingerprint) the whole-commit diff shows for it.
    let one = git
        .diff_with(
            &target,
            &DiffOpts {
                path: Some(new.into()),
                old_path: Some("sp ace/old name.txt".into()),
                caps: Some(DiffCaps::DEFAULT),
                ..DiffOpts::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(one.files.len(), 1, "{:?}", paths(&one));
    let f = &one.files[0];
    assert_eq!(f.status, Some(FileChangeStatus::Renamed));
    assert_eq!(f.old_path.as_deref(), Some("sp ace/old name.txt"));
    assert_eq!((f.added, f.deleted), (Some(1), Some(0)));
    let whole = git.diff(target, None).await.unwrap();
    assert_eq!(by_path(&whole, new).fingerprint, f.fingerprint);
}

#[tokio::test]
async fn caps_mark_big_files_and_spend_the_response_budget_in_order() {
    let (_tmp, dir) = init();
    write(&dir, "seed", b"x\n");
    sh_git(&dir, &["add", "-A"]);
    sh_git(&dir, &["commit", "-q", "-m", "seed"]);
    // git orders files by path: a_big (over the per-file cap), then five
    // 4,500-line files (the 5th crosses 20k), then a tiny one after it.
    write(&dir, "a_big.txt", lines("big", 6_000).as_bytes());
    for i in 1..=5 {
        write(&dir, &format!("b{i}.txt"), lines("mid", 4_500).as_bytes());
    }
    write(&dir, "c_tiny.txt", b"tiny\n");
    sh_git(&dir, &["add", "-A"]);
    sh_git(&dir, &["commit", "-q", "-m", "big"]);
    let git = LocalGit::new(&dir);
    let target = DiffTarget::Commit("HEAD".into());
    let capped = git
        .diff_with(
            &target,
            &DiffOpts {
                caps: Some(DiffCaps::DEFAULT),
                ..DiffOpts::default()
            },
        )
        .await
        .unwrap();
    let full = git.diff(target.clone(), None).await.unwrap();

    let big = by_path(&capped, "a_big.txt");
    assert_eq!(big.too_large, Some(true));
    assert_eq!(big.hunks_omitted, Some(true));
    assert!(big.hunks.is_empty());
    assert_eq!(big.added, Some(6_000), "counts survive the cap");
    for i in 1..=4 {
        let f = by_path(&capped, &format!("b{i}.txt"));
        assert_eq!(f.hunks[0].lines.len(), 4_500);
        assert_eq!(f.too_large, None);
    }
    for p in ["b5.txt", "c_tiny.txt"] {
        let f = by_path(&capped, p);
        assert_eq!(f.hunks_omitted, Some(true), "{p}");
        assert_eq!(f.too_large, None, "{p}");
        assert!(f.hunks.is_empty(), "{p}");
    }
    assert_eq!(capped.truncated, Some(true));
    assert_eq!(full.truncated, None, "internal callers stay uncapped");
    assert_eq!(capped.total_added, full.total_added);
    // Fingerprints hash git's bytes whatever the caps kept.
    for f in &full.files {
        assert_eq!(by_path(&capped, &f.path).fingerprint, f.fingerprint);
    }
    // The post-hoc (provider) path reaches the same verdicts.
    let view = crate::parse::capped_view(&full, |_| true, Some(&DiffCaps::DEFAULT), false);
    for f in &capped.files {
        let v = by_path(&view, &f.path);
        assert_eq!(
            (v.too_large, v.hunks_omitted, v.hunks.len()),
            (f.too_large, f.hunks_omitted, f.hunks.len()),
            "{}",
            f.path
        );
    }
    assert_eq!(view.truncated, Some(true));

    // `full` on one file lifts the per-file cap.
    let one = git
        .diff_with(
            &target,
            &DiffOpts {
                path: Some("a_big.txt".into()),
                caps: Some(DiffCaps::FULL_FILE),
                ..DiffOpts::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(one.files[0].too_large, None);
    assert_eq!(one.files[0].hunks[0].lines.len(), 6_000);
}

#[tokio::test]
async fn three_dot_range_diffs_against_the_merge_base() {
    let (_tmp, dir) = init();
    write(&dir, "shared.txt", b"base\n");
    sh_git(&dir, &["add", "-A"]);
    sh_git(&dir, &["commit", "-q", "-m", "base"]);
    sh_git(&dir, &["checkout", "-q", "-b", "feature"]);
    write(&dir, "feature.txt", b"mine\n");
    sh_git(&dir, &["add", "-A"]);
    sh_git(&dir, &["commit", "-q", "-m", "feature"]);
    sh_git(&dir, &["checkout", "-q", "main"]);
    write(&dir, "main-only.txt", b"theirs\n");
    sh_git(&dir, &["add", "-A"]);
    sh_git(&dir, &["commit", "-q", "-m", "main moves on"]);
    let git = LocalGit::new(&dir);

    let three = DiffTarget::parse("range:main...feature").unwrap();
    assert_eq!(
        three,
        DiffTarget::MergeBase("main".into(), "feature".into())
    );
    let d = git.diff_with(&three, &DiffOpts::default()).await.unwrap();
    assert_eq!(paths(&d), vec!["feature.txt"]);
    let s = git.diff_with(&three, &summary()).await.unwrap();
    assert_eq!(paths(&s), vec!["feature.txt"]);

    // Two dots keep their tree-vs-tree meaning for existing callers: the
    // base's own newer file shows up (as deleted from feature's view).
    let two = DiffTarget::parse("range:main..feature").unwrap();
    assert_eq!(two, DiffTarget::Range("main".into(), "feature".into()));
    let d2 = git.diff_with(&two, &summary()).await.unwrap();
    let mut p2 = paths(&d2);
    p2.sort();
    assert_eq!(p2, vec!["feature.txt", "main-only.txt"]);
    assert!(DiffTarget::parse("range:...feature").is_err());
    assert!(DiffTarget::parse("range:main...").is_err());
    assert!(DiffTarget::parse("range:--x...feature").is_err());
}

#[tokio::test]
async fn working_summary_counts_tracked_and_untracked_files() {
    let (_tmp, dir) = init();
    write(&dir, "t.txt", b"one\n");
    sh_git(&dir, &["add", "-A"]);
    sh_git(&dir, &["commit", "-q", "-m", "base"]);
    write(&dir, "t.txt", b"one\ntwo\n");
    write(&dir, "new dir/untracked.txt", b"a\nb\nno-newline");
    write(&dir, "blob.bin", b"\x00\x01binary");
    let git = LocalGit::new(&dir);
    let s = git
        .diff_with(&DiffTarget::Working, &summary())
        .await
        .unwrap();
    assert_eq!(by_path(&s, "t.txt").added, Some(1));
    let u = by_path(&s, "new dir/untracked.txt");
    assert_eq!(
        (u.status, u.added, u.deleted),
        (Some(FileChangeStatus::Added), Some(3), Some(0))
    );
    let b = by_path(&s, "blob.bin");
    assert!(b.is_binary);
    assert_eq!(b.added, None);
    // Same counts the full Working diff renders.
    let full = git.diff(DiffTarget::Working, None).await.unwrap();
    for f in &full.files {
        assert_eq!(by_path(&s, &f.path).added, f.added, "{}", f.path);
    }
    // Scoped to one untracked path.
    let one = git
        .diff_with(
            &DiffTarget::Working,
            &DiffOpts {
                path: Some("new dir/untracked.txt".into()),
                summary: true,
                ..DiffOpts::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(paths(&one), vec!["new dir/untracked.txt"]);
}

#[tokio::test]
async fn worktree_and_staged_diffs_are_unchanged_for_normal_files() {
    let (_tmp, dir) = init();
    write(&dir, "w.txt", lines("w", 30).as_bytes());
    sh_git(&dir, &["add", "-A"]);
    sh_git(&dir, &["commit", "-q", "-m", "base"]);
    write(&dir, "w.txt", lines("W", 30).as_bytes());
    let git = LocalGit::new(&dir);
    let opts = DiffOpts {
        path: Some("w.txt".into()),
        caps: Some(DiffCaps::DEFAULT),
        ..DiffOpts::default()
    };
    let capped = git.diff_with(&DiffTarget::Worktree, &opts).await.unwrap();
    let plain = git.diff(DiffTarget::Worktree, Some("w.txt")).await.unwrap();
    let f = &capped.files[0];
    assert_eq!(f.hunks_omitted, None);
    assert_eq!(f.hunks.len(), plain.files[0].hunks.len());
    assert_eq!(f.fingerprint, plain.files[0].fingerprint);
    // …and the fingerprint is what a hunk op re-derives from its own diff.
    let raw = git.diff_raw(DiffTarget::Worktree, "w.txt").await.unwrap();
    use sha2::{Digest, Sha256};
    assert_eq!(f.fingerprint, hex::encode(Sha256::digest(&raw)));
    assert_eq!(f.status, Some(FileChangeStatus::Modified));
}

#[tokio::test]
async fn resolve_commit_returns_full_ids() {
    let (_tmp, dir, head) = edge_repo();
    let git = LocalGit::new(&dir);
    assert_eq!(git.resolve_commit("HEAD").await.unwrap(), head);
    assert_eq!(git.resolve_commit("main").await.unwrap(), head);
    assert_eq!(
        git.resolve_commit(&head.to_uppercase()).await.unwrap(),
        head
    );
    assert!(git.resolve_commit("no-such-branch").await.is_err());
    assert!(git.resolve_commit("--output=/tmp/x").await.is_err());
}

/// The four numbers a proof pack derives (`files_changed`, `additions`,
/// `deletions`, the path list behind `risky_files`) come from the summary
/// alone now — and must equal what the full parsed diff used to give, for
/// both of `assemble_diff`'s targets (a `base..HEAD` range and Working).
#[tokio::test]
async fn proof_counts_from_the_summary_equal_the_full_parse() {
    let (_tmp, dir, _head) = edge_repo();
    // Uncommitted work on top, so Working has tracked + untracked + binary.
    write(&dir, "plain.rs", lines("plain", 12).as_bytes());
    write(&dir, "untracked dir/u.txt", b"x\ny\n");
    write(&dir, "blob2.bin", b"\x00\x02bin");
    let git = LocalGit::new(&dir);
    // Paths deduped: the full patch emits a type change (symlink → file) as
    // TWO same-path entries (delete + add) — the UI already merges them
    // (`diff-load.ts` `fileFor`) — while `--raw` reports it once. So a
    // typechange now counts as one changed file, which is the right number;
    // the line totals are identical.
    let counts = |d: &DiffResp| {
        let mut p: Vec<String> = d.files.iter().map(|f| f.path.clone()).collect();
        p.sort();
        p.dedup();
        let add: u32 = d.files.iter().filter_map(|f| f.added).sum();
        let del: u32 = d.files.iter().filter_map(|f| f.deleted).sum();
        (p.len(), add, del, p)
    };
    for target in [
        DiffTarget::Range("HEAD~1".into(), "HEAD".into()),
        DiffTarget::Working,
    ] {
        let s = git.diff_with(&target, &summary()).await.unwrap();
        let full = git.diff_with(&target, &DiffOpts::default()).await.unwrap();
        assert_eq!(counts(&s), counts(&full), "{target:?}");
        assert_eq!(
            s.files.len(),
            counts(&s).0,
            "the summary never repeats a path"
        );
        assert!(!s.files.is_empty());
    }
}

/// The proof text read is killed at its byte budget instead of buffering
/// the whole patch, and says so; under the budget it is the whole diff.
#[tokio::test]
async fn diff_text_capped_stops_at_the_budget() {
    let (_tmp, dir) = init();
    write(&dir, "big.txt", lines("base", 10).as_bytes());
    sh_git(&dir, &["add", "-A"]);
    sh_git(&dir, &["commit", "-q", "-m", "base"]);
    write(&dir, "big.txt", lines("changed", 20_000).as_bytes());
    let git = LocalGit::new(&dir);
    let (whole, cut) = git.diff_text_capped(None, 64 * 1024 * 1024).await.unwrap();
    assert!(!cut);
    assert_eq!(whole, git.working_diff_text().await.unwrap());
    let (head, cut) = git.diff_text_capped(None, 4096).await.unwrap();
    assert!(cut);
    assert_eq!(head.len(), 4096);
    assert!(whole.starts_with(&head));
    let (_, cut) = git.diff_text_capped(Some("HEAD"), 4096).await.unwrap();
    assert!(cut);
    assert!(git.diff_text_capped(Some("--x"), 10).await.is_err());
}

/// Past the `-l1000` rename limit git skips rename detection and says so on
/// stderr; the response carries `renames_incomplete` (summary and full) so
/// a delete + add pair isn't mistaken for the whole story. Under the limit
/// the flag is absent.
#[tokio::test]
async fn renames_incomplete_is_set_past_the_rename_limit() {
    let (_tmp, dir) = init();
    let n = 1_001;
    for i in 0..n {
        write(
            &dir,
            &format!("old/{i}.txt"),
            format!("old body {i}\n").as_bytes(),
        );
    }
    sh_git(&dir, &["add", "-A"]);
    sh_git(&dir, &["commit", "-q", "-m", "base"]);
    std::fs::remove_dir_all(dir.join("old")).unwrap();
    for i in 0..n {
        write(
            &dir,
            &format!("new/{i}.txt"),
            format!("new text {i}\n").as_bytes(),
        );
    }
    sh_git(&dir, &["add", "-A"]);
    sh_git(&dir, &["commit", "-q", "-m", "moved"]);
    let head = sh_git(&dir, &["rev-parse", "HEAD"]);
    let git = LocalGit::new(&dir);
    let target = DiffTarget::Commit(head);
    let s = git.diff_with(&target, &summary()).await.unwrap();
    assert_eq!(s.renames_incomplete, Some(true));
    assert_eq!(s.files.len(), 2 * n);
    let full = git.diff_with(&target, &DiffOpts::default()).await.unwrap();
    assert_eq!(full.renames_incomplete, Some(true));

    // A small rename stays paired and unflagged.
    let (_t2, d2, h2) = edge_repo();
    let small = LocalGit::new(&d2)
        .diff_with(&DiffTarget::Commit(h2), &summary())
        .await
        .unwrap();
    assert_eq!(small.renames_incomplete, None);
}

/// A user's `diff.submodule=log` must not replace a gitlink's `diff --git`
/// block with `Submodule sub a..b:` lines folded into the PREVIOUS file.
#[tokio::test]
async fn submodule_change_stays_its_own_file_under_diff_submodule_log() {
    let (tmp, dir) = init();
    let sub = tmp.path().join("subsrc");
    std::fs::create_dir(&sub).unwrap();
    sh_git(&sub, &["init", "-q", "-b", "main"]);
    sh_git(&sub, &["config", "user.email", "otto@test.local"]);
    sh_git(&sub, &["config", "user.name", "Otto Test"]);
    write(&sub, "s.txt", b"one\n");
    sh_git(&sub, &["add", "-A"]);
    sh_git(&sub, &["commit", "-q", "-m", "s1"]);
    write(&dir, "a.txt", b"a\n");
    sh_git(
        &dir,
        &[
            "-c",
            "protocol.file.allow=always",
            "submodule",
            "add",
            "-q",
            sub.to_str().unwrap(),
            "sub",
        ],
    );
    sh_git(&dir, &["add", "-A"]);
    sh_git(&dir, &["commit", "-q", "-m", "base"]);
    // Move the submodule and edit a.txt (a.txt sorts BEFORE sub).
    let inner = dir.join("sub");
    sh_git(&inner, &["config", "user.email", "otto@test.local"]);
    sh_git(&inner, &["config", "user.name", "Otto Test"]);
    write(&inner, "s.txt", b"two\n");
    sh_git(&inner, &["commit", "-q", "-am", "s2"]);
    write(&dir, "a.txt", b"a\nb\n");
    sh_git(&dir, &["config", "diff.submodule", "log"]);

    let git = LocalGit::new(&dir);
    let d = git
        .diff_with(&DiffTarget::Worktree, &DiffOpts::default())
        .await
        .unwrap();
    let paths: Vec<&str> = d.files.iter().map(|f| f.path.as_str()).collect();
    assert!(paths.contains(&"sub"), "gitlink is its own file: {paths:?}");
    let a = d.files.iter().find(|f| f.path == "a.txt").unwrap();
    assert!(
        a.hunks
            .iter()
            .flat_map(|h| h.lines.iter())
            .all(|l| !l.content.contains("Submodule")),
        "no submodule summary folded into a.txt"
    );
}

/// The aggregate display budget must constrain raw patch collection, not just
/// discard content after every untracked git child has already been buffered.
#[tokio::test]
async fn working_diff_stops_untracked_patch_spawns_after_aggregate_budget() {
    let (tmp, dir) = init();
    write(&dir, "tracked.txt", b"baseline\n");
    sh_git(&dir, &["add", "tracked.txt"]);
    sh_git(&dir, &["commit", "-q", "-m", "base"]);
    const FILES: usize = 32;
    let content = format!("{}\n", "x".repeat(16 * 1024));
    for n in 0..FILES {
        write(&dir, &format!("untracked-{n:02}.txt"), content.as_bytes());
    }
    let log = tmp.path().join("diff-spawns.log");
    let shim = tmp.path().join("git-count.sh");
    // Temp paths originate from tempfile, never from a repository filename.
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
    let git = LocalGit::new(&dir).with_git_bin(&shim);
    let response = git
        .diff_with(
            &DiffTarget::Working,
            &DiffOpts {
                caps: Some(DiffCaps {
                    file_lines: usize::MAX,
                    file_bytes: usize::MAX,
                    total_lines: usize::MAX,
                    total_bytes: 4096,
                }),
                ..DiffOpts::default()
            },
        )
        .await
        .unwrap();
    let calls = std::fs::read_to_string(&log).unwrap();
    let patches = calls
        .lines()
        .filter(|line| line.contains("--no-index"))
        .count();
    assert!(patches <= 16, "4 KiB aggregate response must stop patch work early (allow bounded in-flight read-ahead); launched {patches}/{FILES}");
    assert_eq!(
        response.files.len(),
        FILES,
        "omitted patch bodies must retain every file's metadata"
    );
    assert_eq!(response.truncated, Some(true));
    for file in &response.files {
        assert_eq!(file.status, Some(FileChangeStatus::Added));
        assert_eq!(file.added, Some(1));
        assert!(file.hunks.is_empty());
        assert_eq!(file.hunks_omitted, Some(true));
    }
    // Neither summary nor ordinary internal/per-file consumers may silently
    // mistake a capped result for a complete patch.
    let full = git
        .diff(DiffTarget::Working, Some("untracked-31.txt"))
        .await
        .unwrap();
    assert_eq!(full.files.len(), 1);
    assert_eq!(full.truncated, None);
    assert!(!full.files[0].hunks.is_empty());
    let summary = git
        .diff_with(
            &DiffTarget::Working,
            &DiffOpts {
                summary: true,
                ..DiffOpts::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(summary.files.len(), FILES);
}

#[tokio::test]
async fn working_diff_streaming_budget_is_shared_by_tracked_and_untracked_files() {
    let (_tmp, dir) = init();
    write(&dir, "tracked.txt", b"old\n");
    sh_git(&dir, &["add", "tracked.txt"]);
    sh_git(&dir, &["commit", "-q", "-m", "base"]);
    write(&dir, "tracked.txt", b"new\n");
    write(&dir, "untracked.txt", b"extra\n");
    let git = LocalGit::new(&dir);
    let response = git
        .diff_with(
            &DiffTarget::Working,
            &DiffOpts {
                caps: Some(DiffCaps {
                    file_lines: 100,
                    file_bytes: 100,
                    total_lines: 100,
                    total_bytes: 10,
                }),
                ..DiffOpts::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(response.files.len(), 2);
    assert!(!response.files[0].hunks.is_empty());
    assert_eq!(response.files[1].hunks_omitted, Some(true));
    assert_eq!(response.files[1].added, Some(1));
    assert_eq!(response.truncated, Some(true));
    let complete = git.diff(DiffTarget::Working, None).await.unwrap();
    assert_eq!(complete.truncated, None);
    assert!(complete.files.iter().all(|f| !f.hunks.is_empty()));
}

#[tokio::test]
async fn working_diff_streaming_large_file_keeps_later_small_file_and_exact_counts() {
    let (_tmp, dir) = init();
    write(&dir, "baseline", b"base\n");
    sh_git(&dir, &["add", "baseline"]);
    sh_git(&dir, &["commit", "-q", "-m", "base"]);
    write(
        &dir,
        "a-large.txt",
        format!("{}\n", "x".repeat(256 * 1024)).as_bytes(),
    );
    write(&dir, "z-small.txt", b"small\n");
    let git = LocalGit::new(&dir);
    let response = git
        .diff_with(
            &DiffTarget::Working,
            &DiffOpts {
                caps: Some(DiffCaps {
                    file_lines: 100,
                    file_bytes: 1024,
                    total_lines: 100,
                    total_bytes: 4096,
                }),
                ..DiffOpts::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(response.files.len(), 2);
    assert_eq!(response.files[0].too_large, Some(true));
    assert!(response.files[0].hunks.is_empty());
    assert_eq!(response.files[0].added, Some(1));
    assert!(
        !response.files[1].hunks.is_empty(),
        "per-file safety ceiling must not consume the remaining response budget"
    );
    assert_eq!(response.truncated, None);
}

#[tokio::test]
async fn working_diff_many_cut_files_stop_aggregate_raw_work() {
    let (tmp, dir) = init();
    write(&dir, "baseline", b"base\n");
    sh_git(&dir, &["add", "baseline"]);
    sh_git(&dir, &["commit", "-q", "-m", "base"]);
    const FILES: usize = 32;
    let content = format!("{}\n", "x".repeat(256 * 1024));
    for n in 0..FILES {
        write(&dir, &format!("cut-{n:02}.txt"), content.as_bytes());
    }
    let log = tmp.path().join("cut-spawns.log");
    let shim = tmp.path().join("git-count-cuts.sh");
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
    let response = LocalGit::new(&dir)
        .with_git_bin(&shim)
        .diff_with(
            &DiffTarget::Working,
            &DiffOpts {
                caps: Some(DiffCaps {
                    file_lines: 100,
                    file_bytes: 1024,
                    total_lines: 100,
                    total_bytes: 4096,
                }),
                ..DiffOpts::default()
            },
        )
        .await
        .unwrap();
    let calls = std::fs::read_to_string(&log).unwrap();
    let patches = calls
        .lines()
        .filter(|line| line.contains("--no-index"))
        .count();
    assert!(patches <= 16, "discarded oversized bodies still consume aggregate collection work; launched {patches}/{FILES}");
    assert_eq!(response.files.len(), FILES);
    assert_eq!(
        response.truncated,
        Some(true),
        "raw-work exhaustion must be explicit"
    );
    for file in &response.files {
        assert!(file.hunks.is_empty());
        assert_eq!(file.hunks_omitted, Some(true));
        assert_eq!(file.added, Some(1));
        assert_eq!(file.status, Some(FileChangeStatus::Added));
    }
}

#[tokio::test]
async fn working_diff_small_total_bounds_child_capture_with_unlimited_file_cap() {
    let (tmp, dir) = init();
    write(&dir, "baseline", b"base\n");
    sh_git(&dir, &["add", "baseline"]);
    sh_git(&dir, &["commit", "-q", "-m", "base"]);
    write(
        &dir,
        "large.txt",
        format!("{}\n", "x".repeat(2 * 1024 * 1024)).as_bytes(),
    );
    let completed = tmp.path().join("patch-completed.log");
    let shim = tmp.path().join("git-observe-capture.sh");
    // A completed marker proves the parent drained the entire multi-MiB patch.
    // Under a 4KiB aggregate allowance the LocalRead collector must terminate
    // this process group at its bounded capture ceiling before that marker.
    std::fs::write(&shim, format!(
        "#!/bin/sh\ncase \" $* \" in\n*\" --no-index \"*)\n git \"$@\"\n result=$?\n printf 'completed\\n' >> '{}'\n exit \"$result\"\n ;;\nesac\nexec git \"$@\"\n", completed.display()
    )).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();
    let response = LocalGit::new(&dir)
        .with_git_bin(&shim)
        .diff_with(
            &DiffTarget::Working,
            &DiffOpts {
                caps: Some(DiffCaps {
                    file_lines: usize::MAX,
                    file_bytes: usize::MAX,
                    total_lines: usize::MAX,
                    total_bytes: 4096,
                }),
                ..DiffOpts::default()
            },
        )
        .await
        .unwrap();
    assert!(!completed.exists(), "small total allowance must cap collection itself, not parse after fully draining the child");
    assert_eq!(response.files.len(), 1);
    assert!(response.files[0].hunks.is_empty());
    assert_eq!(response.files[0].hunks_omitted, Some(true));
    assert_eq!(response.files[0].added, Some(1));
    assert_eq!(response.truncated, Some(true));
    // The same complete internal request still returns all content.
    let full = LocalGit::new(&dir)
        .diff(DiffTarget::Working, Some("large.txt"))
        .await
        .unwrap();
    assert_eq!(full.truncated, None);
    assert!(full.files[0]
        .hunks
        .iter()
        .flat_map(|h| &h.lines)
        .any(|line| line.content.len() == 2 * 1024 * 1024));
}

/// The PR diff's local `-w` fallback: whitespace-only edits leave the patch
/// and the summary counts, real edits stay; `has_commits` says whether the
/// clone holds a PR's commits (an unknown or non-hex name is "absent").
#[tokio::test]
async fn ignore_whitespace_drops_whitespace_only_changes() {
    let (_tmp, dir) = init();
    write(&dir, "ws.rs", b"fn a() {\n    x();\n}\n");
    write(&dir, "real.rs", b"one\n");
    sh_git(&dir, &["add", "-A"]);
    sh_git(&dir, &["commit", "-q", "-m", "base"]);
    let base = sh_git(&dir, &["rev-parse", "HEAD"]);
    write(&dir, "ws.rs", b"fn a() {\n\tx();  \n}\n");
    write(&dir, "real.rs", b"two\n");
    sh_git(&dir, &["add", "-A"]);
    sh_git(&dir, &["commit", "-q", "-m", "edit"]);
    let head = sh_git(&dir, &["rev-parse", "HEAD"]);
    let git = LocalGit::new(&dir);
    assert!(git.has_commits(&[base.as_str(), head.as_str()]).await);
    let unknown = "0".repeat(40);
    assert!(!git.has_commits(&[base.as_str(), unknown.as_str()]).await);
    assert!(!git.has_commits(&["HEAD"]).await, "only hex object names");

    let target = DiffTarget::MergeBase(base.clone(), head.clone());
    let ws = |summary: bool| DiffOpts {
        summary,
        ignore_whitespace: true,
        ..DiffOpts::default()
    };
    let plain = git.diff_with(&target, &DiffOpts::default()).await.unwrap();
    assert!(!by_path(&plain, "ws.rs").hunks.is_empty());
    let ignored = git.diff_with(&target, &ws(false)).await.unwrap();
    assert!(
        ignored
            .files
            .iter()
            .filter(|f| f.path == "ws.rs")
            .all(|f| f.hunks.is_empty()),
        "{:?}",
        paths(&ignored)
    );
    assert!(!by_path(&ignored, "real.rs").hunks.is_empty());
    let summary = git.diff_with(&target, &ws(true)).await.unwrap();
    let counts = |p: &str| {
        summary
            .files
            .iter()
            .find(|f| f.path == p)
            .map(|f| (f.added.unwrap_or(0), f.deleted.unwrap_or(0)))
    };
    assert_eq!(counts("real.rs"), Some((1, 1)));
    assert!(matches!(counts("ws.rs"), None | Some((0, 0))));
}

#[tokio::test]
async fn display_overflow_discards_all_partial_fingerprints_and_counts_the_tail() {
    let (_tmp, dir) = init();
    sh_git(&dir, &["commit", "--allow-empty", "-qm", "base"]);
    write(&dir, "a.txt", b"first\n");
    write(&dir, "generated.txt", lines("generated", 200).as_bytes());
    write(&dir, "z.txt", b"last\n");
    sh_git(&dir, &["add", "-A"]);
    let git = LocalGit::new(dir);
    let target = DiffTarget::Staged;
    let opts = DiffOpts {
        caps: Some(DiffCaps::DEFAULT),
        ..Default::default()
    };
    let preview = git
        .diff_with_output_limit(&target, &opts, 512)
        .await
        .unwrap();
    assert_eq!(preview.truncated, Some(true));
    assert_eq!(preview.total_added, Some(202));
    assert_eq!(preview.files.len(), 3);
    for f in &preview.files {
        assert!(f.hunks.is_empty() && f.fingerprint.is_empty());
        assert_eq!(f.hunks_omitted, Some(true));
        assert_ne!(f.too_large, Some(true));
    }

    let scoped = DiffOpts {
        path: Some("generated.txt".into()),
        caps: Some(DiffCaps::FULL_FILE),
        ..Default::default()
    };
    let preview = git
        .diff_with_output_limit(&target, &scoped, 512)
        .await
        .unwrap();
    assert_eq!(preview.truncated, Some(true));
    assert_eq!(preview.files.len(), 1);
    let f = by_path(&preview, "generated.txt");
    assert_eq!(f.added, Some(200));
    assert_eq!(f.too_large, Some(true));
    assert!(f.hunks.is_empty() && f.fingerprint.is_empty());

    // The fallback is display-only. The same bytes still hash identically
    // for a normally rendered file and the internal complete diff.
    let internal = git
        .diff_with_output_limit(&target, &DiffOpts::default(), 512)
        .await
        .unwrap();
    let small = DiffOpts {
        path: Some("z.txt".into()),
        ..opts
    };
    let full = git
        .diff_with_output_limit(&target, &small, 512)
        .await
        .unwrap();
    assert_ne!(full.truncated, Some(true));
    assert_eq!(full.files[0].fingerprint.len(), 64);
    assert_eq!(
        full.files[0].fingerprint,
        by_path(&internal, "z.txt").fingerprint
    );
    assert!(!full.files[0].hunks.is_empty());
    assert!(!by_path(&internal, "generated.txt").hunks.is_empty());
}

#[tokio::test]
async fn display_overflow_preserves_unborn_working_summary_and_real_errors() {
    let (_tmp, dir) = init();
    write(&dir, "a.txt", b"staged\n");
    sh_git(&dir, &["add", "a.txt"]);
    write(&dir, "a.txt", lines("worktree", 300).as_bytes());
    write(&dir, "untracked.txt", b"new\n");
    let git = LocalGit::new(dir);
    let opts = DiffOpts {
        caps: Some(DiffCaps::DEFAULT),
        ..Default::default()
    };
    let resp = git
        .diff_with_output_limit(&DiffTarget::Working, &opts, 300)
        .await
        .unwrap();
    assert_eq!(resp.truncated, Some(true));
    assert_eq!(by_path(&resp, "untracked.txt").added, Some(1));
    // Staged then edited before the first commit: one net addition, not
    // the staged copy plus a second patch replacing it.
    let full = git.diff(DiffTarget::Working, None).await.unwrap();
    for diff in [&resp, &full] {
        assert_eq!(diff.files.len(), 2);
        assert_eq!(by_path(diff, "a.txt").added, Some(300));
        assert_eq!(diff.total_added, Some(301));
        assert_eq!(diff.total_deleted, Some(0));
    }
    assert!(resp
        .files
        .iter()
        .all(|f| f.fingerprint.is_empty() && f.hunks.is_empty() && f.hunks_omitted == Some(true)));
    let err = git
        .diff_with_output_limit(&DiffTarget::Commit("nonexistent".into()), &opts, 512)
        .await;
    assert!(err.is_err());
}
