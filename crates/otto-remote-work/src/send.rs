//! What is sent, and how: the files of one repository as a git snapshot.
//!
//! The list is git's own (tracked files and new files that are not ignored),
//! minus what never leaves this Mac: everything git ignores, even when it is
//! tracked, every `.env*` file, and names that hold keys or passwords.
//!
//! The snapshot is made in a private git folder of Otto's, never in the
//! person's: their index, objects and refs are not written. That folder keeps
//! its index between runs, so only changed files are read again, and a pack
//! holds only what the other computer lacks. Files go as the bytes they are:
//! `info/attributes` switches off every line-ending rule and every filter
//! program of the repository.

use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use otto_core::secret_paths::{DENY_FILE_NAMES, DENY_FILE_SUFFIXES};
use otto_core::{Error, Result};
use otto_git_cmd::hardened_command;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::Command;

use crate::types::SkippedFile;

/// Overrides every attribute of the repository, on both computers.
pub const RAW_ATTRIBUTES: &str =
    "* -text !eol !filter -ident !working-tree-encoding -diff -merge\n";
/// Most bytes of one snapshot.
const MAX_SNAPSHOT_BYTES: u64 = 8 * 1024 * 1024 * 1024;
/// Most files and folders of one snapshot. A few small objects can name each
/// other so that they unfold to more than any disk holds.
const MAX_SNAPSHOT_ENTRIES: u64 = 2_000_000;
/// The last snapshot, in the private folders of both computers.
pub const HEAD_REF: &str = "refs/otto/head";

/// Folder names that hold credentials.
const SECRET_DIRS: &[&str] = &[".ssh", ".aws", ".gnupg", ".kube", ".docker", ".azure"];

/// Why a file never leaves this Mac, by its name.
pub fn secret_name(path: &str) -> Option<&'static str> {
    let lower = path.to_lowercase();
    let mut parts = lower.split('/').rev();
    let name = parts.next().unwrap_or_default();
    if name.starts_with(".env") || name.ends_with(".env") {
        return Some("environment file");
    }
    if DENY_FILE_NAMES.contains(&name) || DENY_FILE_SUFFIXES.iter().any(|s| name.ends_with(s)) {
        return Some("may hold a key or password");
    }
    parts
        .any(|dir| SECRET_DIRS.contains(&dir))
        .then_some("may hold a key or password")
}

/// The files one run sends.
#[derive(Debug, Clone)]
pub struct Selection {
    pub root: PathBuf,
    pub subdir: String,
    pub files: Vec<String>,
    pub skipped: Vec<SkippedFile>,
    pub bytes: u64,
}

impl Selection {
    pub fn repo_name(&self) -> String {
        self.root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "repository".into())
    }
}

/// Run git and return what it prints; its first error line otherwise.
async fn git(mut cmd: Command, input: Option<Vec<u8>>) -> Result<Vec<u8>> {
    cmd.stdin(if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    })
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| Error::Internal(format!("start git: {e}")))?;
    let stdin = child.stdin.take();
    let feed = async move {
        if let (Some(mut stdin), Some(input)) = (stdin, input) {
            // A git that stops early closes the pipe; its exit says why.
            let _ = stdin.write_all(&input).await;
        }
    };
    let (_, out) = tokio::join!(feed, child.wait_with_output());
    let out = out.map_err(|e| Error::Internal(format!("git: {e}")))?;
    if !out.status.success() {
        return Err(git_error(&out.stderr));
    }
    Ok(out.stdout)
}

pub fn git_error(stderr: &[u8]) -> Error {
    let text = String::from_utf8_lossy(stderr);
    let line = text
        .lines()
        .find(|l| l.starts_with("fatal:") || l.starts_with("error:"))
        .or_else(|| text.lines().next())
        .unwrap_or("git failed");
    Error::Upstream(format!("git: {}", line.trim()))
}

fn text(out: Vec<u8>) -> String {
    String::from_utf8_lossy(&out).trim().to_string()
}

fn names(out: &[u8]) -> impl Iterator<Item = String> + '_ {
    // A name that is not UTF-8 would arrive changed: it is reported, not sent
    // (the replacement character never names an existing file).
    out.split(|b| *b == 0)
        .filter(|n| !n.is_empty())
        .map(|n| String::from_utf8_lossy(n).into_owned())
}

fn in_repo(root: &Path) -> Command {
    let mut cmd = hardened_command();
    cmd.arg("-C").arg(root);
    cmd
}

/// Whether a folder on the way to `path` is a link: what lies behind it is not
/// the repository's.
fn behind_link(root: &Path, path: &str, known: &mut HashMap<String, bool>) -> bool {
    let Some((dir, _)) = path.rsplit_once('/') else {
        return false;
    };
    if let Some(hit) = known.get(dir) {
        return *hit;
    }
    let hit = behind_link(root, dir, known)
        || std::fs::symlink_metadata(root.join(dir)).is_ok_and(|m| m.file_type().is_symlink());
    known.insert(dir.to_string(), hit);
    hit
}

/// Where `folder` lies in the repository git found for it. A repository's own
/// settings can name any other folder as the one its files are in
/// (`core.worktree`), and that one would be sent: it must be a repository by
/// itself, and hold the folder that was asked for.
fn below(root: &Path, folder: &Path) -> Result<String> {
    let inside = folder.strip_prefix(root).ok();
    let real = std::fs::symlink_metadata(root.join(".git")).is_ok();
    match inside {
        Some(p) if real => Ok(p.to_string_lossy().into_owned()),
        _ => Err(Error::Invalid(format!(
            "the git settings of {} point to another folder ({}). Nothing is sent from it",
            folder.display(),
            root.display()
        ))),
    }
}

/// Find the repository of `folder` and the files a run sends.
pub async fn select(folder: &Path) -> Result<Selection> {
    let folder = tokio::fs::canonicalize(folder)
        .await
        .map_err(|_| Error::Invalid(format!("the folder {} does not exist", folder.display())))?;
    if !folder.is_dir() {
        return Err(Error::Invalid(format!(
            "{} is not a folder",
            folder.display()
        )));
    }
    let mut cmd = in_repo(&folder);
    cmd.args(["rev-parse", "--show-toplevel"]);
    let root = git(cmd, None).await.map_err(|_| {
        Error::Invalid(format!(
            "{} is not in a git repository. Otto uses git's list of files to know what may be \
             sent, so it sends repositories only (run 'git init' in the folder first)",
            folder.display()
        ))
    })?;
    let root = tokio::fs::canonicalize(text(root))
        .await
        .map_err(|e| Error::Internal(format!("repository folder: {e}")))?;
    let subdir = below(&root, &folder)?;

    let list = |flags: &'static str| {
        let mut cmd = in_repo(&root);
        cmd.args(["ls-files", "-z", flags, "--exclude-standard"]);
        git(cmd, None)
    };
    let (all, ignored) = tokio::try_join!(list("-co"), list("-ci"))?;
    let ignored: BTreeSet<String> = names(&ignored).collect();
    let all: BTreeSet<String> = names(&all).collect();

    let (top, listed) = (root.clone(), all);
    let (files, skipped, bytes) = tokio::task::spawn_blocking(move || {
        let (mut files, mut skipped, mut bytes) = (Vec::new(), Vec::new(), 0u64);
        let mut links = HashMap::new();
        for path in listed {
            let reason = if let Some(why) = secret_name(&path) {
                why
            } else if ignored.contains(&path) {
                "ignored by git"
            } else if behind_link(&top, &path, &mut links) {
                "its folder is a link"
            } else {
                match std::fs::symlink_metadata(top.join(&path)) {
                    Err(_) if path.contains('\u{FFFD}') => "its name is not readable text",
                    // Deleted, and git still lists it.
                    Err(_) => continue,
                    Ok(m) if m.is_dir() => "another repository (a submodule or a nested one)",
                    Ok(m) if m.is_file() || m.file_type().is_symlink() => {
                        bytes += m.len();
                        files.push(path);
                        continue;
                    }
                    Ok(_) => "not a regular file",
                }
            };
            skipped.push(SkippedFile {
                path,
                reason: reason.into(),
            });
        }
        (files, skipped, bytes)
    })
    .await
    .map_err(|e| Error::Internal(format!("list files: {e}")))?;
    if files.is_empty() {
        return Err(Error::Invalid(
            "there is no file to send in this repository".into(),
        ));
    }
    if bytes > MAX_SNAPSHOT_BYTES {
        return Err(Error::Invalid(
            "the files that would be sent are larger than 8 GB. Add what is generated to \
             .gitignore"
                .into(),
        ));
    }
    Ok(Selection {
        root,
        subdir,
        files,
        skipped,
        bytes,
    })
}

/// A private git folder (bare), made on first use.
pub async fn ensure_git_dir(dir: &Path) -> Result<()> {
    if tokio::fs::try_exists(dir.join("HEAD"))
        .await
        .unwrap_or(false)
    {
        return Ok(());
    }
    let io = |e: std::io::Error| Error::Internal(format!("snapshot folder: {e}"));
    // Before git makes `HEAD`: a folder that has one is complete, also when Otto
    // was ended in the middle of this.
    tokio::fs::create_dir_all(dir.join("info"))
        .await
        .map_err(io)?;
    tokio::fs::write(dir.join("info/attributes"), RAW_ATTRIBUTES)
        .await
        .map_err(io)?;
    let mut cmd = hardened_command();
    // No template: nothing of this Mac's git set-up comes into the folder.
    cmd.args(["init", "-q", "--bare", "--template="]).arg(dir);
    git(cmd, None).await.map(|_| ())
}

/// git on a private folder, with `tree` as its files.
pub fn private_git(dir: &Path, tree: Option<&Path>) -> Command {
    let mut cmd = hardened_command();
    cmd.arg("--git-dir").arg(dir);
    if let Some(tree) = tree {
        cmd.arg("--work-tree").arg(tree);
    }
    cmd
}

/// Record the selection as a commit of the private folder. The same files make
/// the same commit. The caller sees to it that only one is made at a time.
pub async fn snapshot(dir: &Path, sel: &Selection) -> Result<String> {
    ensure_git_dir(dir).await?;
    // Left by a git that was ended, by a cancel or with Otto. No one's now.
    let _ = tokio::fs::remove_file(dir.join("index.lock")).await;
    let mut ls = private_git(dir, None);
    ls.args(["ls-files", "-z"]);
    let before = git(ls, None).await?;
    let now: BTreeSet<&str> = sel.files.iter().map(String::as_str).collect();
    let mut gone = Vec::new();
    for old in names(&before).filter(|n| !now.contains(n.as_str())) {
        gone.extend_from_slice(old.as_bytes());
        gone.push(0);
    }
    if !gone.is_empty() {
        let mut rm = private_git(dir, Some(&sel.root));
        rm.args(["update-index", "-z", "--force-remove", "--stdin"]);
        git(rm, Some(gone)).await?;
    }
    let mut list = Vec::new();
    for f in &sel.files {
        list.extend_from_slice(f.as_bytes());
        list.push(0);
    }
    let mut add = private_git(dir, Some(&sel.root));
    // From the top folder: names are relative to it.
    add.current_dir(&sel.root)
        .args(["update-index", "-z", "--add", "--remove", "--stdin"]);
    git(add, Some(list)).await?;
    let mut tree = private_git(dir, None);
    tree.arg("write-tree");
    let tree = text(git(tree, None).await?);
    let mut commit = private_git(dir, None);
    commit.args(["commit-tree", &tree, "-m", "otto"]);
    for who in ["AUTHOR", "COMMITTER"] {
        commit
            .env(format!("GIT_{who}_NAME"), "otto")
            .env(format!("GIT_{who}_EMAIL"), "otto@localhost")
            .env(format!("GIT_{who}_DATE"), "1700000000 +0000");
    }
    let commit = text(git(commit, None).await?);
    set_head(dir, &commit).await?;
    tidy(dir).await;
    Ok(commit)
}

pub async fn set_head(dir: &Path, commit: &str) -> Result<()> {
    // As with the index: whoever comes here is the only one.
    let _ = tokio::fs::remove_file(dir.join(format!("{HEAD_REF}.lock"))).await;
    let mut cmd = private_git(dir, None);
    cmd.args(["update-ref", HEAD_REF, commit]);
    git(cmd, None).await.map(|_| ())
}

/// Pack what many small changes left, when there is enough of it. Unused
/// objects of the last two weeks stay, so a snapshot on its way is safe.
pub async fn tidy(dir: &Path) {
    let mut cmd = hardened_command();
    // The daemon's git never tidies by itself; this folder is Otto's own.
    cmd.args(["-c", "gc.auto=6700", "-c", "gc.autoPackLimit=50"])
        .args([
            "-c",
            "gc.autoDetach=false",
            "-c",
            "pack.threads=2",
            "--git-dir",
        ])
        .arg(dir)
        .args(["gc", "--auto", "-q"]);
    if let Err(e) = git(cmd, None).await {
        tracing::warn!(error = %e, "remote work: could not tidy a snapshot folder");
    }
}

pub async fn has_commit(dir: &Path, commit: &str) -> bool {
    let mut cmd = private_git(dir, None);
    cmd.args(["cat-file", "-e", &format!("{commit}^{{commit}}")]);
    git(cmd, None).await.is_ok()
}

pub async fn head(dir: &Path) -> Option<String> {
    if !tokio::fs::try_exists(dir.join("HEAD"))
        .await
        .unwrap_or(false)
    {
        return None;
    }
    let mut cmd = private_git(dir, None);
    cmd.args(["rev-parse", "-q", "--verify", HEAD_REF]);
    git(cmd, None)
        .await
        .ok()
        .map(text)
        .filter(|s| !s.is_empty())
}

/// The bytes the files of `commit` take once they are written out. An error when
/// they are more than one snapshot may have, whatever the pack weighed.
pub async fn unpacked_size(dir: &Path, commit: &str) -> Result<u64> {
    use tokio::io::AsyncBufReadExt;
    let mut cmd = private_git(dir, None);
    cmd.args(["ls-tree", "-r", "-t", "-l", "-z", "--full-tree", commit])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let io = |e: std::io::Error| Error::Internal(format!("git: {e}"));
    let mut child = cmd.spawn().map_err(io)?;
    let Some(out) = child.stdout.take() else {
        return Err(Error::Internal("git has no pipes".into()));
    };
    let mut out = tokio::io::BufReader::new(out);
    let (mut bytes, mut entries, mut line) = (0u64, 0u64, Vec::new());
    loop {
        line.clear();
        if out.read_until(0, &mut line).await.map_err(io)? == 0 {
            break;
        }
        entries += 1;
        // "<mode> <type> <object> <size>\t<path>"; a folder's size is "-".
        let head = line.split(|b| *b == b'\t').next().unwrap_or_default();
        let size = String::from_utf8_lossy(head)
            .rsplit(' ')
            .next()
            .and_then(|s| s.parse::<u64>().ok());
        bytes = bytes.saturating_add(size.unwrap_or(0));
        if bytes > MAX_SNAPSHOT_BYTES || entries > MAX_SNAPSHOT_ENTRIES {
            // Dropping git ends it.
            return Err(Error::Invalid(format!(
                "these files are more than one run may send: 8 GB and {MAX_SNAPSHOT_ENTRIES} files"
            )));
        }
    }
    if child.wait().await.map_err(io)?.success() {
        Ok(bytes)
    } else {
        Err(Error::Invalid("the files did not arrive completely".into()))
    }
}

/// The pack of `commit` in `file`, without what `have` holds. Its size.
pub async fn pack(dir: &Path, commit: &str, have: Option<&str>, file: &Path) -> Result<u64> {
    let io = |e: std::io::Error| Error::Internal(format!("pack: {e}"));
    let mut revs = format!("{commit}\n");
    if let Some(have) = have {
        // Their last snapshot helps only when it is still known here.
        if have != commit && has_commit(dir, have).await {
            revs.push_str(&format!("^{have}\n"));
        }
    }
    let mut cmd = private_git(dir, None);
    cmd.args([
        "pack-objects",
        "--revs",
        "--thin",
        // Snapshots have no parents. Without this git compares a commit with
        // its parents only, and would pack every file again.
        "--shallow",
        "--stdout",
        "--delta-base-offset",
        "--threads=2",
        "-q",
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| Error::Internal(format!("start git: {e}")))?;
    let (Some(mut stdin), Some(mut stdout), Some(mut stderr)) =
        (child.stdin.take(), child.stdout.take(), child.stderr.take())
    else {
        return Err(Error::Internal("git has no pipes".into()));
    };
    let mut out = tokio::fs::File::create(file).await.map_err(io)?;
    let mut err = Vec::new();
    let (_, copied, _) = tokio::join!(
        async move {
            let _ = stdin.write_all(revs.as_bytes()).await;
        },
        tokio::io::copy(&mut stdout, &mut out),
        stderr.read_to_end(&mut err),
    );
    let bytes = copied.map_err(io)?;
    out.flush().await.map_err(io)?;
    let status = child.wait().await.map_err(io)?;
    if !status.success() {
        return Err(git_error(&err));
    }
    Ok(bytes)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn sh_git(dir: &Path, args: &[&str]) {
        let mut cmd = otto_git_cmd::test_git();
        #[allow(clippy::disallowed_methods)] // a test fixture
        let ok = cmd
            .arg("-C")
            .arg(dir)
            .args(["-c", "user.name=t", "-c", "user.email=t@localhost"])
            .args(args)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }

    /// A repository with everything that must stay home.
    pub(crate) fn repo(dir: &Path) {
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::create_dir_all(dir.join("target")).unwrap();
        std::fs::create_dir_all(dir.join("certs")).unwrap();
        sh_git(dir, &["init", "-q"]);
        for (f, body) in [
            (".gitignore", "target/\n*.log\nprivate.txt\n"),
            (".gitattributes", "*.txt text eol=crlf\n"),
            ("src/main.sh", "echo hello\n"),
            ("notes.txt", "one\ntwo\n"),
            (".env", "KEY=1"),
            (".env.example", "KEY="),
            ("prod.env", "KEY=2"),
            ("certs/dev.pem", "PEM"),
            ("private.txt", "tracked, and ignored"),
            ("target/big.o", "build output"),
            ("run.log", "log"),
        ] {
            std::fs::write(dir.join(f), body).unwrap();
        }
        sh_git(dir, &["add", "."]);
        sh_git(dir, &["add", "-f", "private.txt"]);
        sh_git(dir, &["commit", "-qm", "one"]);
        std::fs::write(dir.join("new file.txt"), "not added yet\n").unwrap();
    }

    #[test]
    fn secrets_are_known_by_name() {
        for p in [
            ".env",
            "a/.ENV",
            "a/.env.local",
            ".envrc",
            "deploy/prod.env",
            "a/id_rsa",
            "k/server.PEM",
            "k/store.jks",
            "k/AuthKey_1.p8",
            "k/putty.ppk",
            "k/team.kdbx",
            ".npmrc",
            ".aws/config",
            "home/.ssh/known_hosts",
        ] {
            assert!(secret_name(p).is_some(), "{p}");
        }
        for p in [
            "src/env.rs",
            "environment.ts",
            "docs/keys.md",
            "Cargo.toml",
            "a.keys",
        ] {
            assert!(secret_name(p).is_none(), "{p}");
        }
    }

    #[tokio::test]
    async fn only_files_that_may_leave_are_selected() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("shop");
        repo(&dir);
        std::fs::create_dir_all(dir.join("inner")).unwrap();
        sh_git(&dir.join("inner"), &["init", "-q"]);
        std::fs::write(dir.join("inner/x"), "x").unwrap();
        std::fs::remove_file(dir.join("notes.txt")).unwrap();
        let sel = select(&dir.join("src")).await.unwrap();
        assert_eq!(sel.subdir, "src");
        assert_eq!(sel.repo_name(), "shop");
        assert_eq!(
            sel.files,
            [
                ".gitattributes",
                ".gitignore",
                "new file.txt",
                "src/main.sh"
            ]
        );
        let skipped: Vec<(&str, &str)> = sel
            .skipped
            .iter()
            .map(|s| (s.path.as_str(), s.reason.as_str()))
            .collect();
        assert!(skipped.contains(&(".env", "environment file")));
        assert!(skipped.contains(&(".env.example", "environment file")));
        assert!(skipped.contains(&("certs/dev.pem", "may hold a key or password")));
        assert!(skipped.contains(&("private.txt", "ignored by git")));
        assert!(skipped.iter().any(|(p, _)| p.starts_with("inner")));
        // Ignored and untracked files are not even named.
        assert!(!skipped
            .iter()
            .any(|(p, _)| p.contains("target") || p.contains(".log")));
    }

    /// A commit of many files made of a few objects: `widths` entries per
    /// level, the files first.
    async fn same_files(private: &Path, widths: &[usize]) -> String {
        let mut cmd = private_git(private, None);
        cmd.args(["hash-object", "-w", "--stdin"]);
        let mut id = text(git(cmd, Some(vec![b'x'; 1000])).await.unwrap());
        let mut what = "100644 blob";
        for width in widths {
            let list: String = (0..*width)
                .map(|n| format!("{what} {id}\tf{n}\n"))
                .collect();
            let mut cmd = private_git(private, None);
            cmd.arg("mktree");
            id = text(git(cmd, Some(list.into_bytes())).await.unwrap());
            what = "040000 tree";
        }
        let mut cmd = private_git(private, None);
        cmd.args(["commit-tree", &id, "-m", "x"]);
        for who in ["AUTHOR", "COMMITTER"] {
            cmd.env(format!("GIT_{who}_NAME"), "t")
                .env(format!("GIT_{who}_EMAIL"), "t@localhost");
        }
        text(git(cmd, None).await.unwrap())
    }

    /// 100 folders with 200 files each.
    #[cfg(target_os = "macos")]
    pub(crate) async fn wide_commit(private: &Path) -> String {
        ensure_git_dir(private).await.unwrap();
        same_files(private, &[200, 100]).await
    }

    #[tokio::test]
    async fn a_repository_that_points_elsewhere_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let top = tmp.path().canonicalize().unwrap();
        let (dir, other) = (top.join("shop"), top.join("private"));
        repo(&dir);
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("letter.txt"), "x").unwrap();
        // Beside it, and around it.
        for to in [&other, &top] {
            sh_git(&dir, &["config", "core.worktree", to.to_str().unwrap()]);
            let err = select(&dir).await.unwrap_err();
            assert!(err.to_string().contains("point to another folder"), "{err}");
        }
        sh_git(&dir, &["config", "--unset", "core.worktree"]);
        select(&dir.join("src")).await.unwrap();
        // A linked worktree has a `.git` file, and is one.
        let linked = top.join("linked");
        sh_git(&dir, &["worktree", "add", "-q", linked.to_str().unwrap()]);
        assert_eq!(select(&linked).await.unwrap().root, linked);
    }

    /// Eleven folders of ten entries each, all the same object: 122 objects, a
    /// few KB, and more files than any disk holds.
    #[tokio::test]
    async fn the_size_is_that_of_the_files_not_of_the_pack() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, private) = (tmp.path().join("shop"), tmp.path().join("private"));
        repo(&dir);
        let sel = select(&dir).await.unwrap();
        let commit = snapshot(&private, &sel).await.unwrap();
        assert_eq!(unpacked_size(&private, &commit).await.unwrap(), sel.bytes);
        assert!(unpacked_size(&private, &"0".repeat(40)).await.is_err());

        let bomb = same_files(&private, &[10; 11]).await;
        let err = unpacked_size(&private, &bomb).await.unwrap_err();
        assert!(err.to_string().contains("more than one run"), "{err}");
    }

    #[tokio::test]
    async fn a_folder_without_git_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let err = select(tmp.path()).await.unwrap_err();
        assert!(err.to_string().contains("not in a git repository"), "{err}");
        assert!(select(&tmp.path().join("none")).await.is_err());
    }

    #[tokio::test]
    async fn a_snapshot_leaves_the_repository_alone_and_is_incremental() {
        let tmp = tempfile::tempdir().unwrap();
        let (dir, private) = (tmp.path().join("shop"), tmp.path().join("private"));
        repo(&dir);
        let index = std::fs::read(dir.join(".git/index")).unwrap();
        let sel = select(&dir).await.unwrap();
        let one = snapshot(&private, &sel).await.unwrap();
        assert_eq!(
            one,
            snapshot(&private, &sel).await.unwrap(),
            "same files, same commit"
        );
        assert_eq!(index, std::fs::read(dir.join(".git/index")).unwrap());
        assert!(!has_commit(&dir.join(".git"), &one).await);
        // What a git that was ended leaves does not stop the next one.
        for lock in ["index.lock", "refs/otto/head.lock"] {
            std::fs::write(private.join(lock), "").unwrap();
        }
        assert_eq!(one, snapshot(&private, &sel).await.unwrap());

        let file = tmp.path().join("p");
        let blob: String = (0..40_000).map(|i| format!("{}\n", i * 7919)).collect();
        std::fs::write(dir.join("big.txt"), &blob).unwrap();
        let two = snapshot(&private, &select(&dir).await.unwrap())
            .await
            .unwrap();
        let full = pack(&private, &two, None, &file).await.unwrap();
        std::fs::write(dir.join("src/main.sh"), "echo changed\n").unwrap();
        let three = snapshot(&private, &select(&dir).await.unwrap())
            .await
            .unwrap();
        let delta = pack(&private, &three, Some(&two), &file).await.unwrap();
        assert!(
            delta * 20 < full,
            "{delta} of {full}: only the change is sent"
        );
        // A line more in a large file does not send the file.
        std::fs::write(dir.join("big.txt"), format!("{blob}one more\n")).unwrap();
        let four = snapshot(&private, &select(&dir).await.unwrap())
            .await
            .unwrap();
        let line = pack(&private, &four, Some(&three), &file).await.unwrap();
        assert!(line * 20 < full, "{line} of {full}: only the line is sent");
        // A base this side no longer knows is not used.
        let again = pack(&private, &three, Some(&"0".repeat(40)), &file)
            .await
            .unwrap();
        assert!(again > delta);
    }
}
