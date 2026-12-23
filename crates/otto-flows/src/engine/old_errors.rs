//! Errors that were there before a task: a failing command is compared with
//! its run on the task's base, and only lines that are new count.

use std::collections::HashMap;
use std::path::Path;

use chrono::Utc;
use otto_core::Result;

use super::check_runner::Ran;
use super::review::{command_folder, command_matches_any_evidence_in, resource_args};
use super::{CheckDraft, Stage, at};
use crate::executor::ObservedCommand;
use crate::token_opt::{clip, is_owned, tree};
use crate::types::*;

/// The source of the check that a skill's command shows no new errors.
pub(super) const OLD_ERRORS: &str = "old-errors";
/// How many output lines of a failed command are kept to compare.
const MAX_LINES: usize = 5_000;

/// The lines of a failed command's whole output, for [`compare`]. `cwd` is
/// left out of them, so two checkouts say the same.
pub(super) fn lines(output: &str, cwd: &str) -> Vec<String> {
    let real = std::fs::canonicalize(cwd).ok();
    let real = real.as_ref().map(|p| p.to_string_lossy());
    (output.lines())
        .map(|line| {
            let mut line = line.to_string();
            for folder in [real.as_deref(), Some(cwd)].into_iter().flatten() {
                line = line.replace(&format!("{folder}/"), "").replace(folder, ".");
            }
            line.trim().to_string()
        })
        .filter(|line| !line.is_empty() && !passes(line))
        .take(MAX_LINES)
        .collect()
}

/// A line that says something passed: a new one is no error.
fn passes(line: &str) -> bool {
    let first = line.split_whitespace().next().unwrap_or_default();
    matches!(first, "ok" | "PASS" | "===" | "✓" | "✔" | "?")
        || line.starts_with("--- PASS")
        || line.ends_with(" ... ok")
        || line.ends_with(" ... ignored")
}

/// Where the error is moves with the lines around it, and times differ.
fn words(line: &str) -> String {
    let mut text = String::with_capacity(line.len());
    let mut rest = line.chars().peekable();
    let mut number = false;
    while let Some(c) = rest.next() {
        let decimal = number && c == '.' && rest.peek().is_some_and(|next| next.is_ascii_digit());
        number = c.is_ascii_digit() || decimal;
        if !number {
            text.push(c);
        }
    }
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The file an error line points at: `a/b.go:12:5` or `a/b.ts(12,5)`.
fn file(line: &str) -> Option<String> {
    line.split_whitespace().find_map(|word| {
        let word = word.trim_start_matches(['(', '[', '"', '\'', '`']);
        let (path, rest) = word.split_once([':', '('])?;
        (path.contains('.') && rest.starts_with(|c: char| c.is_ascii_digit()))
            .then(|| path.trim_start_matches("./").to_string())
    })
}

/// A failure now against the one on the base.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Errors {
    pub(super) before: usize,
    pub(super) now: usize,
    pub(super) new: Vec<String>,
    /// The files its lines point at.
    pub(super) files: Vec<String>,
}

impl Errors {
    pub(super) fn counts(&self) -> String {
        format!(
            "{} error line(s) before, {} now, {}",
            self.before,
            self.now,
            match self.new.len() {
                0 => "none new".to_string(),
                n => format!("{n} new"),
            }
        )
    }

    /// Errors no task that owns `owned` could mend: they point at files, and
    /// at none of its own.
    pub(super) fn elsewhere(&self, owned: &[String]) -> bool {
        !self.files.is_empty() && !self.files.iter().any(|f| is_owned(f, owned))
    }
}

/// `None` when the two cannot be compared: one did not fail by itself, ended
/// another way, said nothing or said more than was kept.
pub(super) fn compare(now: &Ran, before: &Ran) -> Option<Errors> {
    if now.passed || before.passed || now.exit_code != before.exit_code {
        return None;
    }
    let (ours, theirs) = (now.lines.as_ref()?, before.lines.as_ref()?);
    if ours.is_empty() || ours.len() >= MAX_LINES || theirs.len() >= MAX_LINES {
        return None;
    }
    let mut old: HashMap<String, usize> = HashMap::new();
    for line in theirs {
        *old.entry(words(line)).or_default() += 1;
    }
    let mut new = Vec::new();
    for line in ours {
        match old.get_mut(&words(line)).filter(|n| **n > 0) {
            Some(left) => *left -= 1,
            None => new.push(line.clone()),
        }
    }
    let mut files: Vec<String> = ours.iter().filter_map(|l| file(l)).collect();
    files.sort();
    files.dedup();
    Some(Errors {
        before: theirs.len(),
        now: ours.len(),
        new,
        files,
    })
}

/// A command that runs on whatever tree it is started in and reaches nothing
/// else: naming another place, it would answer the same for every tree.
fn in_place(command: &str) -> bool {
    let inside = |arg: &str| {
        let path = arg.rsplit('=').next().unwrap_or(arg);
        !path.starts_with(['/', '~']) && !path.split('/').any(|part| part == "..")
    };
    crate::command_rules::repeatable(command)
        && resource_args(command).is_some_and(|(argv, _)| argv.iter().skip(1).all(|a| inside(a)))
        && (!command.starts_with("cd ") || command_folder(command).is_some())
}

fn command_check(command: &str) -> CheckDraft {
    CheckDraft {
        title: format!("No new errors from {}", clip(command, 80)),
        kind: "command".into(),
        priority: "medium".into(),
        command: Some(command.to_string()),
        ..CheckDraft::default()
    }
}

/// What the comparison of a task's failed skill checks says.
#[derive(Default)]
pub(super) struct SkillErrors {
    /// The errors the task added, for the worker.
    pub(super) added: String,
    /// The commands whose errors are all old, with both counts.
    pub(super) old: Vec<(String, String)>,
}

impl Stage<'_> {
    /// Settle the failed skill checks of `task` whose command shows only
    /// errors that its base `base` has too. The command is one the worker
    /// ran itself (`seen`) in `cwd` of its `checkout`, that deletes nothing
    /// and reaches nothing outside. `None` when the run stopped.
    pub(super) async fn old_skill_errors(
        &self,
        task: &mut ThreadFlowTask,
        seen: &[ObservedCommand],
        key: &str,
        (checkout, cwd): (&Path, &Path),
        base: &str,
    ) -> Result<Option<SkillErrors>> {
        let mut out = SkillErrors::default();
        let rel = (self.repo.holding(&task.owned_files)).map_or("", |(rel, _)| rel);
        let worker = at(checkout, rel);
        let failed: Vec<String> = (seen.iter().filter(|s| !s.passed))
            .map(|s| s.command.clone())
            .collect();
        for check in &mut task.skill_checks {
            let Some(command) = (check.command.as_deref())
                .map(str::trim)
                .filter(|_| check.passed == Some(false))
                .filter(|c| in_place(c))
                .filter(|c| command_matches_any_evidence_in(c, &failed, Some(cwd), Some(checkout)))
            else {
                continue;
            };
            let Some(row) = self.check(command_check(command), Vec::new(), 0) else {
                continue;
            };
            let mut runs = Vec::new();
            for (name, tree) in [("base", base.to_string()), ("now", tree(&worker).await?)] {
                let folder =
                    (self.service.worktrees.join(&self.run.id)).join(format!("skill-{name}-{key}"));
                let stamp = self.stamp_with(rel, tree).await?;
                let heavy = super::scheduling::shared(&row, true);
                let ran = self.on_tree(&stamp, &folder, command, heavy).await;
                self.remove_workspace(&folder).await;
                self.mark(
                    &format!("checkout-ready-{}", folder.display()),
                    serde_json::Value::Null,
                )
                .await?;
                if !self.live(&self.service.store.snapshot(&self.run.id).await?) {
                    return Ok(None);
                }
                runs.extend(ran?);
            }
            let [before, now] = runs.as_slice() else {
                continue;
            };
            let Some(errors) = compare(now, before) else {
                continue;
            };
            if !errors.new.is_empty() {
                out.added.push_str(&format!(
                    "\nErrors of `{command}` that the task's base does not have ({}):\n{}",
                    errors.counts(),
                    clip(&errors.new.join("\n"), 4_000)
                ));
                continue;
            }
            let counts = errors.counts();
            check.passed = Some(true);
            check.detail = Some(format!(
                "Only errors from before this task: {counts}. {}",
                check.detail.as_deref().unwrap_or_default()
            ));
            out.old.push((command.to_string(), counts));
        }
        Ok(Some(out))
    }

    /// Hand `old` errors of `skill` commands to Verify: a check that the
    /// whole change adds none. A run without a checklist keeps its build gate.
    pub(super) fn check_old_errors(&self, snap: &mut FlowRunSnapshot, old: &[(String, String)]) {
        for (command, counts) in old {
            if snap.checks.is_empty()
                || (snap.checks.iter())
                    .any(|c| c.source == OLD_ERRORS && c.command.as_ref() == Some(command))
            {
                continue;
            }
            let draft = CheckDraft {
                detail: format!(
                    "It failed before the task too ({counts} when the task was built). Only errors the starting tree does not have count."
                ),
                expect: "no error that the starting tree does not have".into(),
                ..command_check(command)
            };
            let seq = snap.checks.iter().map(|c| c.seq).max().unwrap_or(0) + 1;
            if let Some(mut check) = self.check(draft, Vec::new(), seq) {
                check.source = OLD_ERRORS.into();
                check.created_at = Utc::now();
                snap.checks.push(check);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed(text: &str) -> Ran {
        Ran {
            exit_code: Some(1),
            lines: Some(lines(text, "/tmp/x")),
            ..Ran::default()
        }
    }

    #[test]
    fn moved_errors_are_old_and_an_added_one_is_new() {
        let base = failed("a/b.go:10:2: unused x\na/b.go:12:2: unused x\n2 issues in 0.3s");
        let moved =
            "/tmp/x/a/b.go:15:2: unused x\na/b.go:17:2: unused x\nok  new/pkg 0.1s\n2 issues in 1s";
        let same = compare(&failed(moved), &base).unwrap();
        assert_eq!((same.before, same.now), (3, 3));
        assert!(same.new.is_empty(), "{same:?}");
        assert_eq!(same.files, ["a/b.go"]);
        assert!(same.elsewhere(&["c".into()]) && !same.elsewhere(&["a".into()]));
        // The same words once more, or other words.
        let more = compare(&failed(&format!("{moved}\na/b.go:30:2: unused x")), &base).unwrap();
        assert_eq!(more.new, ["a/b.go:30:2: unused x"]);
        let other = compare(&failed("c.go:1:1: shadowed\n1 issues in 1s"), &base).unwrap();
        assert_eq!(other.new, ["c.go:1:1: shadowed"]);
    }

    #[test]
    fn only_a_command_that_stays_in_its_tree_runs_again() {
        for command in [
            "golangci-lint run ./...",
            "sh scripts/lint.sh",
            "cd ui && npm run lint",
        ] {
            assert!(in_place(command), "{command}");
        }
        for command in [
            "golangci-lint run /work/tree/...",
            "golangci-lint run ../other",
            "lint --config=~/lint.yml",
            "cd /work/tree && golangci-lint run",
            "golangci-lint run | tail",
            "git push origin HEAD",
            "curl example.invalid",
            "sh deploy.sh production",
        ] {
            assert!(!in_place(command), "{command}");
        }
    }

    #[test]
    fn what_cannot_be_compared_is_not_excused() {
        let base = failed("a.go:1:1: x");
        let passed = Ran {
            exit_code: Some(0),
            passed: true,
            ..Ran::default()
        };
        assert!(compare(&base, &passed).is_none());
        assert!(compare(&failed(""), &failed("")).is_none());
        let crashed = Ran {
            exit_code: Some(2),
            ..failed("a.go:1:1: x")
        };
        assert!(compare(&crashed, &base).is_none());
        let cut = Ran {
            lines: None,
            ..failed("")
        };
        assert!(compare(&base, &cut).is_none());
    }
}
