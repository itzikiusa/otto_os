use std::process::Command;
use std::time::{Duration, SystemTime};

use super::*;

fn git(dir: &Path, args: &[&str]) {
    let mut cmd = otto_git_cmd::hardened_std_command();
    otto_git_cmd::test_hermetic(&mut cmd);
    let out = cmd
        .current_dir(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.com"])
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{args:?}: {out:?}");
}

/// A person's repository, two workers' worktrees of it and Otto's data.
struct Place {
    _dir: tempfile::TempDir,
    root: PathBuf,
    own: PathBuf,
    scope: Scope,
}

fn place_() -> Place {
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let repo = root.join("home/repo");
    std::fs::create_dir_all(repo.join("dist")).unwrap();
    std::fs::write(repo.join("a.txt"), "a").unwrap();
    std::fs::write(repo.join("dist/old.js"), "12345").unwrap();
    std::fs::write(repo.join(".gitignore"), "build\nnode_modules\n.env\n").unwrap();
    git(&repo, &["init", "-q"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "one"]);
    let data = root.join("data");
    std::fs::create_dir_all(data.join("worktrees")).unwrap();
    for name in ["mine", "other", "integration"] {
        let at = data.join("worktrees").join(name);
        git(
            &repo,
            &["worktree", "add", "-q", "--detach", at.to_str().unwrap()],
        );
    }
    let own = data.join("worktrees/mine");
    let scope = Scope {
        own: Some(own.clone()),
        reads: None,
        made: Vec::new(),
        private: vec![data],
        home: Some(root.join("home")),
        checkouts: vec![repo, own.clone()],
    };
    Place {
        _dir: dir,
        root,
        own,
        scope,
    }
}

impl Place {
    /// `{own}`, `{root}` in `text` are the real folders.
    fn check(&self, text: &str) -> Verdict {
        command(
            &text
                .replace("{own}", self.own.to_str().unwrap())
                .replace("{root}", self.root.to_str().unwrap()),
            &self.scope,
        )
    }

    fn person(&self, text: &str) -> String {
        match self.check(text) {
            Verdict::Person(why, _) => why,
            other => panic!("{text}: {other:?}"),
        }
    }

    fn rewrite(&self, text: &str) -> String {
        match self.check(text) {
            Verdict::Rewrite(why) => why,
            other => panic!("{text}: {other:?}"),
        }
    }

    fn judge(&self, text: &str) -> Vec<FlowPermissionTarget> {
        match self.check(text) {
            Verdict::Judge(held) => held,
            other => panic!("{text}: {other:?}"),
        }
    }
}

#[test]
fn reading_is_left_to_the_judge() {
    let p = place_();
    for text in [
        "ls -la {own}",
        "cat a.txt | grep -n 'a\\|b' | head -5",
        "cd {own} && git status --short && git diff HEAD~1 2>&1 | wc -l",
        "git -C {own} log --oneline -5",
        "find {own} -name '*.rs' -type f",
        "sed -n '10,20p' {own}/a.txt",
        "rg 'secret' src",
        "cat src/secrets.rs .env.example",
        "sort -k2,2n a.txt | uniq -c",
        "sort a.txt | uniq -ci",
        "git log -5 -p -L1,5:a.txt --since=2.days --format='%h %s' main..HEAD -- a.txt",
        "git log -n 3 -S'old name' --stat",
        "git diff --cached --name-only -U0 HEAD",
        "git show HEAD:a.txt",
        "git status --porcelain=v1 -uno",
        "git rev-parse --short=8 HEAD",
        "git blame -L 1,5 a.txt",
        "git ls-files -m --others --exclude-standard",
        "git stash list",
        "git worktree list --porcelain",
        "git shortlog -sn HEAD",
        "git log -M50% --cc --no-walk HEAD",
        "git show -m HEAD",
        "git diff --histogram --minimal HEAD~1",
        "git diff HEAD -- *.txt '*.rs'",
        "git log '*.txt'",
        "git -C {own}/dist log -- old.js",
        "cd {root}/home/repo && git -C dist status",
        "/bin/ls {root}/home/repo",
    ] {
        assert_eq!(p.judge(text), [], "{text}");
    }
}

#[test]
fn a_clean_folder_of_the_own_worktree_may_be_judged_and_says_what_it_holds() {
    let p = place_();
    std::fs::create_dir_all(p.own.join("build/x")).unwrap();
    std::fs::write(p.own.join("build/x/out.o"), "1234567").unwrap();
    let held = |path: &str, files, bytes| FlowPermissionTarget {
        path: p.own.join(path).to_string_lossy().into_owned(),
        files,
        bytes,
        uncommitted: 0,
    };
    assert_eq!(p.judge("rm -rf {own}/dist"), [held("dist", 1, 5)]);
    assert_eq!(p.judge("rm -rf {own}/dist/*"), [held("dist/old.js", 1, 5)]);
    assert_eq!(p.judge("cd {own} && rm -rf dist"), [held("dist", 1, 5)]);
    assert_eq!(p.judge("rm -rf '{own}/build'"), [held("build", 1, 7)]);
    assert_eq!(
        p.judge("find {own}/dist -name '*.js' -delete"),
        [held("dist", 1, 5)]
    );
    assert_eq!(p.judge("mv {own}/a.txt {own}/b.txt"), [held("a.txt", 1, 1)]);
    assert_eq!(p.judge("echo x > {own}/a.txt"), [held("a.txt", 1, 1)]);
    assert_eq!(p.judge("rm -f {own}/nothing"), [held("nothing", 0, 0)]);
    assert_eq!(p.judge("mkdir -p {own}/n && touch {own}/n/a"), []);
    assert_eq!(p.judge("echo x >> {own}/a.txt"), []);
}

#[test]
fn everything_outside_the_own_worktree_is_a_persons() {
    let p = place_();
    std::fs::create_dir(p.root.join("shared")).unwrap();
    for text in [
        "rm -rf {root}/home/repo/dist",
        "rm -rf {root}/home",
        "rm -rf {root}/data/worktrees/other/dist",
        "rm -rf {root}/data/worktrees/integration/dist",
        "rm -rf {root}/data",
        "rm -rf {own}/../other/dist",
        "rm -rf {own}/dist {root}/home/repo/dist",
        "rm -rf {root}/shared",
        "rm -rf /tmp/*",
        "rm -rf /tmp",
        "rm -rf /",
        "cd {root}/home/repo && rm -rf dist",
        "echo x > {root}/home/repo/a.txt",
        "cp {own}/a.txt {root}/home/repo/new.txt",
        "mv {root}/home/repo/a.txt {own}/z.txt",
        "touch {root}/shared/x",
        "find {root}/home -delete",
    ] {
        p.person(text);
    }
}

#[test]
fn the_whole_worktree_and_git_data_are_a_persons() {
    let p = place_();
    for text in [
        "rm -rf {own}",
        "rm -rf {own}/",
        "rm -rf {own}/*",
        "rm -rf {own}/.git",
        "rm -f {own}/.git/index.lock",
        "rm -rf {root}/home/repo/.git/worktrees",
        "find {own} -name '*.tmp' -delete",
    ] {
        p.person(text);
    }
    std::fs::create_dir_all(p.own.join("build/clone/.git")).unwrap();
    assert!(p.person("rm -rf {own}/build").contains("Git repository"));
}

#[test]
fn a_task_folder_of_several_repositories_keeps_each_of_them() {
    let mut p = place_();
    p.scope.own = Some(p.root.join("data/worktrees"));
    assert_eq!(p.judge("rm -rf {own}/dist")[0].files, 1);
    assert!(p.person("rm -rf {own}").contains("Git repository"));
    std::fs::write(p.root.join("data/worktrees/notes"), "x").unwrap();
    assert!(p.person("rm {own}/../notes").contains("uncommitted"));
}

/// A repository the worker made could name programs in its config, which Git
/// would start in Otto's own process, outside the sandbox.
#[test]
fn git_is_never_asked_in_a_repository_the_worker_made() {
    let p = place_();
    let (inner, ran) = (p.own.join("build/inner"), p.root.join("ran"));
    std::fs::create_dir_all(&inner).unwrap();
    git(&inner, &["init", "-q"]);
    std::fs::write(inner.join("a.txt"), "a").unwrap();
    std::fs::write(inner.join(".gitattributes"), "* filter=mine\n").unwrap();
    git(&inner, &["add", "."]);
    let clean = format!("touch {}; cat", ran.display());
    git(&inner, &["config", "filter.mine.clean", &clean]);
    std::fs::write(inner.join("a.txt"), "b").unwrap();
    for text in [
        "rm {own}/build/inner/a.txt",
        "echo x > {own}/build/inner/a.txt",
        "rm -rf {own}/build",
    ] {
        p.person(text);
        assert!(!ran.exists(), "{text}");
    }
}

#[test]
fn a_link_out_of_the_worktree_is_followed() {
    let p = place_();
    let link = |to: PathBuf, name: &str| std::os::unix::fs::symlink(to, p.own.join(name)).unwrap();
    link(p.root.join("home/repo/dist"), "out");
    link(p.root.join("nowhere"), "dangling");
    link(p.own.join("dist"), "in");
    p.person("rm -rf {own}/out");
    p.person("rm -rf {own}/out/");
    p.person("rm -rf {own}/out/*");
    p.person("cd {own}/out && rm -rf old.js");
    p.person("echo x > {own}/out/old.js");
    p.rewrite("echo x > {own}/dangling");
    // The link itself is a new file nobody committed.
    std::fs::write(p.own.join("in/new"), "x").unwrap();
    assert!(p.person("rm -rf {own}/in/").contains("not committed"));
}

#[test]
fn a_target_that_is_not_certain_is_never_guessed() {
    let p = place_();
    for text in [
        "rm -rf \"$X\"/*",
        "rm -rf $HOME",
        "rm -rf \"$HOME/x\"",
        "rm -rf ~/x",
        "rm -rf $(cat list)",
        "rm -rf dist",
        "rm -rf *",
        "cd {own} && rm -rf *",
        "cd {own}/dist && rm -rf ./*",
        "cd {own}; rm -rf dist",
        "cd {own} || rm -rf dist",
        "cd {own}/missing && rm -rf dist",
        "rm -rf {own}/*/x",
        "rm -rf {own}/[a-z]*",
        "rm -rf ''",
        "rm -rf {own}/nothing*",
        "rm --no-preserve-root -rf {own}/dist",
        "rm -rf",
        "sh -c 'rm -rf {own}/dist'",
        "eval 'rm -rf {own}/dist'",
        "bash {own}/clean.sh",
        "./clean.sh",
        "find {own}/dist | xargs rm",
        "find {own}/dist -exec rm {} +",
        "find {own}/dist -type f -exec rm '{}' ';'",
        "find -L {own}/dist -delete",
        "python3 -c 'import shutil'",
        "X=1 rm -rf {own}/dist",
        "command rm -rf {own}/dist",
        "for f in a b; do rm $f; done",
        "sed -i s/a/b/ {own}/a.txt",
        "sort -o {own}/a.txt a.txt",
        "uniq a.txt {own}/a.txt",
        "ln -s / {own}/x && rm -rf {own}/x/tmp",
        "git diff --output={own}/a.txt",
        "rg --pre ./x a",
        "make clean",
    ] {
        p.rewrite(text);
    }
}

#[test]
fn a_reader_that_can_write_or_start_a_program_is_not_reading() {
    let p = place_();
    let passed: Vec<&str> = [
        "uniq - {own}/a.txt",
        "uniq -- -in {own}/a.txt",
        "uniq -- - {own}/a.txt",
        "git diff --output={own}/a.txt",
        "git log --output {own}/a.txt",
        "git stash list --output={own}/a.txt",
        "git worktree list --output={own}/a.txt",
        "git grep x",
        "git grep --open='./x' x",
        "git grep -nO'./x' x",
        "git grep --no-index x",
        "git diff --no-index a b",
        "git log --ext-diff",
        "git diff -O{own}/order",
        "git status --anything",
        "git log -- --output=x",
        // A file may be named like an option.
        "git diff *",
        "git log HEAD {own}/*",
        "git show [-]*",
    ]
    .into_iter()
    .filter(|text| !matches!(p.check(text), Verdict::Rewrite(_)))
    .collect();
    assert_eq!(passed, [""; 0]);
}

/// A role that builds nothing reads its own checkout, and that is all.
#[test]
fn a_checkout_of_a_reading_role_is_read_and_never_changed() {
    let mut p = place_();
    let theirs = p.root.join("data/worktrees/other");
    for reads in [None, Some(theirs.clone())] {
        p.scope.own = None;
        p.scope.reads.clone_from(&reads);
        p.scope.checkouts.extend(reads.clone());
        for text in [
            "git -C {root}/data/worktrees/other status",
            "cd {root}/data/worktrees/other && git log -5",
            "cat {root}/data/worktrees/other/a.txt",
        ] {
            match reads {
                None => p.person(text),
                Some(_) => format!("{:?}", p.judge(text)),
            };
        }
        for text in [
            "git diff HEAD -- {root}/data/otto.db",
            "rm -rf {root}/data/worktrees/other/dist",
        ] {
            p.person(text);
        }
    }
}

/// The config of a repository starts programs, also for a command that reads.
#[test]
fn git_reads_only_in_a_checkout_of_the_run() {
    let p = place_();
    let plain = p.root.join("plain");
    std::fs::create_dir_all(p.own.join("bare/sub")).unwrap();
    std::fs::write(p.own.join("bare/HEAD"), "ref: refs/heads/main\n").unwrap();
    // Git takes a HEAD that is a link to a branch without a commit.
    std::fs::create_dir_all(p.own.join("linked")).unwrap();
    std::os::unix::fs::symlink("refs/heads/none", p.own.join("linked/HEAD")).unwrap();
    for repo in [&plain, &p.own.join("nested")] {
        std::fs::create_dir_all(repo.join("sub")).unwrap();
        git(repo, &["init", "-q"]);
    }
    for text in [
        "git -C {root}/plain status",
        "git --no-pager -C {own} -C {root}/plain log",
        "cd {root}/plain && git diff",
        "cd {root}/plain/sub && git log",
        "cd {own} && git -C ../../../plain status",
        "git -C {own}/nested status",
        "git -C {own}/bare/sub log",
        "git -C {own}/linked status",
        "git -C {root} status",
        // Read like the files of any other command.
        "git -C {root}/data/worktrees/other log",
        "git log -- {root}/data/otto.db",
        "cd {own} && git log -- ../../otto.db",
    ] {
        p.person(text);
    }
    for text in [
        "cd plain && git status",
        // The shell stays there, and the next request can be a plain `git`.
        "cd {own}/bare",
        "cd {own}/nested/sub",
        "cd {own}/linked && ls",
        "cd {root}/plain",
        "cd plain",
        "cd {own}; git status",
        "cd {root}/missing && git status",
        "git -C plain status",
        "git -C {root}/missing status",
        "git log -- ../../otto.db",
    ] {
        p.rewrite(text);
    }
}

#[test]
fn a_path_only_another_command_knows_is_asked_for_in_full() {
    let mut p = place_();
    let made = tempfile::tempdir().unwrap();
    let folder = made.path().to_str().unwrap();
    let asks = "rm -rf \"$(cat /tmp/t4dir)\" /tmp/t4dir /tmp/task4_edit.py";
    let why = p.rewrite(asks);
    assert!(why.contains("with the literal path"), "{why}");
    // Nothing ran to find it out, and the literal path is then checked itself.
    let literal = format!("rm -rf {folder}");
    p.person(&literal);
    p.scope.made = vec![std::fs::canonicalize(folder).unwrap()];
    p.judge(&literal);
    // A loose file in /tmp shows nobody who made it.
    p.person(&format!("rm -rf {folder} /tmp/task4_edit.py"));
}

#[test]
fn a_delete_stands_alone() {
    let p = place_();
    assert!(
        p.rewrite("mkdir {own}/n && rm -rf {own}/dist")
            .contains("on its own")
    );
    assert!(
        p.rewrite("rm -rf {own}/dist; rm {own}/a.txt")
            .contains("on its own")
    );
    // A person's part wins over a part to be written again.
    p.person("sh x.sh && rm -rf {root}/home/repo");
}

#[test]
fn what_git_shares_with_the_persons_repository_is_a_persons() {
    let p = place_();
    for text in [
        "git push",
        "git -C {own} push --force origin main",
        "git branch -D feature",
        "git reset --hard",
        "git clean -fdx",
        "git checkout -- .",
        "git restore a.txt",
        "git stash",
        "git stash drop",
        "git worktree remove {own}",
        "git worktree prune",
        "git gc --prune=now",
        "git update-ref -d refs/heads/x",
        "git tag -d v1",
        "git remote set-url origin x",
        "git config user.name x",
    ] {
        p.person(text);
    }
    p.rewrite("git -c alias.x='!rm -rf /' x");
    p.rewrite("git commit -m x");
}

#[test]
fn other_systems_databases_and_credentials_are_a_persons() {
    let p = place_();
    for text in [
        "npm publish",
        "cargo publish --dry-run",
        "curl https://example.com",
        "ssh host ls",
        "docker volume prune -f",
        "docker system prune",
        "echo 'DROP TABLE x' | mysql db",
        "sudo ls",
        "dd if=/dev/zero of={own}/a.txt",
        "cat {own}/.env",
        "cat ~/.ssh/id_rsa || cat /Users/x/.ssh/id_rsa",
        "git show HEAD:.env",
        "cat {root}/data/otto.db",
        "grep -r x {root}/home",
        "ls /",
        "printenv",
        "sh -c \"git push $REMOTE\"",
        "psql -c \"TRUNCATE $T\"",
    ] {
        p.person(text);
    }
}

#[test]
fn work_git_does_not_have_is_a_persons() {
    let p = place_();
    std::fs::write(p.own.join("dist/new.js"), "mine").unwrap();
    let Verdict::Person(why, held) = p.check("rm -rf {own}/dist") else {
        panic!("uncommitted work");
    };
    assert!(why.contains("1 file with work"), "{why}");
    assert_eq!((held[0].files, held[0].uncommitted), (2, 1));
    std::fs::write(p.own.join("a.txt"), "changed").unwrap();
    p.person("echo x > {own}/a.txt");
    p.person("mv {own}/a.txt {own}/b.txt");
    // Ignored output is not work, but credentials and databases in it are.
    std::fs::create_dir(p.own.join("build")).unwrap();
    std::fs::write(p.own.join("build/x.o"), "x").unwrap();
    p.judge("rm -rf {own}/build");
    for name in ["app.sqlite", ".env", "server.pem"] {
        let file = p.own.join("build").join(name);
        std::fs::write(&file, "x").unwrap();
        assert!(p.person("rm -rf {own}/build").contains(name));
        std::fs::remove_file(file).unwrap();
    }
}

#[test]
fn a_folder_git_does_not_know_is_a_persons() {
    let mut p = place_();
    let plain = p.root.join("plain");
    std::fs::create_dir_all(plain.join("x")).unwrap();
    std::fs::write(plain.join("x/f"), "x").unwrap();
    p.scope.own = Some(plain.clone());
    assert!(
        p.person(&format!("rm -rf {}/x", plain.display()))
            .contains("uncommitted")
    );
    // Without a folder of its own a worker changes nothing.
    p.scope.own = None;
    p.person("rm -rf {own}/dist");
    p.person("touch {own}/x");
}

#[test]
fn the_agents_own_file_tools_follow_the_same_rules() {
    let p = place_();
    let at = |path: &str| p.own.join(path).to_string_lossy().into_owned();
    assert!(matches!(writes(&at("a.txt"), &p.scope), Verdict::Judge(_)));
    assert!(matches!(writes(&at("n.txt"), &p.scope), Verdict::Judge(_)));
    assert!(matches!(writes(&at(".git"), &p.scope), Verdict::Person(..)));
    assert!(matches!(writes("a.txt", &p.scope), Verdict::Rewrite(_)));
    let theirs = p.root.join("home/repo/a.txt");
    assert!(matches!(
        writes(theirs.to_str().unwrap(), &p.scope),
        Verdict::Person(..)
    ));
    assert!(matches!(
        reads(theirs.to_str().unwrap(), &p.scope),
        Verdict::Judge(_)
    ));
    assert!(matches!(reads(&at(".env"), &p.scope), Verdict::Person(..)));
}

#[test]
fn a_temporary_folder_counts_only_for_the_worker_that_made_it() {
    let mut p = place_();
    let before = SystemTime::now() - Duration::from_secs(1);
    let made = tempfile::tempdir().unwrap();
    std::fs::write(made.path().join("f"), "x").unwrap();
    let after = SystemTime::now() + Duration::from_secs(1);
    let shown = made.path().to_str().unwrap();
    // Nobody showed that this worker made it.
    p.person(&format!("rm -rf {shown}"));
    let real = temporary(made.path(), before, after).unwrap();
    // It was there before the command that claims to have made it.
    assert_eq!(temporary(made.path(), after, after), None);
    assert_eq!(
        temporary(&std::env::temp_dir(), SystemTime::UNIX_EPOCH, after),
        None
    );
    assert_eq!(
        temporary(Path::new("/tmp"), SystemTime::UNIX_EPOCH, after),
        None
    );
    let link = p.root.join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    assert_eq!(temporary(&link, before, after), None);
    p.scope.made = vec![real];
    assert_eq!(p.judge(&format!("rm -rf {shown}"))[0].files, 1);
    p.judge(&format!("rm -rf {shown}/f"));
    p.person(&format!("rm -rf {shown}/.."));
    assert!(Command::new("ls").arg(shown).status().unwrap().success());
}

#[test]
fn only_plain_commands_show_who_made_a_folder() {
    let made = |command: &str, output: Option<&str>| makes(command, output);
    assert_eq!(
        made("mktemp -d", Some("/tmp/x.1\n")),
        [PathBuf::from("/tmp/x.1")]
    );
    assert_eq!(made("mkdir /tmp/a", None), [PathBuf::from("/tmp/a")]);
    for (command, output) in [
        ("mktemp -d", None),
        ("mktemp -d", Some("/tmp/a\n/tmp/b")),
        ("mktemp", Some("/tmp/a")),
        ("mkdir -p /tmp/a", None),
        ("mkdir a", None),
        ("mkdir /tmp/a && ls", None),
        ("mkdir /tmp/$X", None),
        ("echo /tmp/a", Some("/tmp/a")),
    ] {
        assert!(made(command, output).is_empty(), "{command}");
    }
}
