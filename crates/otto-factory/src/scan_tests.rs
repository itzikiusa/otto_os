use super::*;

/// Search `roots` as folders Otto knows, with no home folder.
fn of(roots: &[&Path]) -> Search {
    Search {
        roots: roots.iter().map(|r| r.to_path_buf()).collect(),
        ..Search::default()
    }
}

fn look(search: &Search) -> Found {
    walk(search, BUDGET, &mut |_| {})
}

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
fn finds_work_trees_to_depth_five_and_skips_the_noise() {
    let (_dir, root) = tree();
    for path in [
        "a",
        "org/b",
        "org/team/c",
        "org/team/x/y/d",
        "org/team/x/y/z/too-deep",
    ] {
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
    let found = look(&of(&[&root]));
    assert_eq!(
        names(&found, &root),
        ["a", "org/b", "org/team/c", "org/team/x/y/d"]
    );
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
    let found = look(&of(&[&root]));
    assert_eq!(names(&found, &root), ["a"]);
}

#[test]
fn a_folder_under_two_roots_is_listed_once() {
    let (_dir, root) = tree();
    repo(&root.join("org/a"));
    let found = look(&of(&[&root, &root.join("org")]));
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
    let found = look(&of(&[&root]));
    assert_eq!(names(&found, &root), ["main", "orphan"]);
}

#[test]
fn protected_folders_are_not_opened() {
    let (_dir, root) = tree();
    repo(&root.join("a"));
    repo(&root.join("state/otto"));
    otto_core::secret_paths::protect_dir_for_tests(&root.join("state"));
    let found = look(&of(&[&root, &root.join("state/otto")]));
    assert_eq!(names(&found, &root), ["a"]);
}

#[test]
fn an_exhausted_budget_answers_with_what_it_has() {
    let (_dir, root) = tree();
    for n in 0..20 {
        repo(&root.join(format!("r{n}")));
    }
    let found = walk(&of(&[&root]), Duration::ZERO, &mut |_| {});
    assert!(found.truncated);
    assert!(found.repos.len() < 20);
}

/// The home folder is searched, except what macOS guards, unless named.
#[test]
fn guarded_folders_of_the_home_folder_wait_for_the_settings() {
    let (_dir, home) = tree();
    for path in [
        "solo",
        "Documents/paper",
        "Desktop/x/y",
        "Library/r",
        "iCloud Drive (Archive)/r",
        "work/.claude/worktrees/w",
        "runs/wt/r",
    ] {
        repo(&home.join(path));
    }
    let mut search = Search {
        home: Some(home.clone()),
        skip: vec![home.join("runs/wt")],
        ..of(&[
            &home,
            &home.join("Documents"),
            &home.join("work/.claude/worktrees"),
        ])
    };
    let found = look(&search);
    assert_eq!(names(&found, &home), ["solo"]);
    assert_eq!(found.roots, std::slice::from_ref(&home));
    let left: Vec<_> = ["Desktop", "Documents", "iCloud Drive (Archive)"]
        .map(|n| home.join(n))
        .into();
    assert_eq!(found.guarded, left);
    search.named = vec![home.join("Documents")];
    let found = look(&search);
    assert_eq!(names(&found, &home), ["Documents/paper", "solo"]);
    assert!(!found.guarded.contains(&home.join("Documents")));
}

#[test]
fn another_volume_is_told_by_its_spelling() {
    assert!(on_other_volume(Path::new("/Volumes/usb/code")));
    assert!(!on_other_volume(&tree().1));
    let nas = [PathBuf::from("/Users/x/nas")];
    let home = Some(Path::new("/Users/x"));
    assert!(guarded(Path::new("/Users/x/nas/code"), home, &nas));
    assert!(!guarded(Path::new("/Users/x/code"), home, &nas));
}

/// 160 repositories over four parents and one straight in the home folder,
/// among 4,000 other folders. The bound is loose (a busy machine); run with
/// `--nocapture` for the number.
#[tokio::test]
async fn repositories_of_several_parents_are_found_without_naming_them() {
    let (_dir, home) = tree();
    for n in 0..160 {
        let parent = ["work", "oss/github", "clients/acme/src", "go"][n % 4];
        let repo_dir = home.join(format!("{parent}/repo{n}"));
        // The third parent's repositories are four levels down.
        repo(&repo_dir);
        for m in 0..10 {
            std::fs::create_dir_all(repo_dir.join(format!("node_modules/p{m}"))).unwrap();
        }
    }
    repo(&home.join("dotless"));
    for n in 0..40 {
        for m in 0..100 {
            std::fs::create_dir_all(home.join(format!("notes{n}/n{m}"))).unwrap();
        }
    }
    let search = Search {
        home: Some(home.clone()),
        ..of(&[&home])
    };
    let at = Instant::now();
    let whole = look(&search);
    println!("161 repositories, 4,200 other folders: {:?}", at.elapsed());
    assert_eq!(whole.repos.len(), 161);
    assert!(!whole.truncated);
    let scanner = Scanner::default();
    let mut answer = scanner.find(search.clone()).await;
    while answer.scanning {
        tokio::time::sleep(Duration::from_millis(20)).await;
        answer = scanner.find(search.clone()).await;
    }
    assert_eq!(answer.found.repos.len(), 161);
    let at = Instant::now();
    let again = scanner.find(search).await;
    println!("cached: {:?}", at.elapsed());
    assert!(!again.scanning && Arc::ptr_eq(&answer.found, &again.found));
}

fn some(n: usize) -> Found {
    Found {
        repos: (0..n).map(|n| PathBuf::from(format!("/r{n}"))).collect(),
        ..Found::default()
    }
}

/// A walk that hangs holds nobody up, says so while it may still end, then
/// stops saying it; another search goes on beside it.
#[tokio::test]
async fn a_walk_that_hangs_blocks_no_picker() {
    let scanner = Scanner::default();
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let slow = of(&[Path::new("/slow")]);
    let at = Instant::now();
    let first = scanner
        .find_with(slow.clone(), move |_, progress| {
            progress(&some(2));
            let _ = wait.recv();
            some(3)
        })
        .await;
    assert!(at.elapsed() >= FIRST_WAIT);
    assert!(first.scanning, "still running");
    assert_eq!(first.found.repos.len(), 2, "what it found so far");
    let other = of(&[Path::new("/other")]);
    let at = Instant::now();
    let beside = scanner.find_with(other, |_, _| some(1)).await;
    assert!(!beside.scanning && at.elapsed() < FIRST_WAIT);
    // Overdue: over for whoever asks, and partial; no second walk piles up.
    let long_ago = Instant::now().checked_sub(OVERDUE * 2).unwrap();
    scanner.with(&slow, |k| k.running = Some(long_ago));
    let late = scanner
        .find_with(slow.clone(), |_, _| panic!("a second walk"))
        .await;
    assert!(!late.scanning && late.found.truncated);
    // It ends after all.
    go.send(()).unwrap();
    for _ in 0..200 {
        if scanner.answer(&slow).unwrap().found.repos.len() == 3 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("its answer is lost");
}

/// An old answer is given at once while the next walk runs; one that fails
/// or is cut short keeps what was known, and ends.
#[tokio::test]
async fn an_old_answer_stands_while_a_new_walk_runs() {
    let scanner = Scanner::default();
    let search = of(&[Path::new("/x")]);
    let first = scanner.find_with(search.clone(), |_, _| some(3)).await;
    assert!(!first.scanning && !first.found.truncated);
    let age = |scanner: &Scanner| {
        let long_ago = Instant::now().checked_sub(FRESH * 2).unwrap();
        scanner.with(&search, |k| k.ended = Some(long_ago));
    };
    age(&scanner);
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let refreshing = scanner
        .find_with(search.clone(), move |_, _| {
            let _ = wait.recv();
            panic!("the disk went away")
        })
        .await;
    assert!(refreshing.scanning);
    assert_eq!(refreshing.found.repos.len(), 3);
    go.send(()).unwrap();
    let mut answer = scanner.answer(&search).unwrap();
    for _ in 0..200 {
        if !answer.scanning {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
        answer = scanner.answer(&search).unwrap();
    }
    assert!(!answer.scanning && answer.found.truncated);
    assert_eq!(answer.found.repos.len(), 3);
}
