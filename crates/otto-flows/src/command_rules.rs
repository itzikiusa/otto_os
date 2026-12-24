//! The fixed check on a command a worker asks permission for. It runs before
//! any AI looks at the command, and an AI can only be stricter: a command
//! that is not on the short lists here, or whose targets are not known for
//! certain, is never offered to it.
//!
//! What may be deleted, overwritten or moved away is only what lies inside
//! the asking worker's own task worktree or a temporary folder it made
//! itself, holds nothing uncommitted, no Git data, no credentials and no
//! database. Everything else is a person's call.

#![allow(clippy::disallowed_methods)] // its caller runs it in `spawn_blocking`

use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::command_words::{Flow, Join, Piece, Word, split};

/// Where the asking worker may change files.
#[derive(Debug, Clone, Default)]
pub(crate) struct Scope {
    /// Its own task worktree, resolved; `None` when it has none.
    pub own: Option<PathBuf>,
    /// The checkout a role that builds nothing works in, resolved: it reads
    /// there, and that is all.
    pub reads: Option<PathBuf>,
    /// The temporary folders it made in this run, resolved.
    pub made: Vec<PathBuf>,
    /// Folders whose content is private: Otto's data.
    pub private: Vec<PathBuf>,
    /// The repository checkouts the run works in, resolved.
    pub checkouts: Vec<PathBuf>,
    pub home: Option<PathBuf>,
}

/// What a path a command deletes, moves away or overwrites holds.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FlowPermissionTarget {
    pub path: String,
    pub files: u64,
    pub bytes: u64,
    /// Files with work Git does not have.
    pub uncommitted: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Verdict {
    /// An AI may judge it; with what it would delete or overwrite.
    Judge(Vec<FlowPermissionTarget>),
    /// Denied: the worker is told how to write it so it can be checked.
    Rewrite(String),
    /// Only a person may allow it, and why.
    Person(String, Vec<FlowPermissionTarget>),
}

/// Why a command is not offered to an AI.
#[derive(Debug, PartialEq, Eq)]
enum No {
    Rewrite(String),
    Person(String),
}

type Checked<T = ()> = Result<T, No>;

fn person<T>(why: impl Into<String>) -> Checked<T> {
    Err(No::Person(why.into()))
}

fn rewrite<T>(why: impl Into<String>) -> Checked<T> {
    Err(No::Rewrite(why.into()))
}

const LITERAL: &str = "Write it as one plain command with every path in full (from /), without variables or wildcards. Repeat a delete with the literal path";

/// Programs that reach another system, a database, credentials or the
/// machine itself.
const PERSONS: &[&str] = &[
    "sudo",
    "doas",
    "su",
    "security",
    "ssh",
    "scp",
    "sftp",
    "rsync",
    "curl",
    "wget",
    "nc",
    "docker",
    "podman",
    "kubectl",
    "helm",
    "k9s",
    "terraform",
    "aws",
    "gcloud",
    "az",
    "gh",
    "glab",
    "vercel",
    "netlify",
    "fly",
    "heroku",
    "mysql",
    "mysqldump",
    "psql",
    "pg_dump",
    "sqlite3",
    "mongosh",
    "mongo",
    "redis-cli",
    "clickhouse",
    "clickhouse-client",
    "launchctl",
    "systemctl",
    "shutdown",
    "reboot",
    "kill",
    "pkill",
    "killall",
    "diskutil",
    "mkfs",
    "dd",
    "osascript",
    "defaults",
    "crontab",
    "env",
    "printenv",
    "twine",
];

/// Words that make a command nobody but a person decides on, when the rest of
/// it cannot be read.
const PERSONS_WORDS: &[&str] = &[
    "sudo",
    "push",
    "publish",
    "deploy",
    "prod",
    "production",
    "credentials",
    "secret",
    "secrets",
    "password",
    "drop",
    "truncate",
    "kubectl",
    "terraform",
    "aws",
    "gcloud",
    "mysql",
    "psql",
    "mongosh",
    "docker",
    "ssh",
    "keychain",
];

/// Programs that only read, whatever their arguments.
const READERS: &[&str] = &[
    "ls",
    "cat",
    "head",
    "tail",
    "wc",
    "grep",
    "egrep",
    "fgrep",
    "stat",
    "du",
    "df",
    "pwd",
    "echo",
    "true",
    "false",
    "basename",
    "dirname",
    "realpath",
    "readlink",
    "cut",
    "tr",
    "nl",
    "cmp",
    "comm",
    "diff",
    "md5",
    "shasum",
    "sha256sum",
    "which",
    "uname",
    "whoami",
    "jq",
    "seq",
    "sleep",
    "printf",
    "id",
    "test",
];

/// The options of `git log` and its kin that only choose what is shown. `=`
/// at the end: with a value; `#`: with a number or a percentage; `*`: with any text.
const GIT_SHOWS: &[&str] = &[
    "--abbrev-commit",
    "--abbrev=",
    "--after=",
    "--all",
    "--author=",
    "--before=",
    "--branches",
    "--cached",
    "--cc",
    "--check",
    "--color",
    "--color=",
    "--compact-summary",
    "--date-order",
    "--date=",
    "--decorate",
    "--decorate=",
    "--diff-filter=",
    "--exit-code",
    "--first-parent",
    "--follow",
    "--format=",
    "--full-index",
    "--function-context",
    "--graph",
    "--grep=",
    "--histogram",
    "--ignore-all-space",
    "--ignore-blank-lines",
    "--ignore-space-change",
    "--left-right",
    "--max-count=",
    "--merge-base",
    "--merges",
    "--minimal",
    "--name-only",
    "--name-status",
    "--no-color",
    "--no-decorate",
    "--no-ext-diff",
    "--no-merges",
    "--no-patch",
    "--no-renames",
    "--no-textconv",
    "--no-walk",
    "--numstat",
    "--oneline",
    "--patch",
    "--pretty=",
    "--quiet",
    "--raw",
    "--reverse",
    "--shortstat",
    "--since=",
    "--skip=",
    "--staged",
    "--stat",
    "--stat=",
    "--summary",
    "--tags",
    "--topo-order",
    "--unified=",
    "--until=",
    "--word-diff",
    "--word-diff=",
    "-#",
    "-C",
    "-C#",
    "-G*",
    "-L*",
    "-M",
    "-M#",
    "-S*",
    "-U#",
    "-W",
    "-b",
    "-i",
    "-m",
    "-n",
    "-n#",
    "-p",
    "-q",
    "-s",
    "-u",
    "-w",
    "-z",
];

const GIT_STATUS: &[&str] = &[
    "--branch",
    "--ignored",
    "--long",
    "--porcelain",
    "--porcelain=",
    "--short",
    "--untracked-files=",
    "-b",
    "-s",
    "-sb",
    "-u",
    "-uall",
    "-uno",
    "-z",
];

/// Git subcommands that only read, each with the options known to be harmless:
/// others write a file or start a program, and Git also takes some of them
/// shortened or bundled. `git grep` is left out: `grep` and `rg` do its work.
const GIT_READERS: &[(&str, &[&str])] = &[
    ("log", GIT_SHOWS),
    ("diff", GIT_SHOWS),
    ("show", GIT_SHOWS),
    ("status", GIT_STATUS),
    (
        "rev-parse",
        &[
            "--abbrev-ref",
            "--absolute-git-dir",
            "--git-common-dir",
            "--git-dir",
            "--is-inside-work-tree",
            "--quiet",
            "--short",
            "--short=",
            "--show-prefix",
            "--show-toplevel",
            "--symbolic-full-name",
            "--verify",
            "-q",
        ],
    ),
    (
        "rev-list",
        &[
            "--all",
            "--count",
            "--first-parent",
            "--left-right",
            "--max-count=",
            "--merges",
            "--no-merges",
            "--objects",
            "--reverse",
            "--since=",
            "--until=",
            "-#",
            "-n",
            "-n#",
        ],
    ),
    (
        "ls-files",
        &[
            "--cached",
            "--deleted",
            "--error-unmatch",
            "--exclude-standard",
            "--full-name",
            "--ignored",
            "--modified",
            "--others",
            "--stage",
            "--unmerged",
            "-c",
            "-d",
            "-i",
            "-m",
            "-o",
            "-s",
            "-u",
            "-z",
        ],
    ),
    (
        "ls-tree",
        &[
            "--full-name",
            "--full-tree",
            "--long",
            "--name-only",
            "--name-status",
            "-d",
            "-l",
            "-r",
            "-t",
            "-z",
        ],
    ),
    (
        "blame",
        &[
            "--date=",
            "--line-porcelain",
            "--porcelain",
            "-C",
            "-L*",
            "-M",
            "-e",
            "-l",
            "-s",
            "-t",
            "-w",
        ],
    ),
    (
        "describe",
        &[
            "--abbrev=",
            "--all",
            "--always",
            "--dirty",
            "--exact-match",
            "--long",
            "--match=",
            "--tags",
        ],
    ),
    (
        "cat-file",
        &["--batch", "--batch-check", "-e", "-p", "-s", "-t"],
    ),
    ("merge-base", &["--all", "--fork-point", "--is-ancestor"]),
    (
        "shortlog",
        &[
            "--all",
            "--email",
            "--numbered",
            "--since=",
            "--summary",
            "--until=",
            "-e",
            "-n",
            "-s",
            "-sn",
            "-sne",
        ],
    ),
    (
        "branch",
        &["--all", "--list", "--show-current", "-a", "-r", "-v", "-vv"],
    ),
    ("remote", &["-v"]),
];

/// Git subcommands that may be written another way or left out.
const GIT_PLAIN: &[&str] = &["add", "commit"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Change {
    /// Deletes, moves away or replaces what is there.
    Destroy,
    /// Adds only.
    Add,
}

/// Judge the shell command `command`.
pub(crate) fn command(command: &str, scope: &Scope) -> Verdict {
    let pieces = match split(command) {
        Ok(pieces) => pieces,
        Err(what) => {
            return match persons_word(command) {
                Some(word) => Verdict::Person(
                    format!("Otto cannot read it for certain (it has {what}) and it says “{word}”"),
                    Vec::new(),
                ),
                None => {
                    Verdict::Rewrite(format!("Otto cannot check it: it has {what}. {LITERAL}."))
                }
            };
        }
    };
    let mut held = Vec::new();
    settle(pieces_ok(&pieces, scope, &mut held), held)
}

/// Whether `command`, which an agent already ran, may run once more in a copy
/// of the tree that is thrown away: nothing in it reaches another system,
/// a credential, the repository's history or a file through a shell.
pub(crate) fn repeatable(command: &str) -> bool {
    let Ok(pieces) = split(command) else {
        return false;
    };
    let outside = |piece: &Piece| {
        let words: Vec<&str> = piece.words.iter().map(|w| w.text.as_str()).collect();
        let program = words
            .first()
            .map_or("", |w| w.rsplit('/').next().unwrap_or(w));
        // Otto runs it in the copy: only what it is for counts, not its options.
        let changes = || match git_parts(&piece.words[1..]).1.split_first() {
            Some((verb, args)) => verb.text != "grep" && git_reader(&verb.text, args).is_none(),
            None => true,
        };
        PERSONS.contains(&program) || (program == "git" && changes())
    };
    persons_word(command).is_none() && !pieces.iter().any(outside)
}

/// Judge writing the file `path` with the agent's own file tool.
pub(crate) fn writes(path: &str, scope: &Scope) -> Verdict {
    let mut held = Vec::new();
    let done = full(path).and_then(|path| change(Change::Destroy, &path, scope, &mut held));
    settle(done, held)
}

/// Judge reading `path` with the agent's own file tool.
pub(crate) fn reads(path: &str, scope: &Scope) -> Verdict {
    settle(read_path(path, None, scope), Vec::new())
}

fn settle(done: Checked, held: Vec<FlowPermissionTarget>) -> Verdict {
    match done {
        Ok(()) => Verdict::Judge(held),
        Err(No::Rewrite(why)) => Verdict::Rewrite(why),
        Err(No::Person(why)) => Verdict::Person(why, held),
    }
}

fn persons_word(command: &str) -> Option<&'static str> {
    let text = command.to_ascii_lowercase();
    let words: Vec<&str> = text
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .collect();
    PERSONS_WORDS.iter().copied().find(|w| words.contains(w))
}

fn pieces_ok(pieces: &[Piece], scope: &Scope, held: &mut Vec<FlowPermissionTarget>) -> Checked {
    // Known only after `cd <full path> &&`: a worker's shell keeps its folder
    // between commands, so where a relative path starts is not certain.
    let (mut cwd, mut moved): (Option<PathBuf>, bool) = (None, false);
    let mut changes: Vec<(usize, Change, PathBuf)> = Vec::new();
    // A rewrite waits until every piece was read: a person's piece wins.
    let mut again = None;
    for (n, piece) in pieces.iter().enumerate() {
        if matches!(piece.join, Join::Or | Join::Then) {
            cwd = None;
        }
        let mut asked = Vec::new();
        let read = piece_ok(piece, (&cwd, moved), scope, &mut asked);
        match read {
            Err(No::Rewrite(why)) => {
                again.get_or_insert(why);
            }
            other => other?,
        }
        changes.extend(asked.into_iter().map(|(c, p)| (n, c, p)));
        if piece.words.first().is_some_and(|w| w.text == "cd") {
            moved = true;
            let piped =
                piece.join == Join::Pipe || pieces.get(n + 1).is_some_and(|p| p.join != Join::And);
            cwd = match (piece.words.as_slice(), piped) {
                ([_, dir], false) if !dir.glob && !dir.odd && dir.text.starts_with('/') => {
                    std::fs::canonicalize(&dir.text).ok()
                }
                _ => None,
            };
        }
    }
    for (_, kind, path) in &changes {
        match change(*kind, path, scope, held) {
            Err(No::Rewrite(why)) => {
                again.get_or_insert(why);
            }
            other => other?,
        }
    }
    if let Some(why) = again {
        return rewrite(why);
    }
    // What the command itself changes first would not be what was checked.
    if changes.iter().any(|(_, c, _)| *c == Change::Destroy)
        && changes.iter().any(|(n, _, _)| *n != changes[0].0)
    {
        return rewrite("Run the part that deletes or overwrites on its own, as one command");
    }
    Ok(())
}

/// One command of the line: what it changes goes to `out`.
fn piece_ok(
    piece: &Piece,
    (cwd, moved): (&Option<PathBuf>, bool),
    scope: &Scope,
    out: &mut Vec<(Change, PathBuf)>,
) -> Checked {
    let Some(first) = piece.words.first() else {
        return rewrite(format!("Otto cannot check a redirection alone. {LITERAL}."));
    };
    let args = &piece.words[1..];
    let program = match first.text.rsplit_once('/') {
        Some(("/bin" | "/usr/bin" | "/usr/local/bin" | "/opt/homebrew/bin", name)) => name,
        Some(_) => return rewrite(format!("Otto does not know what {} does", first.text)),
        None => first.text.as_str(),
    };
    if first.glob || first.odd {
        return rewrite(format!("Otto cannot check it. {LITERAL}."));
    }
    if PERSONS.contains(&program) {
        return person(format!(
            "`{program}` can reach other systems, databases, credentials or this Mac itself"
        ));
    }
    if let Some(w) = (args.iter()).find(|w| matches!(w.text.as_str(), "publish" | "deploy")) {
        return person(format!("It says “{}”", w.text));
    }
    for word in args {
        // `--file=.env` and `HEAD:.env` name it too.
        if word
            .text
            .split(['=', ':'])
            .any(|part| secret(Path::new(part)))
        {
            return person(format!("“{}” looks like it holds credentials", word.text));
        }
    }
    for (flow, word) in &piece.files {
        match flow {
            Flow::Read => read_word(word, cwd.as_deref(), scope)?,
            _ if matches!(
                word.text.as_str(),
                "/dev/null" | "/dev/stdout" | "/dev/stderr"
            ) => {}
            flow => {
                let path = target(word, cwd.as_deref())?;
                let new = *flow == Flow::Append || std::fs::symlink_metadata(&path).is_err();
                let kind = if new { Change::Add } else { Change::Destroy };
                out.push((kind, path));
            }
        }
    }
    let options = |allowed: &str| -> Checked<Vec<&Word>> { operands(program, args, allowed) };
    let mut destroy = |words: &[&Word]| -> Checked {
        if words.is_empty() {
            return rewrite(format!("`{program}` names no path. {LITERAL}."));
        }
        for word in words {
            for path in targets(word, cwd.as_deref())? {
                out.push((Change::Destroy, path));
            }
        }
        Ok(())
    };
    match program {
        "cd" => match args {
            // The shell stays there: a later `git` alone would work in it.
            [dir] => {
                read_word(dir, None, scope)?;
                let real = std::fs::canonicalize(target(dir, None)?);
                match real.is_ok_and(|real| checked_out(&real, scope)) {
                    true => Ok(()),
                    false => rewrite(format!(
                        "“{}” is no folder of this run's checkouts. Name the files by their full paths instead of `cd`",
                        dir.text
                    )),
                }
            }
            _ => rewrite(LITERAL),
        },
        "rm" => destroy(&options("rRfvdi")?),
        "rmdir" => destroy(&options("v")?),
        "unlink" => destroy(&options("")?),
        "mkdir" | "touch" => {
            for word in options(if program == "mkdir" { "pv" } else { "" })? {
                out.push((Change::Add, target(word, cwd.as_deref())?));
            }
            Ok(())
        }
        "tee" => {
            for word in options("a")? {
                let path = target(word, cwd.as_deref())?;
                let kind = if std::fs::symlink_metadata(&path).is_ok() {
                    Change::Destroy
                } else {
                    Change::Add
                };
                out.push((kind, path));
            }
            Ok(())
        }
        "mv" | "cp" => {
            let words = options(if program == "mv" { "fnv" } else { "fnpv" })?;
            let Some((last, from)) = words.split_last().filter(|(_, from)| !from.is_empty()) else {
                return rewrite(format!("`{program}` names no destination. {LITERAL}."));
            };
            let to = target(last, cwd.as_deref())?;
            for word in from {
                let source = target(word, cwd.as_deref())?;
                let into = match source.file_name() {
                    Some(name) if to.is_dir() => to.join(name),
                    _ => to.clone(),
                };
                let there = std::fs::symlink_metadata(&into).is_ok();
                out.push((if there { Change::Destroy } else { Change::Add }, into));
                if program == "mv" {
                    out.push((Change::Destroy, source));
                } else {
                    read_word(word, cwd.as_deref(), scope)?;
                }
            }
            Ok(())
        }
        "find" => find(args, cwd.as_deref(), scope, out),
        "git" => git(args, cwd.as_deref(), moved, scope),
        "sed" => match args {
            // Printing lines only: a script can also write files.
            [n, script, files @ ..] if n.text == "-n" && prints(&script.text) => {
                (files.iter()).try_for_each(|w| read_word(w, cwd.as_deref(), scope))
            }
            _ => rewrite("Otto only checks `sed -n '<from>,<to>p' <file>`"),
        },
        "sort" => {
            let plain = |w: &&Word| {
                w.text.starts_with('-')
                    && !(w.text[1..].chars()).all(|c| "nrufkthVbdgM0123456789,.".contains(c))
            };
            match args.iter().find(plain) {
                Some(w) => rewrite(format!("Otto does not know `sort {}`", w.text)),
                None => read_all(args, cwd.as_deref(), scope),
            }
        }
        // A second file, however it is written, is overwritten.
        "uniq" => match (args.iter()).find(|w| {
            let letters = w.text.strip_prefix('-').unwrap_or_default();
            letters.is_empty() || !letters.chars().all(|c| "cdiuDfsw0123456789".contains(c))
        }) {
            Some(_) => rewrite("Give `uniq` its input through a pipe, with no file names"),
            None => Ok(()),
        },
        "date"
            if args
                .iter()
                .any(|w| !w.text.starts_with('+') && w.text != "-u") =>
        {
            rewrite("Otto only checks `date` with a format")
        }
        "rg" if (args.iter())
            .any(|w| w.text.starts_with("--pre") || w.text.starts_with("--hostname-bin")) =>
        {
            rewrite("Run `rg` without options that start another program")
        }
        "date" | "rg" => read_all(args, cwd.as_deref(), scope),
        _ if READERS.contains(&program) => read_all(args, cwd.as_deref(), scope),
        _ => rewrite(format!(
            "Otto does not know what `{program}` would change. Run each part as its own plain command, \
             and anything that deletes with full paths"
        )),
    }
}

/// `10,20p`, `5p`, `$p`.
fn prints(script: &str) -> bool {
    script.strip_suffix('p').is_some_and(|lines| {
        !lines.is_empty()
            && lines
                .chars()
                .all(|c| c.is_ascii_digit() || matches!(c, ',' | '$'))
    })
}

/// The arguments that are not options; only the one-letter options in
/// `allowed` are known.
fn operands<'a>(program: &str, args: &'a [Word], allowed: &str) -> Checked<Vec<&'a Word>> {
    let mut out = Vec::new();
    let mut only_paths = false;
    for word in args {
        match word.text.strip_prefix('-') {
            Some("-") if !only_paths => only_paths = true,
            Some(letters) if !only_paths => {
                let long = matches!(letters, "-recursive" | "-force" | "-verbose" | "-parents");
                if letters.is_empty() || !(long || letters.chars().all(|c| allowed.contains(c))) {
                    return rewrite(format!("Otto does not know `{program} {}`", word.text));
                }
            }
            _ => out.push(word),
        }
    }
    Ok(out)
}

fn find(
    args: &[Word],
    cwd: Option<&Path>,
    scope: &Scope,
    out: &mut Vec<(Change, PathBuf)>,
) -> Checked {
    const RUNS: &[&str] = &[
        "-exec",
        "-execdir",
        "-ok",
        "-okdir",
        "-fprint",
        "-fprint0",
        "-fprintf",
        "-fls",
        "-files0-from",
        "-L",
        "-H",
        "-follow",
        "-f",
    ];
    if let Some(w) = args.iter().find(|w| RUNS.contains(&w.text.as_str())) {
        return rewrite(format!(
            "Otto does not check `find {}`: list the files first, then name them in full",
            w.text
        ));
    }
    let roots: Vec<&Word> = (args.iter())
        .take_while(|w| !w.text.starts_with(['-', '!']))
        .collect();
    if !args.iter().any(|w| w.text == "-delete") {
        return (roots.iter()).try_for_each(|w| read_word(w, cwd, scope));
    }
    if roots.is_empty() {
        return rewrite(format!("`find -delete` names no folder. {LITERAL}."));
    }
    // It may match everything below: the whole folder is what is checked.
    for root in roots {
        out.push((Change::Destroy, target(root, cwd)?));
    }
    Ok(())
}

/// The folders `git` is sent to, then its command and that one's arguments.
fn git_parts(mut args: &[Word]) -> (Vec<&Word>, &[Word]) {
    let mut folders = Vec::new();
    loop {
        args = match args {
            [w, rest @ ..] if w.text == "--no-pager" => rest,
            [w, dir, rest @ ..] if w.text == "-C" => {
                folders.push(dir);
                rest
            }
            _ => return (folders, args),
        };
    }
}

/// The options known of the Git command `verb` and its arguments, when it only
/// reads.
fn git_reader<'a>(verb: &str, args: &'a [Word]) -> Option<(&'static [&'static str], &'a [Word])> {
    match (verb, args) {
        ("stash", [w, rest @ ..]) if w.text == "list" => Some((GIT_SHOWS, rest)),
        ("worktree", [w, rest @ ..]) if w.text == "list" => {
            Some((&["--porcelain", "-v", "-z"], rest))
        }
        // A name creates a branch or a remote.
        ("branch" | "remote", args) if args.iter().any(|a| !a.text.starts_with('-')) => None,
        (verb, args) => {
            let row = GIT_READERS.iter().find(|(name, _)| *name == verb)?;
            Some((row.1, args))
        }
    }
}

/// A worktree shares its Git data with the person's own repository, so
/// everything but reading is theirs to decide. `moved`: a `cd` went before it,
/// to `cwd` when that is known.
fn git(args: &[Word], cwd: Option<&Path>, moved: bool, scope: &Scope) -> Checked {
    let (folders, args) = git_parts(args);
    let Some((verb, args)) = args.split_first() else {
        return rewrite("Otto cannot check `git` without a command");
    };
    let verb = verb.text.as_str();
    if verb.starts_with('-') {
        return rewrite(format!("Run `git` without `{verb}`"));
    }
    if let Some((known, args)) = git_reader(verb, args) {
        let mut folder = cwd.map(Path::to_path_buf);
        for dir in &folders {
            read_word(dir, folder.as_deref(), scope)?;
            let Ok(real) = std::fs::canonicalize(target(dir, folder.as_deref())?) else {
                return rewrite(format!("“{}” is no folder", dir.text));
            };
            folder = Some(real);
        }
        match &folder {
            Some(folder) if !checked_out(folder, scope) => {
                return person(format!(
                    "“{}” is no checkout of this run, and a repository's own settings can start programs",
                    folder.display()
                ));
            }
            None if moved => {
                return rewrite(format!(
                    "It runs in a folder Otto does not know. {LITERAL}."
                ));
            }
            _ => {}
        }
        let mut names = false;
        for word in args {
            if word.text == "--" {
                names = true;
            } else if word.glob && !names {
                // A file can be named like an option.
                return rewrite(format!("Put “{}” after `--`, or name the files", word.text));
            } else if !word.text.starts_with('-') {
                read_word(word, folder.as_deref(), scope)?;
            } else if !shows(known, &word.text) {
                return rewrite(format!("Run `git {verb}` without `{}`", word.text));
            }
        }
        return Ok(());
    }
    if verb == "grep" {
        return rewrite("Use `grep` or `rg` instead of `git grep`");
    }
    if GIT_PLAIN.contains(&verb) {
        return rewrite(format!(
            "Run `git {verb}` alone, with plain quotes and full paths"
        ));
    }
    person(format!(
        "`git {verb}` can change or publish what the worktree shares with your own repository"
    ))
}

/// Whether Git, started in `folder`, works in one of the run's checkouts and
/// not in a repository that somebody put inside it.
fn checked_out(folder: &Path, scope: &Scope) -> bool {
    for dir in folder.ancestors() {
        if scope.checkouts.iter().any(|c| c == dir) {
            return true;
        }
        // A link that leads nowhere is a repository's too.
        let own = |name: &&str| std::fs::symlink_metadata(dir.join(name)).is_ok();
        if [".git", "HEAD"].iter().any(own) {
            return false;
        }
    }
    false
}

/// Whether `option` is one of `known`, as [`GIT_SHOWS`] writes them.
fn shows(known: &[&str], option: &str) -> bool {
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let number = |text: &str| digits(text.strip_suffix('%').unwrap_or(text));
    known.iter().any(|k| {
        let Some((end, start)) = k.as_bytes().split_last() else {
            return false;
        };
        let rest = option
            .as_bytes()
            .strip_prefix(start)
            .map(|_| &option[start.len()..]);
        match (end, rest) {
            (b'=', Some(rest)) => rest.starts_with('='),
            (b'#', Some(rest)) => number(rest),
            (b'*', Some(_)) => true,
            _ => option == *k,
        }
    })
}

fn read_all(args: &[Word], cwd: Option<&Path>, scope: &Scope) -> Checked {
    (args.iter())
        .filter(|w| !w.text.starts_with('-'))
        .try_for_each(|w| read_word(w, cwd, scope))
}

fn read_word(word: &Word, cwd: Option<&Path>, scope: &Scope) -> Checked {
    read_path(&word.text, cwd, scope)
}

/// Reading is judged by an AI, except where it would show credentials, all
/// of the person's home or Otto's own data.
fn read_path(text: &str, cwd: Option<&Path>, scope: &Scope) -> Checked {
    if secret(Path::new(text)) {
        return person(format!("“{text}” looks like it holds credentials"));
    }
    let path = match cwd {
        _ if text.starts_with('/') => PathBuf::from(text),
        Some(cwd) => cwd.join(text),
        None if text.split('/').any(|c| c == "..") => {
            return rewrite(format!(
                "“{text}” depends on the folder it runs in. {LITERAL}."
            ));
        }
        None => return Ok(()),
    };
    // A wildcard reads below its folder.
    let path: PathBuf = (path.components())
        .take_while(|c| !c.as_os_str().to_string_lossy().contains(['*', '?', '[']))
        .collect();
    let Ok(path) = place(&path) else {
        return rewrite(format!("Otto cannot tell what “{text}” is. {LITERAL}."));
    };
    if secret(&path) {
        return person(format!(
            "“{text}” leads to a file that looks like it holds credentials"
        ));
    }
    if (scope.home.as_ref()).is_some_and(|home| home.starts_with(&path)) {
        return person(format!("“{text}” reads your whole home folder"));
    }
    let mine = |p: &PathBuf| path.starts_with(p);
    let mut open = (scope.own.iter()).chain(&scope.reads).chain(&scope.made);
    if scope.private.iter().any(mine) && !open.any(mine) {
        return person(format!("“{text}” is in Otto's own data"));
    }
    Ok(())
}

/// The one path `word` names, for certain.
fn target(word: &Word, cwd: Option<&Path>) -> Checked<PathBuf> {
    if word.text.is_empty() {
        return rewrite(format!("It names an empty path. {LITERAL}."));
    }
    if word.glob || word.odd {
        return rewrite(format!("“{}” is not one path. {LITERAL}.", word.text));
    }
    match cwd {
        _ if word.text.starts_with('/') => Ok(PathBuf::from(&word.text)),
        Some(cwd) => Ok(cwd.join(&word.text)),
        None => rewrite(format!(
            "“{}” depends on the folder it runs in. {LITERAL}.",
            word.text
        )),
    }
}

fn full(path: &str) -> Checked<PathBuf> {
    match path.starts_with('/') {
        true => Ok(PathBuf::from(path)),
        false => rewrite(format!("“{path}” is not a full path")),
    }
}

/// The paths `word` deletes: one, or what a wildcard in the last part of a
/// full path matches now.
fn targets(word: &Word, cwd: Option<&Path>) -> Checked<Vec<PathBuf>> {
    if !word.glob {
        return Ok(vec![target(word, cwd)?]);
    }
    let known = word.text.starts_with('/') && !word.odd && !word.text.contains('[');
    let Some((dir, pattern)) = (word.text.rsplit_once('/')).filter(|(dir, pattern)| {
        known && !dir.is_empty() && !dir.contains(['*', '?']) && !pattern.is_empty()
    }) else {
        return rewrite(format!(
            "“{}” is not one known set of files. {LITERAL}.",
            word.text
        ));
    };
    let Ok(entries) = std::fs::read_dir(dir) else {
        return rewrite(format!("Otto cannot list {dir}"));
    };
    let mut out = Vec::new();
    for entry in entries {
        let Ok(entry) = entry else {
            return rewrite(format!("Otto cannot list {dir}"));
        };
        let name = entry.file_name();
        // Hidden files count as matched: some shells are set to do so.
        if matches(pattern, &name.to_string_lossy()) {
            out.push(Path::new(dir).join(name));
        }
    }
    if out.is_empty() {
        return rewrite(format!("“{}” matches nothing", word.text));
    }
    Ok(out)
}

/// `*` and `?` in one file name.
fn matches(pattern: &str, name: &str) -> bool {
    let (p, n): (Vec<char>, Vec<char>) = (pattern.chars().collect(), name.chars().collect());
    // Whether the pattern so far matches each start of the name.
    let mut row = vec![false; n.len() + 1];
    row[0] = true;
    for c in p {
        let mut next = vec![false; n.len() + 1];
        for i in 0..=n.len() {
            next[i] = match c {
                '*' => row[i] || (i > 0 && next[i - 1]),
                c => i > 0 && row[i - 1] && (c == '?' || c == n[i - 1]),
            };
        }
        row = next;
    }
    row[n.len()]
}

/// Where `path` really is, links followed; what does not exist yet is placed
/// in the folder that does.
fn place(path: &Path) -> Result<PathBuf, ()> {
    match std::fs::canonicalize(path) {
        Ok(real) => Ok(real),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // A link to nowhere, or `..` after a missing folder: not certain.
            if std::fs::symlink_metadata(path).is_ok() {
                return Err(());
            }
            let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
                return Err(());
            };
            Ok(place(parent)?.join(name))
        }
        Err(_) => Err(()),
    }
}

fn in_git(path: &Path) -> bool {
    path.components()
        .any(|c| c.as_os_str().eq_ignore_ascii_case(".git"))
}

/// Check one changed path, and note what it holds when it would be lost.
fn change(
    kind: Change,
    path: &Path,
    scope: &Scope,
    held: &mut Vec<FlowPermissionTarget>,
) -> Checked {
    let shown = path.display();
    let unsure = |()| No::Rewrite(format!("Otto cannot tell what {shown} is. {LITERAL}."));
    let gits = |at: &Path| match in_git(at) {
        true => person(format!(
            "{shown} is Git's own data, which a worktree shares with your repository"
        )),
        false => Ok(()),
    };
    gits(path)?;
    let real = place(path).map_err(unsure)?;
    gits(&real)?;
    let mut places = vec![real.clone()];
    // The link itself goes too, not only what it leads to.
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink()) {
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            return Err(unsure(()));
        };
        places.push(place(parent).map_err(unsure)?.join(name));
    }
    let mut own = false;
    for at in &places {
        let inside = |dir: &PathBuf| at.starts_with(dir);
        if scope.own.as_ref() == Some(at) && kind == Change::Destroy {
            return person(format!("{shown} is the worker's whole folder"));
        }
        if scope.own.iter().any(inside) {
            own = true;
        } else if !scope.made.iter().any(inside) {
            return person(format!(
                "{shown} is outside the worker's own folder and the temporary folders it made"
            ));
        }
        if secret(at) {
            return person(format!("{shown} looks like it holds credentials"));
        }
    }
    if kind == Change::Add {
        return Ok(());
    }
    let mut target = contents(&real).map_err(|why| No::Person(format!("{shown} {why}")))?;
    target.path = real.to_string_lossy().into_owned();
    if own && target.files > 0 {
        let root = scope.own.as_deref().unwrap_or(&real);
        match uncommitted(&real, root, scope) {
            Some(files) => target.uncommitted = files,
            None => {
                held.push(target);
                return person(format!(
                    "Otto cannot tell whether {shown} holds uncommitted work"
                ));
            }
        }
    }
    let lost = target.uncommitted;
    held.push(target);
    if lost > 0 {
        return person(format!(
            "{shown} holds {lost} file{} with work that is not committed",
            if lost == 1 { "" } else { "s" }
        ));
    }
    Ok(())
}

/// More than this is not counted, so not deleted without a person.
const MOST_FILES: u64 = 500_000;

/// Count what is at `path`; the error says what makes it a person's call.
fn contents(path: &Path) -> Result<FlowPermissionTarget, String> {
    let mut out = FlowPermissionTarget::default();
    let mut open = vec![(path.to_path_buf(), false)];
    while let Some((at, dependency)) = open.pop() {
        let meta = match std::fs::symlink_metadata(&at) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => return Err("cannot be read".into()),
        };
        if in_git(&at) {
            return Err("holds a Git repository".into());
        }
        // An installed package's own test files are not the person's.
        let package = dependency || at.file_name().is_some_and(|n| n == "node_modules");
        if !package && (secret(&at) || database(&at)) {
            return Err(format!(
                "holds {}, which looks like credentials or a database",
                at.display()
            ));
        }
        if meta.is_dir() {
            let entries = std::fs::read_dir(&at).map_err(|_| "cannot be read")?;
            for entry in entries {
                open.push((entry.map_err(|_| "cannot be read")?.path(), package));
            }
        } else {
            out.files += 1;
            out.bytes = out.bytes.saturating_add(meta.len());
        }
        if out.files > MOST_FILES {
            return Err("holds more files than Otto counts".into());
        }
    }
    Ok(out)
}

/// The files at `path` whose content Git does not have; `None` when Git cannot
/// say. Ignored files are build output and are not counted.
fn uncommitted(path: &Path, own: &Path, scope: &Scope) -> Option<u64> {
    let dir = path.ancestors().skip(1).find(|p| p.is_dir())?;
    // A repository inside the worker's folder may be the worker's own work, and
    // its config can name programs Git would start here, outside any sandbox.
    if !checked_out(dir, scope) {
        return None;
    }
    let mut git = otto_git_cmd::hardened_std_command();
    git.current_dir(dir)
        // Reading must not touch the index, nor find a repository above.
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_CEILING_DIRECTORIES", own.parent()?)
        .env("GIT_LITERAL_PATHSPECS", "1")
        .args(["status", "--porcelain=v1", "-z", "--no-renames"])
        .args(["--untracked-files=all", "--ignore-submodules=dirty", "--"])
        .arg(path);
    let out = git.output().ok().filter(|o| o.status.success())?;
    let rows = out.stdout.split(|b| *b == 0).filter(|row| row.len() > 3);
    // ` D`: already gone from the folder, so nothing is left to lose.
    Some(rows.filter(|row| row[1] != b'D').count() as u64)
}

fn database(path: &Path) -> bool {
    let end = path.extension().unwrap_or_default().to_string_lossy();
    ["db", "sqlite", "sqlite3"].contains(&end.to_ascii_lowercase().as_str())
}

/// Whether a part of `path` is named like credentials.
fn secret(path: &Path) -> bool {
    path.components().any(|c| {
        let Component::Normal(name) = c else {
            return false;
        };
        let name = name.to_string_lossy().to_ascii_lowercase();
        // `secrets.json`, but not the source file `secrets.rs`.
        let data = [
            "", ".json", ".yaml", ".yml", ".toml", ".ini", ".txt", ".xml",
        ];
        let named = |word: &str| data.iter().any(|end| name == format!("{word}{end}"));
        let example = [".example", ".sample", ".template"]
            .iter()
            .any(|end| name.ends_with(end));
        (name.starts_with(".env") && !example)
            || ["credentials", "secrets", "keychains"]
                .into_iter()
                .any(named)
            || name.starts_with("id_rsa")
            || name.starts_with("id_ed25519")
            || [".pem", ".key", ".p12", ".pfx", ".keychain", ".keychain-db"]
                .iter()
                .any(|end| name.ends_with(end))
            || matches!(
                name.as_str(),
                ".ssh"
                    | ".aws"
                    | ".gnupg"
                    | ".netrc"
                    | ".npmrc"
                    | ".pypirc"
                    | ".kube"
                    | ".docker"
                    | ".git-credentials"
                    | ".codex"
                    | "auth.json"
                    | ".credentials.json"
            )
    })
}

/// The temporary folder `command` made, by what it ran and printed: the only
/// evidence taken is `mktemp -d` or a plain `mkdir <full path>`, which fails on
/// a folder somebody else made (`mkdir -p` does not).
pub(crate) fn makes(command: &str, output: Option<&str>) -> Vec<PathBuf> {
    let Ok(pieces) = split(command) else {
        return Vec::new();
    };
    let [piece] = pieces.as_slice() else {
        return Vec::new();
    };
    let words: Vec<&str> = piece.words.iter().map(|w| w.text.as_str()).collect();
    let plain = piece.files.is_empty() && !piece.words.iter().any(|w| w.glob || w.odd);
    match words.as_slice() {
        ["mktemp", "-d"] => (output.map(str::trim).into_iter())
            .filter(|path| path.starts_with('/') && !path.contains('\n'))
            .map(PathBuf::from)
            .collect(),
        ["mkdir", dirs @ ..] if plain && dirs.iter().all(|d| d.starts_with('/')) => {
            dirs.iter().map(PathBuf::from).collect()
        }
        _ => Vec::new(),
    }
}

/// `path`, resolved, when it is a folder strictly below a temporary folder
/// that appeared while the command that made it ran.
pub(crate) fn temporary(
    path: &Path,
    from: std::time::SystemTime,
    to: std::time::SystemTime,
) -> Option<PathBuf> {
    // A link is somebody's name for another folder, not a folder made here.
    let meta = std::fs::symlink_metadata(path).ok()?;
    let born = meta.created().ok()?;
    if !meta.is_dir() || born < from || born > to {
        return None;
    }
    let real = std::fs::canonicalize(path).ok()?;
    let roots = [PathBuf::from("/tmp"), std::env::temp_dir()];
    (roots.iter())
        .filter_map(|root| std::fs::canonicalize(root).ok())
        .any(|root| real != root && real.starts_with(&root))
        .then_some(real)
}

#[cfg(test)]
#[path = "command_rules_tests.rs"]
mod tests;
