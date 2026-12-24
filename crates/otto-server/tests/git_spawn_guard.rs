//! S2-11 guard: daemon code outside `otto-git` / `otto-git-cmd` never spawns
//! a bare `git`.
//! A bare `Command::new("git")` skips the hardening every daemon git needs
//! (repo config must not pick a program for the unconfined daemon to run:
//! fsmonitor, hooks) — use `otto_git::LocalGit`, or
//! `otto_git::hardened_command()` / `hardened_std_command()` (or the leaf
//! `otto_git_cmd::` builders they wrap) where LocalGit
//! doesn't fit. Test modules (everything from a file's first `#[cfg(test)]`,
//! and a module's own `tests.rs`) are exempt: they build fixture repos.

use std::path::{Path, PathBuf};

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let p = e.path();
        if p.is_dir() {
            rust_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs")
            && p.file_name().is_some_and(|x| x != "tests.rs")
        {
            out.push(p);
        }
    }
}

/// The file's lines up to its first inline `#[cfg(test)] mod … {` (a
/// `#[cfg(test)] mod x;` declaration does not end production code).
fn production_lines(text: &str) -> Vec<&str> {
    let lines: Vec<&str> = text.lines().collect();
    for (i, l) in lines.iter().enumerate() {
        if l.trim() != "#[cfg(test)]" {
            continue;
        }
        let next = lines[i + 1..]
            .iter()
            .find(|n| !n.trim_start().starts_with("#["));
        if next.is_some_and(|n| n.starts_with("mod ") && n.trim_end().ends_with('{')) {
            return lines[..i].to_vec();
        }
    }
    lines
}

#[test]
fn no_bare_git_spawns() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut files = Vec::new();
    for c in std::fs::read_dir(crates).unwrap().flatten() {
        // The two crates that OWN the hardened builders.
        if c.file_name() == "otto-git" || c.file_name() == "otto-git-cmd" {
            continue;
        }
        rust_files(&c.path().join("src"), &mut files);
    }
    assert!(files.len() > 50, "scanned too few files: {}", files.len());
    let mut hits = Vec::new();
    for f in files {
        if f.display().to_string().ends_with("tests.rs") {
            continue;
        }
        let text = std::fs::read_to_string(&f).unwrap();
        for (i, line) in production_lines(&text).iter().enumerate() {
            if line.contains("Command::new(\"git\")") {
                hits.push(format!("{}:{}", f.display(), i + 1));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "bare git spawns outside otto-git (use otto_git::hardened_command / otto_git_cmd / LocalGit):\n{}",
        hits.join("\n")
    );
}

/// Sibling guard (08-02/08-03): every daemon `git status` carries
/// `--ignore-submodules=dirty`. Without it git runs `status` INSIDE each
/// gitlink's work tree with THAT repo's config, so an agent-planted embedded
/// repo's `filter.<x>.clean` program runs in the unsandboxed daemon (see
/// `otto-git` `DIFF_FORMAT`). A git `status` argv is a `"status"` literal
/// opening an array whose next few lines carry `--porcelain` / `--short` /
/// `--untracked-files`. `otto-git` is exempt (it uses
/// `STATUS_IGNORE_SUBMODULES`), as are test files/modules. Work-tree
/// `git diff` can't be told from a tree-to-tree diff by a line scan, so it
/// is not covered here — add the flag by hand (`otto-git` `DIFF_FORMAT`).
#[test]
fn daemon_git_status_ignores_submodule_dirt() {
    // Known gaps owned by other in-flight work; remove when fixed.
    const ALLOW: &[&str] = &["otto-flows/src/token_opt.rs"];
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut files = Vec::new();
    for c in std::fs::read_dir(crates).unwrap().flatten() {
        if c.file_name() == "otto-git" || c.file_name() == "otto-git-cmd" {
            continue;
        }
        rust_files(&c.path().join("src"), &mut files);
    }
    assert!(files.len() > 50, "scanned too few files: {}", files.len());
    let mut hits = Vec::new();
    for f in files {
        let shown = f.display().to_string();
        if shown.ends_with("tests.rs")
            || shown.contains("/tests/")
            || ALLOW.iter().any(|a| shown.ends_with(a))
        {
            continue;
        }
        let text = std::fs::read_to_string(&f).unwrap();
        let lines = production_lines(&text);
        for (i, line) in lines.iter().enumerate() {
            let t = line.trim();
            if !(line.contains("[\"status\"") || t == "\"status\",") {
                continue;
            }
            let window = lines[i..(i + 8).min(lines.len())].join("\n");
            let is_git_status = ["--porcelain", "--short", "--untracked-files"]
                .iter()
                .any(|m| window.contains(m));
            if is_git_status && !window.contains("--ignore-submodules") {
                hits.push(format!("{shown}:{}", i + 1));
            }
        }
    }
    assert!(
        hits.is_empty(),
        "daemon `git status` without --ignore-submodules=dirty (an agent-planted submodule's filter would run unsandboxed):\n{}",
        hits.join("\n")
    );
}
