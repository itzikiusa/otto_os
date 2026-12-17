//! Route-specific ranking uses the method and the literal parts of a path.
//! Parameter names and values are never additional permission signals.
use super::language::Query;

/// Match the requested action and, when possible, the order of resources
/// and wildcard values in the fixed route. A score never supplies arguments.
pub(super) fn bonus(name: &[&str], q: &Query<'_>) -> usize {
    let terms = q.terms.as_slice();
    let terms = terms.strip_prefix(&["rest"]).unwrap_or(terms);
    let [_, method, path @ ..] = name else {
        return 0;
    };
    let verb = match *method {
        "get" => "show",
        "post" => "create",
        "put" => "replace",
        "patch" => "update",
        "remove" => "remove",
        _ => return 0,
    };
    let Some((&first, rest)) = terms.split_first() else {
        return 0;
    };
    let matches_method = |t: &str| t == verb || t == *method;
    if matches_method(first)
        && path.len() == rest.len()
        && path.iter().zip(rest).all(|(&a, &b)| a == "*" || a == b)
    {
        300
    } else {
        // Users usually describe the operation without naming an HTTP verb.
        // These are boosts, never eligibility rules. An endpoint with the
        // requested resource remains findable under a different method.
        let synonymous = match *method {
            "get" => &[
                "list", "find", "view", "display", "fetch", "check", "see", "look", "read",
                "describe", "who", "when", "which",
            ][..],
            "post" => &[
                "add", "start", "run", "send", "save", "publish", "file", "perform", "generate",
                "trigger", "record", "register", "submit", "write", "open", "connect",
            ],
            "patch" | "put" => &[
                "update",
                "set",
                "adjust",
                "save",
                "configure",
                "replace",
                "change",
                "correct",
                "rename",
                "upload",
            ],
            "remove" => &[
                "unpin", "unlink", "forget", "clear", "erase", "destroy", "close", "discard",
            ],
            _ => &[],
        };
        let intent = terms
            .iter()
            .any(|t| matches_method(t) || synonymous.contains(t))
            || (*method == "get"
                && (q.listing
                    || q.words.first().is_some_and(|w| {
                        matches!(
                            *w,
                            "what" | "is" | "are" | "does" | "how" | "where" | "which"
                        )
                    })));
        let leaf = path.iter().rev().copied().find(|p| *p != "*");
        let named = leaf.is_some_and(|w| terms.contains(&w));
        let related = leaf.is_some_and(|w| terms.iter().any(|t| related(w, t)));
        // A hit on the operation itself is more useful than the same term
        // in a parent collection. This also works for newly added routes.
        // For a broad question, prefer the resource to an arbitrary subroute.
        let depth = path.iter().filter(|part| **part != "*").count();
        usize::from(intent) * 90
            + 50 / depth.max(1)
            + if named {
                105
            } else if related {
                85
            } else {
                0
            }
    }
}

/// Match product names to the service that owns a route. Workspace is
/// often an implicit prefix. Its presence shouldn't hide the owning module.
pub(super) fn service_aliases(name: &[&str]) -> &'static str {
    let path = name.get(2..).unwrap_or_default();
    let path = path.strip_prefix(&["workspace", "*"]).unwrap_or(path);
    match path.first().copied() {
        Some("issue") => "jira ticket story bug",
        Some("gha") => "github action ci workflow build",
        Some("wf") => "automation pipeline",
        Some("canvas") => "diagram drawing",
        Some("insights") => "report",
        Some("argocd") => "argo deployment",
        Some("memory") => "remember fact",
        Some("design") => "mockup artwork design",
        Some("browser") => "web webpage website url",
        Some("product") => "story",
        Some("aws") if path.contains(&"athena") => "sql query",
        Some("aws") if path.contains(&"s3") => "folder storage",
        Some("aws") if path.contains(&"rds") => "database instance",
        Some("aws") if path.contains(&"sqs") => "message queue",
        Some("aws") if path.contains(&"ec2") => "machine host",
        Some("jenkins") if path.contains(&"log") => "build ci pipeline console",
        Some("review" | "finding") => "code reviewer review",
        Some("connection") if path.contains(&"db") => "database sql",
        Some("connection") if path.contains(&"sftp") => "remote ssh file",
        Some("connection") => "database server ssh remote",
        Some("db") if path.contains(&"change") => "sql update review",
        Some("session") => "agent",
        Some("jenkins") if path.contains(&"environment") => "deployment origin release",
        Some("jenkins") if path.contains(&"pin") => "job build favorite",
        Some("integration") if path.contains(&"slack") => "conversation chat",
        Some("context") => "project agent",
        Some("repo") => "git origin checkout",
        Some("api") if path.contains(&"run") => "http endpoint request call",
        Some("api") => "http postman request",
        Some("container") => "docker",
        Some("vault") => "notes obsidian knowledge documentation",
        Some("db") => "sql mysql postgres mongodb clickhouse redis query",
        Some("kafka") => "topic broker",
        Some("k8s") => "pod context namespace",
        Some("sim") => "android ios virtual device phone ipad iphone mobile",
        Some("jenkins") => "ci pipeline",
        Some("usage") => "token cost quota spending spend tracker",
        _ => "",
    }
}

/// Directional vocabulary. "Log" can mean history, but searching for
/// "history" should still prefer a route actually named "history".
pub(super) fn related(resource: &str, term: &str) -> bool {
    let terms = match resource {
        "accept" => "select",
        "account" => "identity provider login profile credential connection configured",
        "action" => "operation perform retry cancel command restart scale resource rollout pod",
        "active" => "run current still going unfinished",
        "alert" => "warn notification warning lag behind",
        "annotate" => "note mark pin markup comment highlight",
        "api" => "request http",
        "appearance" => "light dark theme",
        "approval" => "confirm accept authorization required permission human",
        "artifact" => "artwork mockup design download attachment output",
        "asset" => "image photo media",
        "assign" => "owner",
        "assignable" => "own assign user responsible",
        "assist" => "help improve agent chat helper message conversation",
        "attachment" => "file screenshot wireframe mockup media image",
        "attribution" => "attributed breakdown project",
        "audio" => "sound music",
        "automation" => "test sequence collection automate",
        "backlink" => "link back reference source document",
        "base" => "branch target reference",
        "baseline" => "default branch target",
        "batch" => "multiple together many",
        "bisect" => "broken first bad commit regression",
        "blame" => "who line changed author",
        "boot" => "turn power start phone",
        "box" => "chart dashboard panel widget stats count",
        "build" => "job run",
        "bundled" => "built builtin shipped default",
        "cache" => "stored storage size",
        "cancel" => "shutdown stop abort end force quit terminate",
        "canvas" => "diagram sketch whiteboard scene",
        "catalog" => "model available install virtual device supported version",
        "change" => "proposed pending request commit update patch fix revision version",
        "chat" | "conversation" => "chat channel conversation message",
        "check" | "verify" => "check fixed confirm test ci fail",
        "checkout" => "branch select",
        "cherry" => "commit apply picking",
        "child" | "children" => "expand tree folder table resource subfolder subtask linked item story",
        "clip" => "recording",
        "close" => "end disconnect exit stop",
        "cluster" => "connection context broker server setting setup config",
        "collaborator" => "member contributor team user permission",
        "comment" => "thread feedback reply conversation discussion note",
        "compatibility" => "breaking compatible validate client",
        "completion" => "suggest next typing",
        "config" => "setting preference setup rule configure configured option",
        "connection" => "server saved connect linked register",
        "consume" => "read message record peek",
        "content" => "body text write update source raw",
        "context" => "instruction contextual preview coding project",
        "controller" => "server host configured setup connection",
        "count" => "number amount estimate row size",
        "creation" => "created library media artwork creative",
        "db" => "db mysql postgres mongo redis clickhouse",
        "default" => "option me selected automatic preference",
        "definition" => "config file",
        "describe" => "definition service method proto inspect explain",
        "detail" => "content info summary",
        "detect" => "scan disk local discover find",
        "device" => "phone android ios ipad iphone computer connected machine local",
        "devstatus" => "development activity linked commit branch",
        "diagnose" => "explain failure failed why",
        "diff" => "difference change patch changed working file modified",
        "discard" => "throw change local update edit working remove",
        "dispatch" => "start",
        "draft" => "generate title description write suggest wording compose proposal message",
        "editmeta" => "field update editable change property",
        "environment" => "variable deploy staging production",
        "exec" => "terminal shell interactive",
        "executor" => "execute run allowed user",
        "fetch" => "update origin refresh upstream remote",
        "file" => "text document write note attachment page",
        "fill" => "filling backfill populate missing",
        "filter" => "narrow severity match matching include find",
        "find" => "look phrase text message print version matching contains",
        "finding" => "problem issue risk warning concern defect bug result report",
        "folder" => "directory file path subfolder",
        "forecast" => "estimate prediction predict",
        "forget" => "forgetting decay expire remove",
        "form" => "input field",
        "forward" => "advance merge commit fast",
        "generate" => "make create build",
        "goal" => "loop run task objective",
        "graph" => "connection network diagram link relate relationship foreign key table relation schema",
        "group" => "consumer reading member reader subscription",
        "history" => "recent past previous before query build version log run old sql activity statement ran response change",
        "http" => "url endpoint call service web readiness",
        "hunk" => "line selected partial diff staged",
        "ingest" => "learn teach import add save knowledge",
        "inject" => "context injection injecting",
        "input" => "answer prompt step",
        "instance" => "server database running virtual machine",
        "invoke" => "call send hit execute endpoint payload",
        "issue" => "jira task ticket story bug tracker defect tracked",
        "item" => "entry element result row individual single index set",
        "job" => "task pipeline asset request render model generation process",
        "kind" => "agent group type",
        "lag" => "behind delay backlog",
        "learning" => "taught team",
        "library" => "saved snippet",
        "limit" => "allowance quota remaining left budget",
        "link" => "connect connection reference unlink",
        "lint" => "validate script pipeline check error",
        "list" => "contents folder",
        "local" => "before current working checkout branch",
        "log" => "history console output commit print branch printed line recent commits revision entry",
        "mark" => "read position cursor",
        "me" => "identity account",
        "memory" => "remember fact forget saved",
        "merge" => "combine join branch conflict integrate bring land",
        "message" => "reply comment answer send post",
        "metric" => "usage cpu memory performance chart graph busy load token activity plot value series",
        "mkdir" => "folder create",
        "mode" => "option config rebase behavior",
        "model" => "engine render generator ai",
        "mongosh" => "mongo mongodb shell",
        "monitor" => "fleet performance metric collect fresh",
        "multi" => "batch multiple many across multi connection parallel",
        "nav" => "navigate move url visit address",
        "nl" => "question convert",
        "node" => "step",
        "note" => "markdown page documentation",
        "object" => "file key procedure table report stored document item",
        "open" => "terminal",
        "optimize" => "improve performance suggestion faster",
        "outline" => "structure stage map index section digest compact",
        "outlook" => "preview outgoing origin pushed ahead upstream",
        "overview" => "summary status picture main general information",
        "page" => "document update wiki handbook article",
        "pause" => "hold suspend freeze",
        "peek" => "look read",
        "permission" | "capability" => "permission can allow approve available supported support feature command authorized capability allowed role grant",
        "pick" => "specific commit copy apply single",
        "pin" => "unpin favorite bookmark top stick first list",
        "plan" => "planned proposed",
        "pr" => "title description pull number issue",
        "preflight" => "check before",
        "preview" => "see look first sample before try opening head read result would change preview check simulate dry",
        "progress" => "finished completion percentage done step complete status",
        "provider" => "service engine generate create render",
        "prune" => "clean unused free space",
        "pull" => "remote origin update",
        "purge" => "empty clear all",
        "push" => "publish remote upstream origin send commit",
        "query" => "sql statement get database save favorite",
        "queue" => "queued",
        "readiness" => "ready merge land possible",
        "rebase" => "history branch base main onto",
        "rebuild" => "build again",
        "redraw" => "generate regenerate rerender retry shot",
        "redrive" => "dead letter failed back",
        "ref" => "reference link attach attachment",
        "reflog" => "head previous reset movement pointer recover",
        "refresh" => "sync pull reload upstream source",
        "reject" => "close decline without refuse",
        "remote" => "network upstream origin",
        "remove" => "clean delete discard",
        "rename" => "move branch name change",
        "reorder" => "order sequence sort move position",
        "replay" => "play again",
        "repo" => "repository checkout project branch remote origin name folder tracked local",
        "report" => "file summary digest result",
        "request" => "call endpoint http saved ask proposal review",
        "rescan" => "scan refresh again",
        "reset" => "back earlier old point rewind rollback commit",
        "resolve" => "match url local correspond remote",
        "resource" => "pod deployment service workload",
        "restart" => "cycle",
        "resume" => "continue paused",
        "retry" => "try again failed",
        "revert" => "back undo undoing original",
        "review" => "reviewer check code policy rule",
        "reviewer" => "review person who request assign",
        "rewrite" => "improve wording reword",
        "role" => "permission membership",
        "run" => "start launch trigger kick refresh send call job activity execution history previous request collect result schedule",
        "save" => "bookmark favorite store",
        "scene" => "diagram drawing canvas whiteboard",
        "section" => "group folder",
        "secure" => "secret",
        "series" => "history time chart value trend metric interval period monitoring",
        "session" => "chat assistant conversation",
        "shutdown" => "stop off",
        "slice" => "range part chunk middle line output",
        "soul" => "agent",
        "source" => "location origin information branch git feed",
        "split" => "separate divide individual two",
        "stage" => "index add ready pending staging line",
        "start" => "launch run bring resume power",
        "stash" => "working change dirty local save",
        "stat" => "metric count number",
        "state" => "status active mark fixed issue update",
        "status" => {
            "state health healthy ready online command working usable indexing run clean uncommitted progress connection setup untracked available reach dirty index commit current running active up changed pending changes modified change"
        }
        "steer" => "revise plan instruction prompt direction",
        "step" => "function plugin install",
        "storage" => "size space disk file capacity history",
        "story" => "issue backlog task requirement tracker product",
        "submodule" => "nested recursive repo",
        "summarizer" => "summary report closing conclude",
        "summary" => "overview report total gist brief bullet name compact list",
        "sync" => "deploy",
        "synthesize" => "generate speak recording clip voice audio",
        "target" => "destination default upstream remote branch",
        "task" => "job",
        "template" => "preset example ready",
        "term" => "definition abbreviation",
        "test" => "check verify connect work try valid configuration validate",
        "testcase" => "case test proposed qa scenario",
        "text" => "paragraph document manual",
        "toggle" => "turn off on enable disable",
        "transfer" => "copy copying send import move",
        "transition" => "move status state done advance test stage",
        "trash" => "bin recycle deleted",
        "tree" => "hierarchy child structure",
        "triage" => "dismissed accepted triaged sort state prioritize",
        "trigger" => "automatic automatically event start fire",
        "tts" => "speech voice",
        "unattended" => "without agent automatic",
        "unstage" => "staging index remove",
        "update" => "sync refresh",
        "usage" => "token cost spend spending consumption activity credits",
        "user" => "member people team",
        "validate" => "check error invalid lint",
        "variation" | "variant" => "variation alternative option",
        "vault" => "note folder knowledge documentation obsidian",
        "version" => "history previous edit old change revision time changed log prior",
        "wf" => "automation step pipeline execution definition configured saved",
        "work" => "mine belong assign plate",
        "workflow" => "automation",
        "worktree" => "checkout",
        _ => return false,
    };
    terms.split_ascii_whitespace().any(|t| t == term)
}
