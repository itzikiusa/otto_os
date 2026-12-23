//! Repairing a rejected blueprint: the planner returns only what was wrong,
//! and the rest of its plan stays as it is.

use std::path::Path;

use otto_core::Result;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::gaps::{LeftOut, Unknown};
use super::{CheckDraft, PlannedTask, PresetLink, Report, Stage, StageChoices};
use crate::token_opt::context_file;

/// A blueprint as the planner wrote it.
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub(super) struct Blueprint {
    pub(super) tasks: Vec<PlannedTask>,
    pub(super) checklist: Vec<CheckDraft>,
    pub(super) goal: Option<String>,
    pub(super) stages: Option<StageChoices>,
    pub(super) preset_checks: Vec<PresetLink>,
    pub(super) unknowns: Vec<Unknown>,
    pub(super) left_out: Vec<LeftOut>,
    /// A correction that says it holds the whole new lists.
    pub(super) replace_all: bool,
}

impl Blueprint {
    pub(super) fn of(report: Report) -> Self {
        Self {
            tasks: report.tasks,
            checklist: report.checklist,
            goal: report.goal,
            stages: report.stages,
            preset_checks: report.preset_checks,
            unknowns: report.unknowns,
            left_out: report.left_out,
            replace_all: report.replace_all == Some(true),
        }
    }

    /// This blueprint with `fix` in it, or `fix` alone when only that is
    /// usable: a planner can forget to say that it wrote the whole plan.
    pub(super) fn corrected(self, fix: Self, usable: impl Fn(&mut Self) -> bool) -> Result<Self> {
        let whole = fix.whole().map(|fix| self.clone().repaired(fix));
        let mut merged = self.repaired(fix);
        let fits = merged.as_mut().is_ok_and(&usable);
        if !fits
            && let Some(Ok(mut whole)) = whole
            && usable(&mut whole)
        {
            return Ok(whole);
        }
        merged
    }

    /// This correction as the complete new plan, when it can be one: it has
    /// tasks and checks, and names nothing of the plan it corrects.
    fn whole(&self) -> Option<Self> {
        let names = self.tasks.iter().any(|t| t.drop || t.replaces.is_some())
            || self.checklist.iter().any(|c| c.replaces.is_some());
        let whole = !names && !self.tasks.is_empty() && !self.checklist.is_empty();
        whole.then(|| Self {
            replace_all: true,
            ..self.clone()
        })
    }

    /// This blueprint with `fix` in it. An entry of `fix` that names what it
    /// replaces, or has its title, changes only the fields it gives; any other
    /// is added. Nothing goes unless `fix` drops it or says it is the whole.
    pub(super) fn repaired(mut self, fix: Self) -> Result<Self> {
        let dropped: Vec<usize> = (fix.tasks.iter().filter(|t| t.drop))
            .filter_map(|t| slot(t.replaces.as_ref()))
            .collect();
        if fix.replace_all {
            // An empty list is one it does not give.
            if !fix.tasks.is_empty() {
                self.tasks.clear();
            }
            if !fix.checklist.is_empty() {
                self.checklist.clear();
            }
        }
        patch(
            &mut self.tasks,
            fix.tasks,
            |t| (t.replaces.as_ref(), &t.task.title),
            |_, _| {},
        )?;
        patch(
            &mut self.checklist,
            fix.checklist,
            |c| (c.replaces.as_ref(), &c.title),
            |check, fix| {
                // Another kind of check does not keep the old one's means.
                if !fix.kind.is_empty() {
                    check.command.clone_from(&fix.command);
                    check.metric.clone_from(&fix.metric);
                    check.requests.clone_from(&fix.requests);
                }
            },
        )?;
        if !fix.preset_checks.is_empty() {
            self.preset_checks = fix.preset_checks;
        }
        if !fix.unknowns.is_empty() {
            self.unknowns = fix.unknowns;
        }
        for entry in fix.left_out {
            self.left_out.retain(|e| e.finding != entry.finding);
            self.left_out.push(entry);
        }
        self.without(&dropped);
        self.goal = fix.goal.or(self.goal);
        self.stages = fix.stages.or(self.stages);
        for task in &mut self.tasks {
            (task.replaces, task.drop) = (None, false);
        }
        for check in &mut self.checklist {
            check.replaces = None;
        }
        Ok(self)
    }

    /// Remove tasks by index; what names a later task follows it.
    fn without(&mut self, dropped: &[usize]) {
        let before = self.tasks.len();
        let gone = |i: usize| dropped.contains(&i);
        let mut at = 0;
        self.tasks.retain(|_| {
            at += 1;
            !gone(at - 1)
        });
        if self.tasks.len() == before {
            return;
        }
        for link in &mut self.preset_checks {
            link.tasks = (link.tasks.iter())
                .filter_map(|t| t.trim().parse::<usize>().ok())
                .filter(|i| !gone(*i))
                .map(|i| (i - (0..i).filter(|n| gone(*n)).count()).to_string())
                .collect();
        }
    }
}

/// The index a reply gave, as a number or in quotes.
fn slot(value: Option<&Value>) -> Option<usize> {
    let value = value?;
    (value.as_u64().and_then(|n| usize::try_from(n).ok()))
        .or_else(|| value.as_str()?.trim().parse().ok())
}

/// `old` with the fields `fix` gives.
fn overlay<T: Serialize + DeserializeOwned>(old: &T, fix: &T) -> Result<T> {
    let mut merged = json!(old);
    let blank = |v: &Value| match v {
        Value::Null => true,
        Value::String(s) => s.trim().is_empty(),
        Value::Array(a) => a.is_empty(),
        _ => false,
    };
    if let (Some(into), Value::Object(from)) = (merged.as_object_mut(), json!(fix)) {
        into.extend(from.into_iter().filter(|(_, v)| !blank(v)));
    }
    Ok(serde_json::from_value(merged)?)
}

/// Put `fixes` into `list`; see [`Blueprint::repaired`]. `names`: what an
/// entry replaces, and its title. `settle` ends a changed entry.
fn patch<T: Serialize + DeserializeOwned>(
    list: &mut Vec<T>,
    fixes: Vec<T>,
    names: impl Fn(&T) -> (Option<&Value>, &String),
    settle: impl Fn(&mut T, &T),
) -> Result<()> {
    let known = list.len();
    for fix in fixes {
        let (replaces, title) = names(&fix);
        let at = slot(replaces).or_else(|| {
            let same = |t: &T| !title.trim().is_empty() && names(t).1.trim() == title.trim();
            list.iter().position(same)
        });
        match at.filter(|i| *i < known) {
            Some(i) => {
                let mut merged = overlay(&list[i], &fix)?;
                settle(&mut merged, &fix);
                list[i] = merged;
            }
            None => list.push(fix),
        }
    }
    Ok(())
}

impl Stage<'_> {
    /// Ask for the parts of `draft` that `why` names, and nothing else.
    pub(super) async fn repair_prompt(&self, draft: &Blueprint, why: &str) -> Result<String> {
        let paths = if self.run.config.read_only {
            "paths have no trailing '/' or '..' or '.git'"
        } else {
            "every path is relative to this folder (no '~/' or absolute paths, no trailing '/' or '..' or '.git'); leave out tasks with nothing to edit in this folder"
        };
        let rows = |rows: Vec<Value>| -> Vec<Value> {
            (rows.into_iter().enumerate())
                .map(|(i, mut row)| {
                    row["index"] = json!(i);
                    row
                })
                .collect()
        };
        let cwd = Path::new(&self.run.cwd);
        let tasks = rows(draft.tasks.iter().map(|t| json!(t)).collect());
        let tasks = context_file(cwd, &self.run.id, "rejected-tasks.json", &tasks, "index").await?;
        let checks = rows(draft.checklist.iter().map(|c| json!(c)).collect());
        let checks =
            context_file(cwd, &self.run.id, "rejected-checks.json", &checks, "index").await?;
        let (_, path_rule) = self.path_rule();
        Ok(format!(
            "PLANNING ONLY — DO NOT edit, create, or delete any files. VALIDATION CORRECTION: {why}.\n\
             Repair only those parts. Everything you do not return stays as you wrote it, so do not plan again or repeat it. Return ONLY one JSON object: \
             {{tasks: [{{replaces: the 0-based index of the task, and only the fields that change}}], checklist: [{{replaces: the 0-based index of the check, and only the fields that change}}]}}. \
             An entry without replaces is added, with all its fields, and never stands for the old list; {{replaces, drop: true}} removes a task, whose work then belongs in another. A task's checks are indexes into the checklist, which keep their places. A check whose kind changes gives its command, metric or requests again.\n\
             Task titles are non-empty, {paths}, no two tasks own overlapping files or subtrees, and the checklist has at least one check with a title. {path_rule}\nTasks: {tasks}\nChecklist: {checks}"
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blueprint(value: Value) -> Blueprint {
        Blueprint::of(serde_json::from_value(value).unwrap())
    }

    fn first() -> Blueprint {
        blueprint(json!({
            "goal": "Faster",
            "tasks": [
                {"title": "A", "description": "do a", "owned_files": ["src"], "checks": [0]},
                {"title": "B", "description": "do b", "owned_files": ["src/b.rs"], "checks": [1, 2]},
                {"title": "C", "owned_files": ["c.rs"]},
            ],
            "checklist": [
                {"title": "Lint", "kind": "command", "command": "lint"},
                {"title": "Tests", "kind": "command", "command": "test | tail"},
                {"title": "Docs", "kind": "inspect"},
            ],
            "preset_checks": [{"id": "p", "tasks": [0, 2]}],
        }))
    }

    fn titles(b: &Blueprint) -> (Vec<&str>, Vec<&str>) {
        (
            b.tasks.iter().map(|t| t.task.title.as_str()).collect(),
            b.checklist.iter().map(|c| c.title.as_str()).collect(),
        )
    }

    #[test]
    fn a_repair_changes_only_what_it_names() {
        let fix = blueprint(json!({
            "tasks": [{"replaces": 0, "owned_files": ["src/a.rs"]}],
            "checklist": [{"replaces": "1", "command": "test"}, {"title": "New"}],
        }));
        let done = first().repaired(fix).unwrap();
        assert_eq!(
            titles(&done),
            (vec!["A", "B", "C"], vec!["Lint", "Tests", "Docs", "New"])
        );
        assert_eq!(done.tasks[0].task.owned_files, ["src/a.rs"]);
        assert_eq!(done.tasks[0].task.description, "do a");
        assert_eq!(done.tasks[1].checks, ["1", "2"]);
        assert_eq!(done.checklist[1].command.as_deref(), Some("test"));
        assert_eq!(done.checklist[1].kind, "command");
        assert_eq!(done.goal.as_deref(), Some("Faster"));
    }

    #[test]
    fn a_dropped_task_moves_the_links_behind_it() {
        let fix = blueprint(json!({"tasks": [{"replaces": 1, "drop": true}]}));
        let done = first().repaired(fix).unwrap();
        assert_eq!(titles(&done).0, ["A", "C"]);
        assert_eq!(done.preset_checks[0].tasks, ["0", "1"]);
        assert_eq!(done.checklist.len(), 3);
    }

    #[test]
    fn a_check_of_another_kind_loses_the_old_command() {
        let fix = blueprint(json!({"checklist": [{"replaces": 1, "kind": "inspect"}]}));
        let done = first().repaired(fix).unwrap();
        assert_eq!(done.checklist[1].command, None);
        assert_eq!(done.checklist[1].title, "Tests");
        assert_eq!(done.tasks.len(), 3);
    }

    #[test]
    fn an_entry_that_replaces_nothing_is_added_unless_its_title_is_known() {
        let more =
            json!({"tasks": [{"title": "T", "owned_files": ["t"]}], "checklist": [{"title": "K"}]});
        let done = first().repaired(blueprint(more)).unwrap();
        assert_eq!(
            titles(&done),
            (vec!["A", "B", "C", "T"], vec!["Lint", "Tests", "Docs", "K"])
        );
        let whole = json!({"replace_all": true, "tasks": [{"title": "T", "owned_files": ["t"]}]});
        let done = first().repaired(blueprint(whole)).unwrap();
        assert_eq!(titles(&done), (vec!["T"], vec!["Lint", "Tests", "Docs"]));
        // Named by title, without the index and without the tasks.
        let short = json!({"checklist": [{"title": "Tests", "command": "test"}]});
        let done = first().repaired(blueprint(short)).unwrap();
        assert_eq!(titles(&done).1, ["Lint", "Tests", "Docs"]);
        assert_eq!(done.checklist[1].command.as_deref(), Some("test"));
    }
}
