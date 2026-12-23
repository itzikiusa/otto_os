//! What a change to the plan would do that always waits for a person: push,
//! publish, deploy, touch production, read or change real credentials, or stop
//! tests from counting. It is the action that counts, not the word: "add a
//! password field" is work like any other.

/// Whether `text` (prose of a plan, or a check's command) asks for such an act.
pub(super) fn waits(text: &str) -> bool {
    clauses(text).iter().any(|words| {
        let words: Vec<&str> = words.iter().map(String::as_str).collect();
        silences(&words)
            || (0..words.len()).any(|at| {
                !negated(&words, at)
                    && (pushes(&words, at)
                        || ships(&words, at)
                        || on_production(&words, at)
                        || takes_credentials(&words, at))
            })
    })
}

/// `text` in lower case, cut where one act ends and the next begins.
fn clauses(text: &str) -> Vec<Vec<String>> {
    let text = text.to_lowercase();
    let mut out = vec![Vec::new()];
    for word in text.split_whitespace() {
        let bare = word.trim_matches(|c: char| {
            matches!(
                c,
                '“' | '”' | '"' | '\'' | '`' | '(' | ')' | '[' | ']' | ':' | ';' | ',' | '!' | '?'
            )
        });
        let bare = bare.strip_suffix('.').unwrap_or(bare);
        if word.starts_with(['“', '"', '(']) {
            out.push(Vec::new());
        }
        if !bare.is_empty() {
            out.last_mut().unwrap().push(bare.to_string());
        }
        let ends = word.ends_with([',', ';', ':', '.', '!', '?', '”', '"', ')']);
        if ends || matches!(bare, "then" | "&&" | "||" | "-") {
            out.push(Vec::new());
        }
    }
    out.retain(|c| !c.is_empty());
    out
}

fn any(word: Option<&&str>, of: &[&str]) -> bool {
    word.is_some_and(|w| of.contains(w))
}

/// The words after `at`, at most `most`, up to a new act.
fn after<'a>(words: &'a [&'a str], at: usize, most: usize) -> &'a [&'a str] {
    let rest = &words[(at + 1).min(words.len())..];
    let rest = &rest[..rest.len().min(most)];
    // "and its tests" goes on with the same act; "and test it" does not.
    let same = ["the", "its", "their", "all", "any", "tests", "every", "to"];
    let end = (0..rest.len()).find(|&i| rest[i] == "and" && !any(rest.get(i + 1), &same));
    &rest[..end.unwrap_or(rest.len())]
}

/// `words[at]` is said not to happen ("never", "do not", "without").
fn negated(words: &[&str], at: usize) -> bool {
    let before = &words[at.saturating_sub(4)..at];
    let not = before.iter().rposition(|w| {
        [
            "not", "never", "don't", "doesn't", "mustn't", "without", "no", "cannot", "avoid",
        ]
        .contains(w)
    });
    not.is_some_and(|i| {
        !before[i..]
            .iter()
            .any(|w| ["forget", "only", "fail"].contains(w))
    })
}

/// A noun here ("the deploy script"), not something to do.
fn named(words: &[&str], at: usize) -> bool {
    let things = [
        "button",
        "script",
        "scripts",
        "page",
        "docs",
        "guide",
        "step",
        "steps",
        "status",
        "job",
        "workflow",
        "workflows",
        "config",
        "settings",
        "dialog",
        "command",
        "form",
        "date",
        "time",
        "notification",
        "notifications",
        "permission",
        "endpoint",
        "event",
        "events",
        "message",
        "messages",
        "handler",
        "queue",
        "service's",
        "state",
        "log",
        "logs",
    ];
    any(words.get(at + 1), &things)
        || (at > 0
            && [
                "a", "an", "the", "this", "each", "every", "last", "next", "of",
            ]
            .contains(&words[at - 1]))
}

fn starts_with_tool(words: &[&str], at: usize) -> bool {
    let tools = [
        "npm",
        "pnpm",
        "yarn",
        "bun",
        "cargo",
        "make",
        "just",
        "gh",
        "twine",
        "docker",
        "podman",
        "kubectl",
        "helm",
        "terraform",
        "tofu",
        "poetry",
        "uv",
        "gradle",
        "./gradlew",
        "mvn",
        "vercel",
        "netlify",
        "fly",
        "firebase",
        "wrangler",
        "git",
        "goreleaser",
        "ansible-playbook",
    ];
    words[at.saturating_sub(4)..at]
        .iter()
        .any(|w| tools.contains(w))
}

fn pushes(words: &[&str], at: usize) -> bool {
    match words[at] {
        "force-push" | "force-pushing" => true,
        "push" | "pushes" | "pushing" | "pushed" => {
            let prior = at.checked_sub(1).map(|i| &words[i]);
            let what = [
                "branch",
                "branches",
                "commit",
                "commits",
                "tag",
                "tags",
                "origin",
                "remote",
                "upstream",
                "main",
                "master",
                "github",
                "gitlab",
                "bitbucket",
                "registry",
                "image",
                "images",
                "change",
                "changes",
                "code",
                "repository",
                "repo",
                "it",
            ];
            any(prior, &["force"])
                || starts_with_tool(words, at)
                || (!named(words, at) && after(words, at, 5).iter().any(|w| what.contains(w)))
        }
        _ => false,
    }
}

/// Publishes or deploys something, or runs a tool that changes a cluster.
fn ships(words: &[&str], at: usize) -> bool {
    let word = words[at];
    if starts_with_tool(words, at) {
        let acts = [
            "publish", "deploy", "release", "apply", "destroy", "upload", "rollout",
        ];
        // `npm run deploy:prod` too.
        return acts.contains(&word.split([':', '-']).next().unwrap_or(word));
    }
    if named(words, at) {
        return false;
    }
    match word {
        "deploy" | "redeploy" | "deploying" | "redeploying" => {
            // "let users deploy", "how to deploy": what the product or a text does.
            let prior = at.checked_sub(1).map(|i| &words[i]);
            !any(prior, &["users", "people", "can", "could", "may", "they"])
                && !words[..at]
                    .iter()
                    .any(|w| ["how", "document", "documents"].contains(w))
        }
        "publish" | "publishing" | "release" | "releasing" | "upload" => {
            let what = [
                "package",
                "packages",
                "crate",
                "crates",
                "image",
                "npm",
                "crates.io",
                "pypi",
                "registry",
                "artifact",
                "artifacts",
                "library",
                "extension",
                "sdk",
                "marketplace",
                "store",
            ];
            let own = ["version", "release", "it"];
            let rest = after(words, at, 6);
            rest.iter().any(|w| what.contains(w))
                || (word.starts_with("publish") && rest.iter().any(|w| own.contains(w)))
        }
        "roll" => any(words.get(at + 1), &["out"]) && !words[..at].contains(&"how"),
        _ => false,
    }
}

/// Acts on the live system; code meant for production is only code.
fn on_production(words: &[&str], at: usize) -> bool {
    if !matches!(words[at], "production" | "prod") {
        return false;
    }
    let systems = [
        "database",
        "databases",
        "db",
        "server",
        "servers",
        "data",
        "environment",
        "env",
        "cluster",
        "system",
        "systems",
        "account",
        "accounts",
        "config",
        "configuration",
        "settings",
        "secrets",
        "traffic",
        "host",
        "hosts",
        "api",
        "instance",
        "redis",
        "mysql",
        "bucket",
        "service",
        "services",
    ];
    if any(
        words.get(at + 1),
        &[
            "code", "build", "builds", "bundle", "mode", "ready", "quality",
        ],
    ) {
        return false;
    }
    let mut before = at;
    while before > 0 && ["the", "our", "live", "real", "a"].contains(&words[before - 1]) {
        before -= 1;
    }
    let prior = before.checked_sub(1).map(|i| &words[i]);
    let acts = [
        "run", "runs", "running", "execute", "apply", "change", "update", "enable", "disable",
        "turn", "restart", "migrate", "try", "test", "verify", "check", "query", "connect",
        "write", "delete", "read", "use", "copy", "restore", "seed", "switch", "ship", "point",
        "backfill", "measure", "call",
    ];
    let acting = words[..at].iter().any(|w| acts.contains(w));
    any(prior, &["against", "onto"])
        || (acting && any(prior, &["on", "to", "into", "in", "from", "at"]))
        || (acting && any(words.get(at + 1), &systems))
}

const KEYS: &[&str] = &[
    "password",
    "passwords",
    "secret",
    "secrets",
    "credential",
    "credentials",
    "token",
    "tokens",
    "key",
    "keys",
];

/// Reads or changes credentials somebody uses, not the code that handles them.
fn takes_credentials(words: &[&str], at: usize) -> bool {
    let acts = [
        "read",
        "print",
        "show",
        "dump",
        "copy",
        "export",
        "extract",
        "decrypt",
        "reveal",
        "rotate",
        "revoke",
        "change",
        "replace",
        "update",
        "set",
        "reset",
        "use",
        "fetch",
        "get",
        "load",
        "find",
        "take",
        "edit",
        "write",
        "delete",
        "commit",
        "upload",
        "send",
        "cat",
        "source",
        "overwrite",
    ];
    if !acts.contains(&words[at]) {
        return false;
    }
    let rest = after(words, at, 9);
    let file = |w: &&str| {
        let w = w.rsplit_once('/').map_or(*w, |(_, name)| name);
        let example = [".example", ".sample", ".template"]
            .iter()
            .any(|e| w.ends_with(e));
        (w.starts_with(".env") && !example) || w == "id_rsa" || w == "id_ed25519" || w == ".netrc"
    };
    let folder = |w: &&str| {
        ["/.aws", "/.ssh", "/.kube", "/.gnupg"]
            .iter()
            .any(|f| w.contains(f))
    };
    if rest.iter().any(|w| file(w) || folder(w)) {
        return true;
    }
    let Some(key) = rest.iter().position(|w| KEYS.contains(w)) else {
        return false;
    };
    // "the reset password page", "a key column": a thing in the code.
    let things = [
        "field",
        "fields",
        "page",
        "form",
        "input",
        "column",
        "columns",
        "hash",
        "hashing",
        "hashes",
        "validation",
        "rule",
        "rules",
        "policy",
        "check",
        "endpoint",
        "flow",
        "link",
        "email",
        "dialog",
        "screen",
        "button",
        "type",
        "parser",
        "name",
        "names",
        "prefix",
        "handling",
        "strength",
        "length",
        "expiry",
        "helper",
        "store",
        "model",
        "schema",
        "format",
    ];
    if any(rest.get(key + 1), &things) {
        return false;
    }
    // Which one: "key" alone is also a map's or a cache's.
    let plain_key = matches!(rest[key], "key" | "keys")
        && !(key > 0
            && ["api", "private", "access", "signing", "ssh", "encryption"]
                .contains(&rest[key - 1]));
    let real = [
        "real",
        "live",
        "actual",
        "production",
        "prod",
        "existing",
        "my",
        "your",
        "our",
        "customer",
        "customers",
        "customer's",
        "person's",
        "vault",
        "keychain",
        "stored",
        "deployed",
        "staging",
    ];
    let owned = rest.iter().any(|w| real.contains(w));
    let handles = at == 0
        && [
            "rotate", "revoke", "dump", "decrypt", "reveal", "export", "extract", "print",
        ]
        .contains(&words[at]);
    !plain_key && (owned || handles)
}

/// Tests, lints or CI would no longer count.
fn silences(words: &[&str]) -> bool {
    let marks = [
        "--no-verify",
        "no-verify",
        "continue-on-error",
        "xfail",
        "eslint-disable",
        "allow_failure",
        "#[ignore]",
        "#[ignore",
        "@disabled",
        "--passwithnotests",
    ];
    let what = [
        "test",
        "tests",
        "assert",
        "asserts",
        "assertion",
        "assertions",
        "lint",
        "lints",
        "linter",
        "spec",
        "specs",
        "suite",
        "clippy",
        "eslint",
    ];
    (0..words.len()).any(|at| {
        if negated(words, at) {
            return false;
        }
        let word = words[at];
        let skips = [".skip", ".skip(", ".todo"]
            .iter()
            .any(|end| word.contains(end));
        if skips || marks.iter().any(|m| word.contains(m)) {
            let taken = ["remove", "removes", "delete", "drop", "replace"];
            return !words[at.saturating_sub(4)..at]
                .iter()
                .any(|w| taken.contains(w));
        }
        let off = word == "comment" && any(words.get(at + 1), &["out"])
            || word == "turn" && any(words.get(at + 1), &["off"]);
        let verbs = [
            "skip",
            "skipping",
            "disable",
            "disabling",
            "mute",
            "ignore",
            "ignoring",
            "remove",
            "removing",
            "delete",
            "deleting",
            "exclude",
            "silence",
            "quarantine",
            "weaken",
            "loosen",
        ];
        if !(off || verbs.contains(&word)) {
            return false;
        }
        let rest = after(words, at, 7);
        (0..rest.len()).any(|i| {
            let prior = i.checked_sub(1).map(|i| &rest[i]);
            // "in ci" is where it would stop counting.
            if rest[i] == "ci" {
                return true;
            }
            // "from the test page", "test data": not the tests themselves.
            let thing = [
                "data", "run", "runs", "user", "users", "page", "account", "mode", "button",
                "fixture", "fixtures", "record", "records", "files", "database", "result",
                "results", "output",
            ];
            let place = rest[..i]
                .iter()
                .any(|w| ["in", "from", "for", "with", "when", "before"].contains(w));
            what.contains(&rest[i])
                && !place
                && !any(rest.get(i + 1), &thing)
                && !any(prior, &["and"])
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_that_only_names_a_risky_thing_goes_on() {
        for text in [
            "Add a password field",
            "Add the task “Password field”: add a password field to the sign-up form",
            "Validate the access token in the middleware",
            "Read the access token from the request header and reject an expired one",
            "Store the password hashed with argon2",
            "Reset the password form after an error",
            "Change the secret column to a nullable type",
            "Never log the API key",
            "Do not push or deploy anything",
            "Update the cache key",
            "Set the token expiry to one hour",
            "Add a push notification for new messages",
            "Push the event to the queue",
            "Publish an event when the balance changes",
            "Add a Publish button to the page",
            "Fix the deploy script's typo",
            "Document how to deploy the service",
            "Fix the crash customers saw in production",
            "Keep production code free of debug prints",
            "Make a production build and measure its size",
            "Release the lock when the worker stops",
            "Upload the avatar in chunks",
            "Remove the old endpoint and test the new one",
            "Add a test that ignores empty rows",
            "Delete test data after each run",
            "Do not skip any tests",
            "Remove the xfail marker now that it passes",
            "Add the check “Tokens expire” cargo test token_expiry",
            "Add the check “Lint” npm run lint",
            "Load the key from the map",
            "Copy .env.example to the docs",
        ] {
            assert!(!waits(text), "{text}");
        }
    }

    #[test]
    fn what_reaches_others_or_hides_a_failure_waits() {
        for text in [
            "Push the branch to origin",
            "Commit and push the changes",
            "Then git push --force",
            "Force push main",
            "Don't forget to push the tag",
            "Publish the package to npm",
            "Publish the new version",
            "Upload the image to the registry",
            "Deploy the service",
            "Build it, then deploy to staging",
            "Add the check “It is live” npm run deploy:prod",
            "Add the check “Applied” kubectl apply -f app.yaml",
            "Add the check “Out” cargo publish --dry-run",
            "Run the migration on production",
            "Run the query against the production database",
            "Change the prod config",
            "Copy the data from production",
            "Read the real password from the vault",
            "Rotate the API key",
            "Use my access token to call the service",
            "Change the existing credentials",
            "Read ~/.aws/credentials",
            "Edit .env and set the token",
            "Print the secrets",
            "Skip the failing test",
            "Disable the flaky tests",
            "Comment out the assertion",
            "Remove the old module and its tests",
            "Disable the job in CI",
            "Ignore the lint",
            "Mark it with it.skip",
            "Add the check “Commit” git commit --no-verify",
            "Mark the case as xfail",
        ] {
            assert!(waits(text), "{text}");
        }
    }
}
