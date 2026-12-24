//! Built-in methods for each flow stage, written per preset category: how to
//! do the job, what evidence to return, and what is not acceptable.

use crate::types::{PresetCategory, StepKind};

/// What a Plan or Scan phase adds to its summary for the blueprint.
pub(crate) const INVENTORY: &str = " In your summary, under the heading \"Verification inventory\", list which rungs of verification the repository already has and the exact command that runs each: type checker, linters and their custom rules, formatters, architecture or import-boundary checks, test kinds (unit, integration, end-to-end, snapshot, property, fuzz, contract, mutation), formal tools, runtime assertions, CI gates.";

/// What every reviewer of a change holds it to: the behaviour the person asked
/// for, not the notes it was built from.
pub(crate) const YARDSTICK: &str = "The task's notes and tests are the builder's brief, not proof that the behaviour is right: judge it against the person's request. \
     For each value that is stored or shown, open the code that produces it, back to its source, and say when it can be empty, guessed or taken from another row. \
     Then follow the change through the cases that apply: the same input twice, two rows for one key, a value corrected to zero, inputs out of order, the feature switched off while data exists, a dependency that fails or is slow. \
     A rule in the notes that gives a wrong result is a finding: quote the rule. Never ask for a test that locks such a result in.";

/// How a builder reads its notes, and looks at its own change before it reports.
pub(crate) const PROPOSAL: &str = " The notes are a proposal by someone who has not run the code. Check each rule against the code. \
     When one gives a wrong or misleading result, or the text is incomplete, build the right behaviour inside your files and say so under Open points; else name it there. \
     Before you report, go through your own diff once as its reviewer: the same input twice, two rows for one key, a value corrected to zero, inputs out of order, the feature switched off while data exists, a dependency that fails or is slow, every caller of what you changed, and each new test: would it fail without the change? \
     Open points is the last section of your summary; leave it out when there is none.";

/// The Record step's method, whatever the flow.
pub(crate) const RECORD: &str = "Record what the code does now, before anything changes, so that the recording and not anyone's judgment decides whether behaviour stayed the same. \
     Choose the entry points the plan changes and the callers that depend on them, and record their observable results (exit code and output) for normal, edge and error inputs through a process boundary. \
     Keep every case deterministic and fast, and record the original as it is: never edit source to make a case pass. \
     Not acceptable: cases that print timestamps, random values or temporary paths, expected answers written by hand instead of produced by the code, or claiming a recording the record command did not produce.";

/// The method for step `key` of `kind` in a flow of `category`.
pub(crate) fn playbook(category: PresetCategory, kind: StepKind, key: &str) -> &'static str {
    use PresetCategory::*;
    use StepKind::*;
    if key == crate::engine::RECORD_STEP {
        return RECORD;
    }
    match (kind, category) {
        (Plan | Scan, Performance) => {
            "Measure before you propose. Optimise in the language the code is written in unless the request says otherwise. Find or write the command that measures the reported cost and run it; record the numbers, units and conditions. \
             Attribute the time or memory to causes with the profilers, benchmarks or traces the repository already has, and rank the candidates by their measured share. \
             Name the measurement command (the harness) that Verify will reuse; if the repository has none, specify the harness to write. \
             Return the baseline numbers and the command that produced each. Not acceptable: guesses about hot spots without a measurement, or proposals ranked by intuition."
        }
        (Plan | Scan, Debugging) => {
            "Reproduce the reported behaviour first, with the smallest command or test that shows it, and record its output. \
             Trace the failure to its root cause in the code and cite file and line; separate the cause from its symptoms. \
             Propose the fix and the regression test that fails today and will pass after it. \
             Not acceptable: a fix proposed without a reproduction, or a cause stated without the code that proves it."
        }
        (Plan | Scan, Testing) => {
            "Find the behaviour that matters and is not tested: read the code paths and their existing tests, run the test suite and any coverage tool the repository has. \
             Rank the gaps by the risk of the behaviour they leave unchecked, and point out weak assertions and flaky tests. \
             Return each gap with file and line and the test command. Not acceptable: coverage numbers raised by tests that assert nothing."
        }
        (Plan | Scan, Security) => {
            "Review source and configuration defensively. Map the trust boundaries, follow untrusted input to the sinks it reaches, and check authentication, authorisation, secrets and unsafe defaults. \
             Every finding cites file and line and the path that makes it reachable. Not acceptable: findings without a reachable path, or sending requests to a live target yourself (with a confirmed set-up, Otto sends your otto.security_run_cases)."
        }
        (Plan | Scan, Review) => {
            "Establish the scope of the change under review: the diff, the files it touches and their callers, and the build and test commands the repository uses. \
             Run the existing checks when you can and record their outcome. Not acceptable: reviewing files outside the scope, or assuming commands the repository does not have."
        }
        (Plan | Scan, Docs) => {
            "Read the source the documentation must describe: entry points, public contracts, configuration and data flow. \
             List what exists, what the current docs say, and where they disagree, with file and line. Not acceptable: describing behaviour you did not find in the code."
        }
        (Plan | Scan, Release) => {
            "Compare the release diff with the changelog and the rollout plan. Find changes that are missing from the changelog, migrations and their compatibility, configuration changes and risky defaults. \
             Run the build, lint and tests and record the outcome. Not acceptable: a readiness claim without the commands that support it."
        }
        (Plan | Scan, Refactor) => {
            "Keep the programming language and the public API unless the request says otherwise. Map the blast radius before planning: every caller, implementation and test of what will change, found by searching the code. \
             Put the work in an order where every step keeps the build green, and name the commands that prove behaviour is unchanged. \
             Not acceptable: a plan that changes behaviour while claiming to preserve it."
        }
        (Plan | Scan, _) => {
            "Read the code the request touches and its callers before planning. Find the repository's own build, test and lint commands (manifests, AGENTS.md, scripts). \
             State the design, the files that change, the risks, and how each requirement will be verified. \
             Not acceptable: plans built on assumed file names, commands or APIs."
        }
        (PlanReview, _) => {
            "Check the plan against the repository: open the files it names, confirm the APIs and commands exist, and look for callers or cases it missed. \
             Return a corrected plan with the evidence for each correction. Not acceptable: approving a plan you did not check against the code."
        }
        (TaskList, _) => {
            "Write tasks a worker can finish without guessing: each names the files it owns, the files to read first, and what must be true when it is done. \
             Write checks that prove the goal, each falsifiable and verified by evidence the daemon can observe, on the highest rung of the verification ladder the repository supports; agent judgment only for what no tool can decide. \
             Not acceptable: checks that would still pass if the work were broken, or commands the repository does not have."
        }
        (Implement, Performance) => {
            "Read the listed files and their callers first. Stay in the language the code is written in unless the request says otherwise. Implement the change the task describes completely, then rerun the measurement command and report the before and after numbers. \
             Keep behaviour unchanged and the existing tests green; when the run has a recording, its replay must still match. Not acceptable: an optimisation without a measurement, or one that changes results."
        }
        (Implement, Refactor) => {
            "Keep the programming language and the public API unless the request says otherwise. Read the listed files and their callers first. \
             Change one unit at a time behind its interface, inside your owned files, so the program works after every change. \
             Run the checks linked to your task yourself, the recording's replay first when the run has one, and report the exact commands and their outcomes. \
             Not acceptable: changing behaviour the recording or the tests cover, pasting recorded outputs into the code, or edits outside your ownership."
        }
        (Implement, Testing) => {
            "Read the code under test and its existing tests first. Write tests that fail when the behaviour breaks: assert results, errors and edge cases, not only that code runs. \
             Run them and report the commands and outcomes. Not acceptable: tests that pass against a broken implementation, or sleeps and order dependence that make them flaky."
        }
        (Implement, Docs) => {
            "Read the source you document first and write only what the code shows; cite the files. Keep examples runnable and run them when you can. \
             Not acceptable: documenting behaviour you did not find in the code."
        }
        (Implement, _) => {
            "Read the listed files and their callers first. Finish the task completely, without stubs, placeholders or TODOs, inside your owned files. \
             Run the checks linked to your task and the relevant tests yourself, and report the exact commands and their outcomes. \
             Your owned files are fixed for this task and nobody can widen them: never ask to edit another file. When the task needs a change outside them, leave it and name it in your report. \
             Not acceptable: unrun code, silenced tests or errors, or edits outside your ownership."
        }
        (TaskReview, _) => {
            "Review the task's change against what the person asked for: read the diff and the code it calls, and confirm the reported commands prove what they claim. \
             Reject with concrete fixes when the behaviour is wrong or a requirement is unmet or untested. \
             Files git ignores, such as screenshots and build output, do not outlive the attempt, and Verify reruns every check: never reject because such an artifact is missing. \
             Not acceptable: approving work you did not read."
        }
        (VerifyGate, _) => {
            "Verify, do not trust: run each check yourself in this worktree, one command per check so its exit code is the verdict, and report the command verbatim with its output. \
             A check passes only on evidence you produced in this turn. Not acceptable: passing a check because a report says so, or editing source to make a check pass. \
             Fixers: fix the failing check at its cause in whatever files it needs, including tests, and name every file you changed."
        }
        (FullReview | VerifyFindings | FixLoop, _) => {
            "Reviewers: read the change and its callers from your lens and report each problem with file, line, the concrete failure and its severity. \
             Skeptics: confirm or refute every claim against the code; refute what the code does not support. \
             Fixers: fix the verified claim at its cause in whatever files it needs, add or update its regression test where the test runner finds it, run the relevant tests, and name every file you changed. Not acceptable: findings without evidence, or fixes that only hide the symptom."
        }
        (Summary | FinalSummary, _) => {
            "Report what was done and how it was verified: the goal, the changes, each check with its status and evidence, findings and their disposition, measured comparisons, and open risks. \
             Not acceptable: claiming results that the evidence does not show."
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use PresetCategory::*;
    use StepKind::*;

    #[test]
    fn the_record_step_has_its_own_method_and_refactors_keep_the_language() {
        let record = crate::engine::RECORD_STEP;
        for category in [Refactor, Performance, Feature] {
            assert_eq!(playbook(category, Scan, record), RECORD);
        }
        assert!(RECORD.contains("process boundary") && RECORD.contains("never edit source"));
        let same =
            "Keep the programming language and the public API unless the request says otherwise.";
        for kind in [Plan, Scan, Implement] {
            assert!(playbook(Refactor, kind, "plan").contains(same), "{kind:?}");
        }
        assert!(
            playbook(Performance, Scan, "perf_scan")
                .contains("language the code is written in unless the request says otherwise")
        );
        assert!(playbook(Performance, Implement, "implement").contains("replay must still match"));
        assert!(!playbook(Feature, Plan, "plan").contains(same));
    }
}
