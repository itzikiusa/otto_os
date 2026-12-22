use super::*;

fn repo(dir: &Path) {
    std::fs::create_dir_all(dir.join(".git")).unwrap();
    std::fs::create_dir_all(dir.join("src/deep")).unwrap();
}

fn names(found: &Found, root: &Path) -> Vec<String> {
    let mut names: Vec<String> = (found.repos.iter())
        .map(|p| p.strip_prefix(root).unwrap().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn tree() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    (dir, root)
}

#[test]
fn finds_work_trees_to_depth_three_and_skips_the_noise() {
    let (_dir, root) = tree();
    for path in ["a", "org/b", "org/team/c", "org/team/more/too-deep"] {
        repo(&root.join(path));
    }
    // Not searched: inside a repository, hidden, dependencies, build output.
    for path in [
        "a/packages/inner",
        ".hidden/r",
        "node_modules/r",
        "target/r",
        "vendor/r",
        "Library/r",
    ] {
        repo(&root.join(path));
    }
    let found = walk(std::slice::from_ref(&root), BUDGET);
    assert_eq!(names(&found, &root), ["a", "org/b", "org/team/c"]);
    assert!(!found.truncated);
}

#[cfg(unix)]
#[test]
fn a_symlink_is_never_followed_so_a_loop_ends() {
    use std::os::unix::fs::symlink;
    let (_dir, root) = tree();
    let (_away, away) = tree();
    repo(&away.join("outside"));
    repo(&root.join("a"));
    std::fs::create_dir_all(root.join("loop")).unwrap();
    symlink(&root, root.join("loop/back")).unwrap();
    symlink(&away, root.join("away")).unwrap();
    symlink(root.join("a"), root.join("alias")).unwrap();
    let found = walk(std::slice::from_ref(&root), BUDGET);
    assert_eq!(names(&found, &root), ["a"]);
}

#[test]
fn a_folder_under_two_roots_is_listed_once() {
    let (_dir, root) = tree();
    repo(&root.join("org/a"));
    let found = walk(&[root.clone(), root.join("org")], BUDGET);
    assert_eq!(names(&found, &root), ["org/a"]);
}

#[test]
fn a_linked_worktree_of_a_listed_repository_is_left_out() {
    let (_dir, root) = tree();
    repo(&root.join("main"));
    let point = |name: &str, main: &Path| {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let line = format!("gitdir: {}/.git/worktrees/{name}\n", main.display());
        std::fs::write(dir.join(".git"), line).unwrap();
    };
    point("feature", &root.join("main"));
    point("orphan", Path::new("/nowhere/else"));
    let found = walk(std::slice::from_ref(&root), BUDGET);
    assert_eq!(names(&found, &root), ["main", "orphan"]);
}

#[test]
fn protected_folders_are_not_opened() {
    let (_dir, root) = tree();
    repo(&root.join("a"));
    repo(&root.join("state/otto"));
    otto_core::secret_paths::protect_dir_for_tests(&root.join("state"));
    let found = walk(&[root.clone(), root.join("state/otto")], BUDGET);
    assert_eq!(names(&found, &root), ["a"]);
}

#[test]
fn an_exhausted_budget_answers_with_what_it_has() {
    let (_dir, root) = tree();
    for n in 0..20 {
        repo(&root.join(format!("r{n}")));
    }
    let found = walk(std::slice::from_ref(&root), Duration::ZERO);
    assert!(found.truncated);
    assert!(found.repos.len() < 20);
}

/// A home-like folder: 200 repositories among 4,000 other folders. The bound
/// is loose (a busy machine); run with `--nocapture` for the number.
#[tokio::test]
async fn two_hundred_repositories_are_found_well_inside_the_budget() {
    let (_dir, root) = tree();
    for n in 0..200 {
        let repo_dir = root.join(format!("org{}/repo{n}", n % 10));
        repo(&repo_dir);
        for m in 0..10 {
            std::fs::create_dir_all(repo_dir.join(format!("node_modules/p{m}"))).unwrap();
        }
    }
    for n in 0..40 {
        for m in 0..100 {
            std::fs::create_dir_all(root.join(format!("notes{n}/n{m}"))).unwrap();
        }
    }
    let scanner = Scanner::default();
    let at = Instant::now();
    let first = scanner.find(vec![root.clone()]).await;
    let cold = at.elapsed();
    let at = Instant::now();
    let again = scanner.find(vec![root.clone()]).await;
    println!(
        "200 repos + 4,240 folders: {cold:?}, cached {:?}",
        at.elapsed()
    );
    assert_eq!(first.repos.len(), 200);
    assert!(!first.truncated && Arc::ptr_eq(&first, &again));
}
