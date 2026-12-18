//! Local vocabulary for natural requests. Terms refer to capabilities, never
//! to a particular user's project IDs, connection names, or other resources.
use super::{keywords, words};
use std::collections::HashSet;

/// Limit spelling repair to word swaps that restore a known capability word.
/// Never infer an account, a project or a connection from the request.
pub(super) struct Vocabulary<'a>(HashSet<&'a str>);

impl<'a> Vocabulary<'a> {
    pub fn new(names: impl Iterator<Item = &'a str>) -> Self {
        let mut known = HashSet::new();
        known.extend(words("window panel screen editor form database databases emulator simulator kubernetes github actions debugger debugging jira using project environment repository repositories query routines"));
        for key in names {
            known.extend(words(key));
            known.extend(words(keywords(key)));
        }
        Self(known)
    }

    fn correct(&self, term: &'a str) -> &'a str {
        if !(4..=40).contains(&term.len())
            || !term.bytes().all(|c| c.is_ascii_alphabetic())
            || self.0.contains(term)
        {
            return term;
        }
        let mut buf = [0u8; 40];
        let bytes = &mut buf[..term.len()];
        bytes.copy_from_slice(term.as_bytes());
        for i in 1..bytes.len() {
            bytes.swap(i - 1, i);
            if let Ok(candidate) = std::str::from_utf8(bytes) {
                if let Some(word) = self.0.get(candidate) {
                    return word;
                }
            }
            bytes.swap(i - 1, i);
        }
        term
    }
}

/// Use the same language for singular/plural nouns, acronyms and aliases.
/// Only applied in automatic mode. Exact tool names are checked first.
pub(super) fn concept(word: &str) -> &str {
    match word {
        "activated" => "active",
        "alerting" => "alert",
        "alternate" | "alternatives" => "alternative",
        "analyses" => "analysis",
        "annotation" | "annotations" | "markup" => "annotate",
        "application" | "applications" => "app",
        "accept" | "allow" => "approve",
        "archived" => "archive",
        "assigned" | "assignee" => "assign",
        "assistant" | "assistants" => "assist",
        "attach" | "attached" | "attachments" => "attachment",
        "authored" | "wrote" => "author",
        "automate" | "automated" => "automation",
        "amazon" => "aws",
        "boxes" | "widget" | "widgets" => "box",
        "branches" => "branch",
        "defect" | "defects" => "bug",
        "abort" | "aborted" | "halt" | "interrupt" | "kill" | "stop" | "stopped" | "terminate" => {
            "cancel"
        }
        "canvases" => "canvas",
        "capabilities" | "feature" | "features" | "functionality" => "capability",
        "catalogue" => "catalog",
        "categories" => "category",
        "amend" | "amendment" | "amendments" | "changes" | "modification" | "modifications" => {
            "change"
        }
        "checkouts" => "checkout",
        "disconnect" => "close",
        "collaboration" | "contribute" | "contributing" => "collaborator",
        "comments" | "remark" | "remarks" | "replies" | "reply" | "respond" => "comment",
        "changeset" | "changesets" => "commit",
        "autocomplete" | "autocompletion" => "completion",
        "config" | "configuration" | "configurations" => "config",
        "reconnect" => "connect",
        "connected" => "connection",
        "consuming" => "consume",
        "make" | "new" => "create",
        "current" | "currently" => "current",
        "database" | "databases" | "dbs" => "db",
        "debugger" | "debugging" => "debug",
        "dependencies" => "dependency",
        "detail" | "details" => "detail",
        "compare" | "comparison" | "differences" | "patches" => "diff",
        "uncommitted" | "unstaged" | "untracked" => "dirty",
        "discoveries" => "discovery",
        "displayed" | "shown" => "displayed",
        "docs" | "documentation" | "documented" | "documents" => "document",
        "completed" | "finished" => "done",
        "env" | "environments" => "environment",
        "estimated" | "estimates" => "estimate",
        "evaluating" | "evaluation" | "evaluations" => "eval",
        "examples" | "sample" | "samples" => "example",
        "locate" | "lookup" | "search" | "searches" => "find",
        "dir" | "directories" | "directory" | "folders" | "subfolder" | "subfolders" => "folder",
        "inspect" | "read" | "retrieve" => "get",
        "historical" => "history",
        "httpclient" => "http",
        "operator" | "person" => "human",
        "identities" => "identity",
        "indexes" | "indices" => "index",
        "installation" | "installed" => "install",
        "guidance" | "guidelines" | "ruleset" => "instruction",
        "issues" | "ticket" | "tickets" => "issue",
        "kubectl" | "kubernetes" => "k8s",
        "broker" | "brokers" => "kafka",
        "latest" | "newest" => "latest",
        "learned" | "lesson" | "lessons" => "learning",
        "libraries" => "library",
        "linked" => "link",
        "browse" | "enumerate" => "list",
        "locally" | "nearby" => "local",
        "mapped" => "map",
        "marked" | "marking" => "mark",
        "matrices" => "matrix",
        "myself" => "me",
        "memories" => "memory",
        "mentioned" | "mentioning" | "mentions" => "mention",
        "combine" | "dedup" | "deduplicate" | "merged" | "merging" => "merge",
        "missed" => "missing",
        "mockups" | "wireframe" | "wireframes" => "mockup",
        "monitoring" => "monitor",
        "migrate" => "move",
        "optimization" | "optimizations" => "optimize",
        "options" => "option",
        "organisation" | "organisations" => "organization",
        "access" | "allowance" | "allowed" | "authorised" | "authorized" | "permissions" => {
            "permission"
        }
        "pinned" => "pin",
        "policies" => "policy",
        "populated" => "populate",
        "mergerequest" | "mergerequests" | "mr" | "mrs" | "prs" | "pullrequest"
        | "pullrequests" => "pr",
        "earlier" | "prior" => "previous",
        "printed" | "printing" => "print",
        "promote" | "promotion" => "promote",
        "properties" => "property",
        "publication" | "published" | "publishes" => "publish",
        "pulling" => "pull",
        "pushed" | "pushing" => "push",
        "queries" | "querying" => "query",
        "react" | "reactions" => "reaction",
        "rebased" | "rebasing" => "rebase",
        "lately" | "recently" => "recent",
        "refer" | "referenced" | "referencing" | "refers" => "reference",
        "refinement" | "refining" => "refine",
        "reflection" => "reflect",
        "onboard" => "register",
        "decline" | "deny" | "refuse" => "reject",
        "delete" | "drop" | "erase" | "retire" | "unregister" => "remove",
        "renamed" | "renames" | "renaming" => "rename",
        "rearrange" | "rearranging" => "reorder",
        "repoid" | "repos" | "repositories" | "repository" => "repo",
        "requested" | "requesting" => "request",
        "reindex" => "rescan",
        "resolved" => "resolve",
        "workload" | "workloads" => "resource",
        "responded" => "response",
        "reboot" => "restart",
        "continue" | "resumed" | "resuming" | "unpause" => "resume",
        "regenerate" | "rerun" | "retry" => "retry",
        "restore" | "undo" => "revert",
        "reviewed" | "reviewing" => "review",
        "execute" | "executed" | "executes" | "executing" | "execution" | "executions" | "ran"
        | "running" | "runs" => "run",
        "store" | "stored" => "save",
        "drawing" | "drawings" => "scene",
        "cadence" | "cron" | "periodic" | "recurring" | "sched" | "scheduled" | "schedules"
        | "timer" | "timers" | "timetable" => "schedule",
        "choose" | "selected" | "switch" | "switching" => "select",
        "emulator" | "emulators" | "simulated" | "simulator" | "simulators" => "sim",
        "statement" | "statements" => "sql",
        "begin" | "launch" | "started" | "starting" => "start",
        "stashed" | "stashes" => "stash",
        "statistics" => "stat",
        "statuses" => "status",
        "requirement" | "requirements" | "stories" => "story",
        "submitted" => "submit",
        "condense" | "gist" | "recap" | "summaries" | "summarise" | "summarize" | "summarized" => {
            "summary"
        }
        "dataset" | "datasets" => "table",
        "hashtag" | "hashtags" | "tagged" => "tag",
        "taught" | "teaching" => "teach",
        "discussion" | "discussions" => "thread",
        "toggled" | "toggling" => "toggle",
        "gui" | "interface" | "pane" | "panel" | "screen" | "window" => "ui",
        "unlinked" => "unlink",
        "adjustment" | "alter" | "edit" | "edited" | "editing" | "modify" | "revise" => "update",
        "consumption" => "usage",
        "validation" => "validate",
        "verification" => "verify",
        "revision" | "revisions" => "version",
        "webpage" | "webpages" | "website" | "websites" => "web",
        "workflow" | "workflows" => "wf",
        // Match regular plurals to their singular form. Keep product names
        // and words such as "status" and "redis" intact.
        "canvas" | "redis" | "series" | "aws" | "k8s" | "jenkins" | "eks" | "insights" | "tts" => {
            word
        }
        _ if word.len() >= 4
            && !["us", "ss", "is"]
                .iter()
                .any(|suffix| word.ends_with(suffix)) =>
        {
            word.strip_suffix('s').unwrap_or(word)
        }
        _ => word,
    }
}

pub(super) struct Query<'a> {
    pub raw: &'a str,
    pub words: Vec<&'a str>,
    pub terms: Vec<&'a str>,
    pub screen: bool,
    pub control: bool,
    pub db_read: bool,
    pub listing: bool,
    pub lookup: bool,
}

impl<'a> Query<'a> {
    pub fn new(raw: &'a str, vocab: Option<&Vocabulary<'a>>) -> Self {
        let words: Vec<_> = words(raw).collect();
        let mut terms = Vec::new();
        for &original in &words {
            // Do this before spelling repair. Otherwise "from" can become
            // "form" and incorrectly turn a background read into a UI task.
            if matches!(
                original,
                "a" | "an"
                    | "the"
                    | "in"
                    | "on"
                    | "of"
                    | "under"
                    | "from"
                    | "for"
                    | "to"
                    | "with"
                    | "my"
                    | "me"
                    | "right"
                    | "many"
                    | "please"
                    | "can"
                    | "could"
                    | "would"
                    | "you"
                    | "using"
                    | "use"
                    | "otto"
                    | "i"
                    | "we"
                    | "do"
                    | "that"
                    | "this"
                    | "it"
                    | "is"
                    | "am"
                    | "are"
                    | "did"
                    | "was"
                    | "were"
                    | "by"
                    | "have"
                    | "has"
                    | "where"
                    | "how"
                    | "about"
                    | "and"
                    | "now"
                    | "here"
                    | "our"
                    | "s"
                    | "up"
                    | "into"
                    | "at"
                    | "there"
                    | "your"
                    | "as"
                    | "its"
                    | "what"
                    | "which"
            ) {
                continue;
            }
            let word = vocab.map_or(original, |v| v.correct(original));
            match word {
                "version" if terms.last() == Some(&"short") => {
                    terms.pop();
                    terms.push("summary");
                }
                "off" if terms.last() == Some(&"turn") => {
                    terms.pop();
                    terms.push("disable");
                }
                "aside" if terms.last() == Some(&"put") => {
                    terms.pop();
                    terms.push("stash");
                }
                "back" if terms.last() == Some(&"roll") => {
                    terms.pop();
                    terms.push("revert");
                }
                "case" | "cases" if terms.last() == Some(&"test") => {
                    terms.pop();
                    terms.push("testcase");
                }
                "request" | "requests" if matches!(terms.last(), Some(&"pull" | &"merge")) => {
                    terms.pop();
                    terms.push("pr");
                }
                "out" if terms.last() == Some(&"check") => {
                    terms.pop();
                    terms.push("checkout");
                }
                "rid" if terms.last() == Some(&"get") => {
                    terms.pop();
                    terms.push("remove");
                }
                "down" if terms.last() == Some(&"shut") => {
                    terms.pop();
                    terms.push("shutdown");
                }
                "off" if terms.last() == Some(&"power") => {
                    terms.pop();
                    terms.push("shutdown");
                }
                "off" if terms.last() == Some(&"kick") => {
                    terms.pop();
                    terms.push("run");
                }
                "off" if terms.last() == Some(&"call") => {
                    terms.pop();
                    terms.push("cancel");
                }
                "actions" if terms.last() == Some(&"github") => {
                    terms.pop();
                    terms.push("gha");
                }
                "cd" if terms.last() == Some(&"argo") => {
                    terms.pop();
                    terms.push("argocd");
                }
                _ => terms.push(concept(word)),
            }
        }
        // Preserve the first occurrence for multiword commands. A repeated
        // word should not outweigh the other parts of a natural request.
        let mut seen = HashSet::new();
        terms.retain(|term| seen.insert(*term));
        // A tracker key is useful even if the request omits "Jira". Only
        // infer a category, never a key or an account for an actual call.
        let ticket_key = !terms.iter().any(|t| {
            [
                "project", "pr", "branch", "repo", "git", "db", "aws", "k8s", "jenkins",
            ]
            .contains(t)
        }) && raw
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
            .any(|w| {
                w.split_once('-').is_some_and(|(project, number)| {
                    (2..=12).contains(&project.len())
                        && project.as_bytes()[0].is_ascii_alphabetic()
                        && (1..=9).contains(&number.len())
                        && number.bytes().all(|c| c.is_ascii_digit())
                })
            });
        if ticket_key && !terms.contains(&"issue") {
            terms.push("issue");
        }
        let has = |options: &[&str]| terms.iter().any(|t| options.contains(t));
        let control = has(&["control", "drive", "permission", "grant"])
            && (has(&["ui", "app"]) || words.contains(&"otto"));
        let screen = control || window_request(&words, &terms);
        let db_read = !screen
            && has(&["query", "sql", "select", "get", "count"])
            && has(&[
                "db",
                "sql",
                "mysql",
                "postgres",
                "postgresql",
                "mongodb",
                "redis",
                "clickhouse",
            ])
            && !has(&[
                "write",
                "insert",
                "update",
                "remove",
                "ddl",
                "athena",
                "schema",
                "column",
                "connection",
                "history",
            ]);
        // A number on a PR or a tracker key suggests a lookup. Keep explicit
        // requests for other actions (e.g. "show the PR diff") distinct.
        let numbered_pr =
            has(&["pr"]) && terms.iter().any(|t| t.bytes().all(|c| c.is_ascii_digit()));
        let lookup = (ticket_key || numbered_pr)
            && has(&["get", "show", "view", "status", "open", "detail", "body"])
            && !has(&[
                "comment",
                "review",
                "diff",
                "check",
                "assign",
                "move",
                "update",
                "merge",
                "transition",
                "change",
                "commit",
                "close",
            ]);
        let listing = has(&["show", "all", "available"]) || words.contains(&"which");
        Self {
            raw,
            words,
            terms,
            screen,
            control,
            db_read,
            listing,
            lookup,
        }
    }
}

/// Distinguish visible interactions from background operations. These cues
/// affect rank only. The owner still controls the actual grant.
fn window_request(words: &[&str], terms: &[&str]) -> bool {
    let has = |options: &[&str]| terms.iter().any(|t| options.contains(t));
    let in_app = words
        .windows(2)
        .any(|w| matches!(w, ["otto", "app"] | ["stack", "frame"] | ["notes", "page"]))
        || words.windows(3).any(|w| {
            matches!(
                w,
                ["take", "me", "to" | "into"] | ["in" | "inside" | "on", "the", "app"]
            )
        });
    // Look for interactions rather than the mere presence of a service
    // name. In particular, "select" in pasted SQL is not a button.
    let interaction = has(&[
        "checkbox", "picker", "dropdown", "toggle", "menu", "hotkey", "press", "popup", "maximize",
        "minimize", "sidebar",
    ]) || has(&["button", "highlight"])
        && !has(&["css", "selector", "dom", "sim"])
        || words.contains(&"selected") && has(&["file", "text", "line", "row", "item"])
        || has(&["home"]) && has(&["dashboard", "box"])
        || has(&["result"])
            && has(&["chart", "grid", "csv", "export", "table"])
            && has(&["sql", "query", "db"])
        || has(&["active", "open"])
            && has(&["web", "browser", "git", "api"])
            && !has(&[
                "pr", "issue", "project", "merge", "repo", "commit", "branch", "history", "list",
            ])
        || has(&["browser"])
            && has(&["active", "tab", "current"])
            && !has(&["log", "login", "authenticate"])
        || has(&["git"])
            && has(&["project", "repo"])
            && has(&["open"])
            && has(&["remote", "ref", "refresh"])
        || has(&["api"]) && has(&["hit", "curl"]) && has(&["request", "send"])
        || has(&["looking"]) && (words.contains(&"at") || words.contains(&"otto"))
        || has(&["send", "local", "value", "resume"]) && words.contains(&"debugger")
        || words.contains(&"otto")
            && words.contains(&"switch")
            && !has(&["branch", "commit", "checkout", "profile"])
        || has(&["canvas"]) && has(&["wf"])
        || words.contains(&"select")
            && has(&["vault", "account", "cluster"])
            && !has(&["sql", "query"]);
    interaction
        || in_app
        || has(&[
            "ui", "tab", "editor", "form", "viewer", "explorer", "visibly", "visible", "click",
        ])
        || (has(&["open"]) && has(&["browser", "dashboard"]))
        || has(&["module", "drawer", "toolbar", "modal"])
        || (has(&["page"]) && !has(&["confluence", "browser", "web", "vault", "css", "element"]))
        || (has(&["api"]) && has(&["client"]) && !has(&["recent", "history", "last"]))
        || (has(&["console"]) && !has(&["jenkins", "sim", "log", "output"]))
        || (has(&["view"]) && terms.first() != Some(&"view") && !has(&["level", "overview"]))
        || has(&["breakpoint", "displayed", "focus"])
        || (has(&["debug"])
            && has(&[
                "ide", "frame", "paused", "step", "process", "watch", "evaluate", "variable",
                "http", "resume",
            ]))
        || (has(&["frame"]) && has(&["paused", "variable", "stack"]))
        || (has(&["db", "query", "sql"])
            && has(&["tree", "grid", "chart"])
            && !has(&["schema", "relationship"]))
        || (has(&["browser"]) && has(&["reader", "internal", "embedded", "navigate"]))
        || (has(&["select"])
            && has(&["table", "tree"])
            && has(&["k8s", "resource", "tree"])
            && !has(&["sql", "query"]))
        || (has(&["open", "active"])
            && has(&["note", "document", "vault"])
            && has(&["write", "update", "put", "paste", "append"]))
}
