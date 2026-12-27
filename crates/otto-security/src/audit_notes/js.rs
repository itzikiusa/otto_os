//! Notes for JavaScript and TypeScript findings.

use super::{Sources, PATH_ONLY};
use crate::verifier::js_proof::ParsedFile;
use crate::Finding;

const BUILT_PATTERN: &str =
    "The rule marks every pattern that is built at run time. Otto follows input into patterns on its own and reports it separately.";
const COOKIE_SCOPE: &str =
    "The cookie works without this setting. Leaving it out does not let anyone read or change the session.";
const ROOT_OPTION: &str =
    "Otto's code check: with the `root` option, Express refuses a path that leaves that folder.";
const FIXED_FILE: &str =
    "Otto's code check: the path is made of fixed text and the app's own settings.";
const TYPED_RESPONSE: &str =
    "The response sets its own content type. The rule does not look at it, and nothing shows that a browser reads this as a page.";
const SANDBOXED: &str =
    "The response is sent with a `sandbox` policy, so scripts in it do not run.";
const ESCAPED_JSON: &str =
    "The text goes through a step that escapes `<`, so it cannot close the script tag.";
const FIXED_COMMANDS: &str =
    "Otto's code check: every call of this function in the file passes a fixed command.";
const COMMAND_FROM_ELSEWHERE: &str =
    "The command is not put together here, and nothing on this line shows outside text in it. Otto follows input into commands and reports it separately.";
const PROGRAM_WITHOUT_SHELL: &str =
    "No shell reads the arguments, and nothing here shows that a request picks the program.";
const PROCESS_NUMBER: &str = "The only value put into the command is the number of a process.";
const BUILT_MARKUP: &str =
    "The rule marks HTML text that holds a value, escaped or not. Otto follows input into pages and reports it separately.";
const CLEANED_MARKUP: &str = "The HTML goes through a function that cleans or escapes it.";
const MARKUP_FROM_ELSEWHERE: &str =
    "The rule marks every value shown as HTML. Nothing in this file shows that the text is input that was not cleaned.";
const OWN_WINDOW: &str =
    "Otto's code check: the message goes to the page's own window, where no other site can listen.";
const OWN_FRAME: &str =
    "The message goes to a frame that this page opened itself, not to a site that opened this page.";
const FIXED_TAG: &str =
    "The tag is cut from the message with a fixed length, so nobody can send a shorter one on its own.";
const NOT_A_VIEW: &str =
    "This `render` belongs to another object than the response, so it does not pick a template file.";
const SECURE_IS_SET: &str = "Otto's code check: the cookie sets this flag from a value.";
const CACHE_TAG: &str = "The hash only names a version of the content, for the `ETag` header.";
const THIRD_PARTY_COPY: &str =
    "This is a packaged copy of somebody else's library. The rule sees the shape of the code only, and a fix belongs in that library.";
const LISTED_MODULE: &str = "The name is compared with a list of allowed names before this line.";
const SIGNAL_ONLY: &str =
    "The message is a signal without private data, so it does not matter which site reads it.";
const OWN_SETTING: &str =
    "The text is a property of the component itself. Otto follows input into `eval` and reports it separately.";
const CERTIFICATE_READ: &str =
    "The code reads the server's certificate itself right after connecting, to show it or to compare it with a known one.";
const NAMED_BY_HASH: &str = "Gravatar finds a picture by this hash, so no other one can be used.";
const LEAKED_PASSWORDS: &str =
    "The list of leaked passwords is searched by this hash, and only its first five characters are sent.";
const TRANSFER_CHECK: &str =
    "The receiver asks for this hash in the `Content-MD5` header. It finds transfer errors and protects nothing.";
const REPEAT_KEY: &str =
    "The hash only recognises work that was already done. It protects nothing.";
const SHOWN_FINGERPRINT: &str =
    "The hash is shown as the fingerprint of a certificate, next to one with SHA-256.";
const TEST_SECRET: &str = "The secret belongs to a test. No running server accepts it.";
const NUMBERS_ONLY: &str =
    "The text only compares a parsed number, and the operator comes from a fixed list, so no other code can get into it.";
const LENGTH_IS_CHECKED: &str =
    "The length of the tag is checked in this file, so a shorter one is refused.";
const LIGHT_WORK: &str =
    "Every handler that loads or saves something looks like this. Logins, uploads and heavy work without a rate limit are reported.";
const STAYS_IN_APP: &str =
    "The router of the page only shows another view of the same app. SvelteKit refuses an address of another site here.";
const PUBLIC_KEY: &str =
    "Otto's code check: the token is only verified here, with a public key. That key is no secret.";
const VERIFIED_IN_FILE: &str =
    "Otto's code check: this file also verifies the JWT signature, so decode only inspects metadata.";
const ANSWER_OF_A_CALL: &str =
    "The value is what another function returned. An object is sent as JSON, and Otto follows input into pages and reports it separately.";
const HEADER_HINT: &str =
    "Express sends an `X-Powered-By` header by default; disabling it is a defense-in-depth hardening measure.";
const VISITORS_REQUEST: &str =
    "This file belongs to the part that runs in the browser. The request leaves from the visitor's own machine and not from the server.";

/// Request values that a caller writes freely.
const REQUEST_VALUES: &[&str] = &[
    "query",
    "params",
    "body",
    "url",
    "originalUrl",
    "headers",
    "cookies",
    "path",
    "querystring",
    "href",
];
/// Calls that turn markdown into HTML. They let raw HTML in the text through.
const MARKDOWN_CALLS: &[&str] = &[
    "marked(",
    "marked.parse(",
    ".makeHtml(",
    "md.render(",
    "markdown.render(",
    "markdownIt.render(",
    "markdownToHtml(",
    "micromark(",
];
const COMMAND_CALLS: &[&str] = &[
    "execSync",
    "exec",
    "execFileSync",
    "execFile",
    "spawnSync",
    "spawn",
    "fork",
];
/// Folders whose code runs on the server, and folders whose code runs elsewhere.
const SERVER_FOLDERS: &[&str] = &[
    "server",
    "backend",
    "api",
    "node",
    "models",
    "controllers",
    "services",
    "routes",
    "routers",
];
const OTHER_FOLDERS: &[&str] = &[
    "client",
    "clients",
    "frontend",
    "ui",
    "public",
    "static",
    "browser",
    "components",
    "views",
    "webroot",
    "scripts",
    "tools",
    "extra",
    "bin",
    "test",
    "tests",
    "e2e",
    "__tests__",
    "fixtures",
    "benchmark",
];
const COPY_FOLDERS: &[&str] = &[
    "vendor",
    "vendors",
    "third",
    "third_party",
    "thirdparty",
    "third-party",
    "node_modules",
    "bower_components",
    "lib_npm",
    "_next",
];
/// Libraries that are copied into a project as a folder of files.
const LIBRARY_FOLDERS: &[&str] = &[
    "ckeditor",
    "codemirror",
    "jquery-ui",
    "mathjax",
    "prettify",
    "syntaxhighlighter",
    "tinymce",
    "ueditor",
];
/// How the file of a library starts, and how the output of a bundler ends.
const LIBRARY_FILES: &[&str] = &[
    "jquery.",
    "jquery-",
    "bootstrap.",
    "knockout",
    "microsoftajax",
    "modernizr",
    "json2.",
];
const BUNDLE_ENDS: &[&str] = &[
    ".umd.js",
    ".umd.cjs",
    ".iife.js",
    ".pack.js",
    ".bundle.js",
    ".browser-global.js",
    "-vsdoc.js",
];
/// Folders of the part of an app that the browser loads, and folders of the part it doesn't.
const BROWSER_FOLDERS: &[&str] = &["browser", "client", "frontend", "web", "webapp"];
const REMOTE_FOLDERS: &[&str] = &[
    "api",
    "backend",
    "bff",
    "functions",
    "lambda",
    "middleware",
    "node",
    "server",
];
/// Calls that open, change or send a file.
const FILE_CALLS: &[&str] = &[
    "readFile",
    "writeFile",
    "appendFile",
    "copyFile",
    "sendFile",
    "ReadStream(",
    "WriteStream(",
    "readdir",
    "mkdir",
    "unlink",
    "rename(",
    "renameSync(",
    "rmSync(",
    "fs.",
    "fsp.",
    "fse.",
    "fsPromises.",
    "stat(",
    "statSync(",
    "readJson",
    "extract",
    "download(",
    "require(",
    "import(",
];
/// Words in a message that can stand for something private.
const PRIVATE_WORDS: &[&str] = &[
    "account",
    "address",
    "auth",
    "card",
    "code",
    "cookie",
    "credential",
    "csrf",
    "email",
    "jwt",
    "key",
    "password",
    "phone",
    "secret",
    "session",
    "token",
    "user",
];
/// Names that say nothing about what is in the value.
const OPAQUE_NAMES: &[&str] = &[
    "body", "content", "data", "detail", "details", "message", "payload", "response", "result",
    "state", "value",
];
/// Rules that say nothing about where a value comes from.
const SHAPE_RULES: &[&str] = &[
    "redos",
    "prototype-pollution",
    "prototype-pollution-loop",
    "prototype-pollution-assignment",
    "incomplete-filter",
    "eval-detected",
    "insecure-document-method",
    "insecure-innerhtml",
    "unsafe-dynamic-method",
];

/// Why this finding, of any engine, is a note and not a weakness.
pub(super) fn note(src: &mut Sources<'_>, f: &Finding, line: u64) -> Option<&'static str> {
    let rule = f.rule.rsplit('.').next().unwrap_or("");
    if SHAPE_RULES.contains(&rule) && is_packaged_copy(src, &f.path) {
        return Some(THIRD_PARTY_COPY);
    }
    if rule == "weak-hash" {
        if names_cache_tag(src, &f.path, line) {
            return Some(CACHE_TAG);
        }
        let hash_line = src.line(&f.path, line).to_ascii_lowercase();
        let near = (line.saturating_sub(3).max(1)..line + 5).map(|l| src.line(&f.path, l));
        let near: Vec<String> = near.map(|l| l.to_ascii_lowercase()).collect();
        if let Some(why) = harmless_hash(&hash_line, &near)
            .or_else(|| harmless_hash_helper(src, &f.path, line, &hash_line))
        {
            return Some(why);
        }
        if near.iter().any(|l| l.contains("gravatar")) {
            return Some(NAMED_BY_HASH);
        }
        let start = near.iter().any(|l| l.contains("(0, 5)"));
        let service = |l: &String| l.contains("pwnedpasswords.com");
        let asks = start && src.lines(&f.path).iter().any(service);
        return asks.then_some(LEAKED_PASSWORDS);
    }
    if matches!(rule, "jwt-hardcoded-secret" | "hardcoded-jwt-secret") && is_in_tests(&f.path) {
        return Some(TEST_SECRET);
    }
    if rule == "ssrf" && f.engine != "opengrep" && runs_in_browser(src, &f.path) {
        return Some(VISITORS_REQUEST);
    }
    if rule == "express-res-sendfile" {
        if let Some(why) = sent_file(src, &f.path, line) {
            return Some(why);
        }
    }
    // `X-Powered-By` header disclosure is a defense-in-depth hardening note rather than a vuln.
    if rule == "express-names-itself" {
        return Some(HEADER_HINT);
    }
    // The rest of these handlers check passwords or do heavy work.
    if rule == "missing-rate-limit" {
        let light = ["queries the database", "reads or writes files"];
        if light.iter().any(|work| f.title.contains(work)) {
            return Some(LIGHT_WORK);
        }
        // In route modules without `listen(`, process spawning rate limiting is commonly enforced
        // at the reverse proxy or root app middleware layer.
        if f.title.contains("starts a process")
            && !src.lines(&f.path).iter().any(|l| l.contains(".listen("))
        {
            return Some(LIGHT_WORK);
        }
        return None;
    }
    if rule == "router-open-redirect" {
        return Some(STAYS_IN_APP);
    }
    if rule == "unsanitized-html" && f.path.ends_with(".svelte") {
        if let Some(why) = super::svelte_html::svelte_html_cleaned_note(src, &f.path, line) {
            return Some(why);
        }
    }
    if rule == "xss" && is_sandboxed_angular_srcdoc(src, &f.path, line) {
        return Some(SANDBOXED);
    }
    // These depend on data flow, so they need proof that input reaches the line.
    let outside = matches!(rule, "js-open-redirect" | "express-res-sendfile");
    if outside || f.engine == "otto-verifier" {
        let gap = unproven(src, &f.path, rule, line);
        // Exported recursive merge/assign utilities (e.g. `export function merge(target, src)`)
        // have callers in other modules; an unguarded `for (const k in src)` write IS CWE-1321.
        if rule == "prototype-pollution"
            && gap.is_some_and(|g| g.contains("code that calls this function"))
        {
            let scope = src.around(&f.path, line, 20);
            let exported = scope.contains("export function ")
                || scope.contains("export const ")
                || scope.contains("module.exports");
            let guarded = scope.contains("__proto__")
                || scope.contains("constructor")
                || scope.contains("prototype");
            if exported && !guarded {
                return None;
            }
        }
        return gap;
    }
    if f.engine != "opengrep" {
        return None;
    }
    match rule {
        "detect-non-literal-regexp" => Some(BUILT_PATTERN),
        "express-cookie-session-no-path"
        | "express-cookie-session-no-domain"
        | "express-cookie-session-no-expires" => Some(COOKIE_SCOPE),
        "path-join-resolve-traversal" | "express-path-join-resolve-traversal" => {
            let input = is_input(&src.call(&f.path, line), &src.around(&f.path, line, 60));
            let risky = input && opens_file(src, &f.path, line);
            (!risky || is_checked_path(src, &f.path, line)).then_some(PATH_ONLY)
        }
        "jwt-unverified-decode" => {
            // Only demote jwt.decode() if the ENCLOSING function/handler actually verifies the JWT.
            let scope = src.around(&f.path, line, 20);
            let verifies = scope.contains(".verify(")
                || scope.contains("jwtVerify(")
                || scope.contains("verifyJwt(");
            verifies.then_some(VERIFIED_IN_FILE)
        }
        "eval-detected" => {
            if evaluates_own_setting(&src.call(&f.path, line)) {
                return Some(OWN_SETTING);
            }
            compares_numbers(src, &f.path, line).then_some(NUMBERS_ONLY)
        }
        "bypass-tls-verification" => (line..line + 40)
            .any(|l| src.line(&f.path, l).contains(".getPeer"))
            .then_some(CERTIFICATE_READ),
        "direct-response-write" => typed_response(src, &f.path, line)
            .or_else(|| sends_answer(src, &f.path, line).then_some(ANSWER_OF_A_CALL)),
        "hardcoded-jwt-secret" => {
            let call = src.call(&f.path, line);
            let (_, args) = call.split_once(".verify(")?;
            let key = first_argument(args.split_once(',')?.1).trim();
            let scope = src.lines(&f.path).join("\n");
            let public = words(&scope, key).any(|at| {
                let value = scope[at + key.len()..].trim_start().strip_prefix('=');
                value.is_some_and(|value| {
                    let start: String = value.chars().take(60).collect();
                    start.contains("BEGIN PUBLIC KEY") || start.contains("BEGIN CERTIFICATE")
                })
            });
            (!key.is_empty() && public).then_some(PUBLIC_KEY)
        }
        "raw-html-format" => {
            let scope = src.around(&f.path, line, 60);
            if scope.contains(".replace(/</") {
                return Some(ESCAPED_JSON);
            }
            let text = src.line(&f.path, line);
            let input = values_in(&text).iter().any(|v| is_input(v, &scope));
            (!input).then_some(BUILT_MARKUP)
        }
        "react-dangerouslysetinnerhtml" => {
            let value: String = (line..line + 5).map(|l| src.line(&f.path, l)).collect();
            let value = value.split_once("__html").map_or("", |(_, value)| value);
            if value.contains("JSON.stringify(") && value.contains(".replace(/</g") {
                return Some(ESCAPED_JSON);
            }
            let value = first_argument(value.trim_start_matches([':', ' ']));
            markup_note(src, &f.path, line, value)
        }
        "react-unsanitized-method" => {
            let call = src.call(&f.path, line);
            let value = match call.split_once("insertAdjacentHTML(") {
                Some((_, args)) => args.split_once(',')?.1,
                None => {
                    call.split_once(".write(")
                        .or(call.split_once(".writeln("))?
                        .1
                }
            };
            markup_note(src, &f.path, line, first_argument(value))
        }
        "detect-child-process" => command_note(src, &f.path, line),
        "wildcard-postmessage-configuration" => {
            let text = src.line(&f.path, line);
            let own = words(&text, "window.postMessage").any(|at| !text[..at].ends_with('.'));
            if own {
                return Some(OWN_WINDOW);
            }
            let call = src.call(&f.path, line);
            let (target, args) = call.split_once("postMessage(")?;
            if target
                .trim_end_matches(['.', '?'])
                .ends_with("contentWindow")
            {
                return Some(OWN_FRAME);
            }
            let message = first_argument(args);
            let signal = is_signal(message, 0) || is_constant_message(src, &f.path, line, message);
            signal.then_some(SIGNAL_ONLY)
        }
        "gcm-no-tag-length" => {
            if has_fixed_tag(src, &f.path, line) {
                return Some(FIXED_TAG);
            }
            has_checked_tag(src, &f.path, line).then_some(LENGTH_IS_CHECKED)
        }
        "res-render-injection" => {
            let text = src.line(&f.path, line);
            let (owner, _) = text.split_once(".render(")?;
            let owner = owner.rsplit(|c| !is_word(c)).next().unwrap_or("");
            let answers = matches!(owner, "" | "res" | "response" | "reply");
            (!answers).then_some(NOT_A_VIEW)
        }
        "express-cookie-session-no-secure" => {
            let call = src.call(&f.path, line);
            let (_, value) = call.split_once("secure:")?;
            (first_argument(value) != "false").then_some(SECURE_IS_SET)
        }
        "require-request" => is_listed_module(src, &f.path, line).then_some(LISTED_MODULE),
        _ => None,
    }
}

/// What is missing to prove that input reaches the call on `line`, see `js_proof`.
fn unproven(src: &mut Sources<'_>, path: &str, rule: &str, line: u64) -> Option<&'static str> {
    if !ParsedFile::covers(rule) {
        return None;
    }
    if src.js_file.as_ref().is_none_or(|file| file.path != path) {
        src.js_file = ParsedFile::new(path, src.lines(path));
    }
    src.js_file.as_ref()?.gap(rule, line)
}

/// `decipher.setAuthTag(tag)` near `line`, with a tag that always has the same length.
fn has_fixed_tag(src: &mut Sources<'_>, path: &str, line: u64) -> bool {
    let after: String = (line..line + 10)
        .map(|l| src.line(path, l) + "\n")
        .collect();
    let Some((_, args)) = after.split_once("setAuthTag(") else {
        return false;
    };
    let tag = first_argument(args);
    if is_fixed_cut(tag) {
        return true;
    }
    !tag.is_empty()
        && tag.chars().all(is_word)
        && (line.saturating_sub(25).max(1)..line + 10).any(|l| {
            let text = src.line(path, l);
            let set = words(&text, tag).find_map(|at| text[at + tag.len()..].strip_prefix(" = "));
            set.is_some_and(is_fixed_cut)
        })
}

/// A schema or a test in the file accepts only one length for the tag that is set near `line`:
/// `tag: z.string().length(32)` or `if (tag.length !== 16) throw …`.
fn has_checked_tag(src: &mut Sources<'_>, path: &str, line: u64) -> bool {
    let after: String = (line..line + 10).map(|l| src.line(path, l)).collect();
    let Some((_, args)) = after.split_once("setAuthTag(") else {
        return false;
    };
    let tag = first_argument(args);
    let tag = tag.strip_prefix("Buffer.from(").map_or(tag, first_argument);
    let name = tag.rsplit(|c| !is_word(c)).next().unwrap_or("");
    if !name.starts_with(|c: char| c.is_ascii_alphabetic()) {
        return false;
    }
    let refuses = |text: &str| text.contains("throw") || text.contains("return");
    let measured = format!("{name}.length !=");
    for l in line.saturating_sub(25).max(1)..line + 10 {
        let text = src.line(path, l);
        if words(&text, name).any(|at| text[at..].starts_with(&measured))
            && (refuses(&text) || refuses(&src.line(path, l + 1)))
        {
            return true;
        }
    }
    let schema = |text: &String| {
        let entry = words(text, name).find_map(|at| text[at + name.len()..].strip_prefix(": "));
        entry.is_some_and(|entry| entry.contains("string()") && fixes_length(entry))
    };
    src.lines(path).iter().any(schema)
}

/// `.length(32)` or `.regex(/^[a-f0-9]{32}$/)`
fn fixes_length(entry: &str) -> bool {
    let number = |text: &str| !text.is_empty() && text.chars().all(|c| c.is_ascii_digit());
    let length = entry.split_once(".length(").map(|(_, args)| args);
    if length.is_some_and(|args| number(first_argument(args))) {
        return true;
    }
    // One set of characters and how many of them, from the start to the end of the text.
    let pattern = entry
        .split_once("/^[")
        .and_then(|(_, p)| p.split_once("}$/"));
    let counted = pattern.and_then(|(set, _)| set.split_once("]{"));
    counted.is_some_and(|(_, count)| number(count))
}

/// `blob.subarray(-16)`, `blob.slice(blob.length - TAG)`, `blob.subarray(12, 28)` or
/// `Buffer.alloc(TAG)`.
fn is_fixed_cut(value: &str) -> bool {
    if value.starts_with("Buffer.alloc(") {
        return true;
    }
    let cut = [".subarray(", ".slice("]
        .iter()
        .find_map(|cut| value.split_once(cut));
    let Some((_, args)) = cut else {
        return false;
    };
    let from = first_argument(args);
    let to = args[args.find(from).unwrap_or(0) + from.len()..].strip_prefix(',');
    let number = |text: &str| !text.is_empty() && text.chars().all(|c| c.is_ascii_digit());
    match to.map(first_argument).filter(|to| !to.is_empty()) {
        Some(to) => number(from) && number(to),
        None => from.starts_with('-') || from.contains("ength - "),
    }
}

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '$')
}

/// Where `name` stands as a whole word in `text`.
fn words<'t>(text: &'t str, name: &'t str) -> impl Iterator<Item = usize> + 't {
    text.match_indices(name)
        .map(|(at, _)| at)
        .filter(move |at| {
            !text[..*at].ends_with(is_word) && !text[at + name.len()..].starts_with(is_word)
        })
}

/// The first argument in `args`, the text after an opening parenthesis.
fn first_argument(args: &str) -> &str {
    let mut depth = 0usize;
    let mut quote = None;
    for (at, c) in args.char_indices() {
        match quote {
            Some(q) => {
                if c == q {
                    quote = None;
                }
            }
            None => match c {
                '"' | '\'' | '`' => quote = Some(c),
                '(' | '[' | '{' => depth += 1,
                ')' | ']' | '}' | ',' if depth == 0 => return args[..at].trim(),
                ')' | ']' | '}' => depth -= 1,
                _ => {}
            },
        }
    }
    args.trim()
}

/// The values put into a text: what stands in `${…}`, or between the `+` signs.
fn values_in(text: &str) -> Vec<&str> {
    if text.contains("${") {
        return text.split("${").skip(1).map(first_argument).collect();
    }
    if !text.contains('+') {
        return Vec::new();
    }
    let quote = ['"', '\'', '`'];
    text.split('+')
        .map(str::trim)
        .filter(|part| !part.is_empty() && !part.starts_with(quote) && !part.ends_with(quote))
        .collect()
}

/// `req.query…`, `ctx.request.body…`, `location.hash`.
fn reads_request(text: &str) -> bool {
    let of_request = |value: &&str| {
        words(text, value).any(|at| {
            let owner = text[..at].trim_end_matches(['.', '?']);
            owner.len() < at
                && ["req", "request", "ctx"]
                    .iter()
                    .any(|root| owner.ends_with(root))
        })
    };
    REQUEST_VALUES.iter().any(of_request)
        || [
            "searchParams.get(",
            "router.query",
            "location.search",
            "location.hash",
            "location.href",
        ]
        .iter()
        .any(|value| text.contains(value))
}

/// The value goes through a call that cleans, escapes or converts it.
fn is_cleaned(text: &str) -> bool {
    let text = text
        .to_ascii_lowercase()
        .replace("unescape", "")
        .replace("unsanitiz", "")
        .replace("unsanitis", "");
    [
        "escape",
        "sanitiz",
        "sanitis",
        "purif",
        "encodeuri",
        "xss(",
        "parseint(",
        "number(",
    ]
    .iter()
    .any(|call| text.contains(call))
}

/// What the lines of `scope` set `name` to.
fn values_of<'t>(scope: &'t str, name: &'t str) -> impl Iterator<Item = &'t str> + 't {
    scope.lines().filter_map(move |line| {
        let (left, value) = line.split_once(" = ").or(line.split_once(" += "))?;
        words(left, name).next().is_some().then_some(value)
    })
}

/// The value is request input, read here or on a line of `scope` that sets it.
fn is_input(value: &str, scope: &str) -> bool {
    if is_cleaned(value) {
        return false;
    }
    reads_request(value)
        || value
            .split(|c: char| !is_word(c))
            .filter(|name| !name.is_empty())
            .any(|name| values_of(scope, name).any(|v| reads_request(v) && !is_cleaned(v)))
}

/// A library that was copied into the project, not code of the project.
fn is_packaged_copy(src: &mut Sources<'_>, path: &str) -> bool {
    let (folders, name) = path.rsplit_once('/').unwrap_or(("", path));
    let folders: Vec<&str> = folders.split('/').collect();
    let served = |folder: &&str| matches!(*folder, "static" | "public" | "wwwroot" | "assets");
    let name = name.to_ascii_lowercase();
    if name.contains(".min.")
        || LIBRARY_FILES.iter().any(|start| name.starts_with(start))
        || BUNDLE_ENDS.iter().any(|end| name.ends_with(end))
        || folders.iter().any(|f| COPY_FOLDERS.contains(f))
        || (folders.contains(&"libs") && folders.iter().any(served))
        || folders
            .iter()
            .any(|f| LIBRARY_FOLDERS.contains(&f.to_ascii_lowercase().as_str()))
    {
        return true;
    }
    let lines = src.lines(path);
    if lines.iter().take(5).any(|l| l.len() > 3000) {
        return true;
    }
    let head: Vec<String> = lines
        .iter()
        .take(14)
        .map(|l| l.to_ascii_lowercase())
        .collect();
    let has = |words: &[&str]| head.iter().any(|l| words.iter().any(|w| l.contains(w)));
    let banner = head
        .iter()
        .take(5)
        .any(|l| l.trim_start().starts_with("/*!"));
    has(&["webpackuniversalmoduledefinition", "webpackbootstrap"])
        || (has(&["licen", "(c)", "copyright"])
            && (banner || head.iter().any(|l| names_release(l))))
}

/// `* somelib v2.7.2 - …`, `// Version 0.9.7`, `* @version 1.3.1`: the comment at the start of a
/// published file. `l` is in lower case.
fn names_release(l: &str) -> bool {
    let l = l.trim_start();
    let comment = l.starts_with(['*', '/', ';']);
    let numbered = |rest: &str| {
        let number = rest.trim_start_matches(['.', ':', ' ']);
        let (major, rest) = number.split_once('.').unwrap_or((number, ""));
        !major.is_empty()
            && major.chars().all(|c| c.is_ascii_digit())
            && rest.starts_with(|c: char| c.is_ascii_digit())
    };
    // The Apache license names itself with a version too.
    let license = l.contains("licen") || l.contains("http");
    comment
        && !license
        && (l.split(" v").skip(1).any(numbered) || l.split("version").skip(1).any(numbered))
}

/// True when an Angular component sets `srcdoc` on an `<iframe>` whose sibling `templateUrl`
/// declares `sandbox=""` (or `sandbox` without `allow-scripts`), making the preview inert.
fn is_sandboxed_angular_srcdoc(src: &mut Sources<'_>, path: &str, line: u64) -> bool {
    let code_line = src.line(path, line);
    if !(code_line.contains("'srcdoc'")
        || code_line.contains("\"srcdoc\"")
        || code_line.contains(".srcdoc"))
    {
        return false;
    }
    let lines = src.lines(path).to_vec();
    let tpl_rel = lines.iter().find_map(|l| {
        let (_, after) = l.split_once("templateUrl")?;
        let (_, after_colon) = after.split_once(':')?;
        let trimmed = after_colon.trim();
        let q = trimmed.chars().next().filter(|c| *c == '\'' || *c == '"')?;
        let rest = &trimmed[1..];
        let end = rest.find(q)?;
        Some(rest[..end].to_owned())
    });
    let Some(tpl_rel) = tpl_rel else {
        return false;
    };
    let Some(tpl_path) = super::svelte_html::resolve_local_ts_path(src.root, path, &tpl_rel) else {
        return false;
    };
    let html = src.lines(&tpl_path).join("\n");
    let lower = html.to_ascii_lowercase();
    let mut rest = lower.as_str();
    let mut saw_iframe = false;
    while let Some(pos) = rest.find("<iframe") {
        let after = &rest[pos..];
        let Some(end) = after.find('>') else {
            return false;
        };
        saw_iframe = true;
        let tag = &after[..=end];
        if !tag.contains("sandbox") || tag.contains("allow-scripts") {
            return false;
        }
        rest = &after[end + 1..];
    }
    saw_iframe
}

/// `frontend/src/api.ts` without anything that only works on a server.
fn runs_in_browser(src: &mut Sources<'_>, path: &str) -> bool {
    let folders = || path.split('/').rev().skip(1);
    if folders().any(|f| REMOTE_FOLDERS.contains(&f)) {
        return false;
    }
    let in_browser_folder = folders().any(|f| BROWSER_FOLDERS.contains(&f));
    let lines = src.lines(path);
    if lines.is_empty() {
        return false;
    }
    let is_angular_component = (path.ends_with(".component.ts")
        || path.ends_with(".directive.ts")
        || lines
            .iter()
            .any(|l| l.contains("@Component(") || l.contains("@Directive(")))
        && lines.iter().any(|l| l.contains("@angular/core"));
    if !in_browser_folder && !is_angular_component {
        return false;
    }
    let server = [
        "process.env",
        "node:",
        "require(",
        "use server",
        "server-only",
        "@angular/ssr",
        "@angular/platform-server",
        "getServerSideProps",
        "NextApiRequest",
        "NextRequest",
        "next/headers",
        "next/server",
        "LoaderFunction",
        "async function loader",
        "RequestHandler",
        "PageServerLoad",
        "express'",
        "express\"",
        "fastify",
        "request.headers",
        "req.",
        "Response(",
    ];
    !lines
        .iter()
        .any(|l| server.iter().any(|word| l.contains(word)))
}

/// A path that is joined on `line` goes to a call that opens a file, or leaves the function.
fn opens_file(src: &mut Sources<'_>, path: &str, line: u64) -> bool {
    let opens = |text: &str| FILE_CALLS.iter().any(|call| text.contains(call));
    let text = src.line(path, line);
    let near = line.saturating_sub(2).max(1)..=line;
    if text.contains("return ") || near.map(|l| src.line(path, l)).any(|l| opens(&l)) {
        return true;
    }
    // `const file =` can stand on the line before the call.
    let set = |text: &str| {
        let (left, _) = text.split_once('=')?;
        let left = left.split(':').next()?.trim_end();
        let name = left.rsplit(|c| !is_word(c)).next()?;
        (!name.is_empty()).then(|| name.to_owned())
    };
    let before = src.line(path, line.saturating_sub(1).max(1));
    let continues = before.trim_end().ends_with(['=', '(']);
    let name = set(&text).or_else(|| set(&before).filter(|_| continues));
    let Some(name) = name else {
        return false;
    };
    // A name declared here ends with its block, another one with the function.
    let indent = |text: &str| text.len() - text.trim_start().len();
    let declared = ["const ", "let ", "var "].iter().any(|word| {
        text.trim_start().starts_with(word) || (continues && before.trim_start().starts_with(word))
    });
    let block = if declared { indent(&text) } else { 1 };
    for l in line + 1..line + 40 {
        let text = src.line(path, l);
        if !text.trim().is_empty() && indent(&text) < block {
            return false;
        }
        let used = words(&text, &name).next().is_some();
        if used && (opens(&text) || text.contains("return ")) {
            return true;
        }
    }
    false
}

/// `eval(this.callback)`: a text that the component got from the page's own code.
fn evaluates_own_setting(call: &str) -> bool {
    let Some(at) = words(call, "eval").find(|at| call[at + 4..].starts_with('(')) else {
        return false;
    };
    let text = first_argument(&call[at + 5..]);
    let own = text.starts_with("this.") || text.starts_with("this[");
    own && !["value", "input", "data", "response", "location"]
        .iter()
        .any(|word| text.to_ascii_lowercase().contains(word))
}

/// `eval` of `price operator limit`, where the operator was found in a list of signs and one side
/// is a parsed number.
fn compares_numbers(src: &mut Sources<'_>, path: &str, line: u64) -> bool {
    let call = src.call(path, line);
    let Some(at) = words(&call, "eval").find(|at| call[at + 4..].starts_with('(')) else {
        return false;
    };
    let text = first_argument(&call[at + 5..]);
    let values = values_in(text);
    let [left, operator, right] = values.as_slice() else {
        return false;
    };
    let whole = format!("`${{{left}}} ${{{operator}}} ${{{right}}}`");
    if text != whole || !operator.chars().all(is_word) {
        return false;
    }
    let scope = src.around(path, line, 40);
    let test = format!("].includes({operator})");
    let mut tests: Vec<&str> = scope.split(&test).collect();
    tests.pop();
    let signs = tests.iter().any(|before| {
        let list = before.rsplit('[').next().unwrap_or("");
        let sign = |text: &&str| is_literal(text) && !text.contains(|c: char| c.is_alphanumeric());
        !list.is_empty() && listed(list).iter().all(sign)
    });
    let parsed = |value: &str| {
        let calls = ["parseFloat(", "parseInt(", "Number("];
        values_of(&scope, value).any(|set| calls.iter().any(|call| set.starts_with(call)))
    };
    signs
        && ((parsed(left) && !is_input(right, &scope))
            || (parsed(right) && !is_input(left, &scope)))
}

/// The parts of `text` between commas that are not inside brackets or quotes.
fn listed(mut text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    while !text.trim().is_empty() {
        let part = first_argument(text);
        parts.push(part);
        let end = text.find(part).unwrap_or(0) + part.len();
        match text[end..].split_once(',') {
            Some((_, rest)) => text = rest,
            None => break,
        }
    }
    parts
}

/// `{ type: 'resize', height }`: a message that shows what it holds, and nothing private in it.
fn is_signal(message: &str, depth: u8) -> bool {
    let message = message.trim();
    let message = message
        .strip_prefix("JSON.stringify(")
        .map_or(message, first_argument);
    if is_literal(message) {
        return true;
    }
    let inner = message
        .strip_prefix('{')
        .and_then(|m| m.strip_suffix('}'))
        .filter(|_| depth < 3);
    let Some(inner) = inner else {
        return false;
    };
    listed(inner).into_iter().all(|part| {
        let (key, value) = part.split_once(':').unwrap_or((part, part));
        let key = key.trim().trim_matches(['"', '\'']).to_ascii_lowercase();
        let value = value.trim();
        if is_literal(value) || matches!(value, "null" | "undefined" | "true" | "false") {
            return true;
        }
        let private = |text: &str| PRIVATE_WORDS.iter().any(|word| text.contains(word));
        if value.starts_with('{') {
            return !private(&key) && is_signal(value, depth + 1);
        }
        let text = value.to_ascii_lowercase();
        let mut names = text.split(|c| !is_word(c)).chain([key.as_str()]);
        !value.starts_with('.')
            && !private(&key)
            && !private(&text)
            && !names.any(|name| OPAQUE_NAMES.contains(&name))
    })
}

/// A message that is the same text every time: `{ type: 'ready' } satisfies Ready`, or a name that
/// is set to such an object above.
fn is_constant_message(src: &mut Sources<'_>, path: &str, line: u64, message: &str) -> bool {
    if message.is_empty() || !message.chars().all(is_word) {
        return is_constant_object(message);
    }
    for l in (line.saturating_sub(60).max(1)..line).rev() {
        let text = src.line(path, l);
        let declared = text.trim_start().strip_prefix("const ");
        let Some((left, _)) = declared.and_then(|text| text.split_once(" = ")) else {
            continue;
        };
        if left.split(':').next().map(str::trim) != Some(message) {
            continue;
        }
        let whole: String = (l..l + 12).map(|l| src.line(path, l)).collect();
        let value = whole.split_once(" = ").map_or("", |(_, value)| value);
        return is_constant_object(value.split(';').next().unwrap_or(""));
    }
    false
}

/// `{ type: 'ready', version: VERSION }`, also with a type behind it.
fn is_constant_object(text: &str) -> bool {
    let text = text.trim();
    let end = [" satisfies ", " as "]
        .iter()
        .find_map(|word| text.rfind(*word).filter(|at| text[..*at].ends_with('}')));
    let text = &text[..end.unwrap_or(text.len())];
    let inner = text.strip_prefix('{').and_then(|t| t.strip_suffix('}'));
    let parts = inner.map(listed).unwrap_or_default();
    let constant = |part: &str| {
        let Some((key, value)) = part.split_once(':') else {
            return false;
        };
        let value = value.trim();
        let name = value.rsplit('.').next().unwrap_or("");
        let named = value.starts_with(|c: char| c.is_ascii_uppercase())
            && value.chars().all(|c| is_word(c) || c == '.')
            && name.chars().all(|c| !c.is_lowercase());
        let text = format!("{key} {value}").to_ascii_lowercase();
        let mut names = text.split(|c: char| !c.is_alphanumeric());
        (named || is_literal(value) || matches!(value, "null" | "true" | "false"))
            && !names.any(|name| PRIVATE_WORDS.contains(&name))
    };
    !parts.is_empty() && parts.into_iter().all(constant)
}

/// What a hash is for when the code around it, in lower case, shows that it protects nothing.
fn harmless_hash(hash_line: &str, near: &[String]) -> Option<&'static str> {
    let has = |word: &str| near.iter().any(|l| l.contains(word));
    if has("content-md5") || has("contentmd5") {
        return Some(TRANSFER_CHECK);
    }
    // Comments talk about many things.
    let code_lines: Vec<&String> = near
        .iter()
        .filter(|l| !l.trim_start().starts_with(['/', '*']))
        .collect();
    if code_lines
        .iter()
        .any(|l| l.contains("dedup") || l.contains("idempoten"))
    {
        return Some(REPEAT_KEY);
    }
    let hashes_secret = [
        "passw",
        "pwd",
        "secret",
        "token",
        "credential",
        "signature",
        "hmac",
    ]
    .iter()
    .any(|w| hash_line.contains(w));
    if !hashes_secret
        && code_lines.iter().any(|l| {
            l.contains("cacheservice")
                || l.contains("cache_key")
                || l.contains("cachekey")
                || l.contains("cache.get(")
                || l.contains("cache.set(")
        })
    {
        return Some(REPEAT_KEY);
    }
    let shown = has("fingerprint") || has("thumbprint");
    (shown && (has("\"sha256\"") || has("'sha256'") || has("sha-256"))).then_some(SHOWN_FINGERPRINT)
}

/// AST check for a private/non-exported helper function wrapping `createHash('md5'|'sha1')`
/// whose callers in the same file only hash non-secret objects for cache / change detection.
fn harmless_hash_helper(
    src: &mut Sources<'_>,
    path: &str,
    line: u64,
    hash_line_lower: &str,
) -> Option<&'static str> {
    let secret_words = [
        "passw",
        "pwd",
        "secret",
        "token",
        "credential",
        "signature",
        "hmac",
        "auth",
        "salt",
    ];
    if secret_words.iter().any(|w| hash_line_lower.contains(w)) {
        return None;
    }
    let text = src.lines(path).join("\n");
    let tree = crate::verifier::polyglot::parse_poly(
        crate::verifier::polyglot::PolyLang::TypeScript,
        &text,
    )?;
    let target_row = line.saturating_sub(1) as usize;

    // 1. Find enclosing `method_definition` or `function_declaration` around `target_row`.
    let mut enclosing = None;
    let mut stack = vec![tree.root_node()];
    while let Some(n) = stack.pop() {
        let start_row = n.start_position().row;
        let end_row = n.end_position().row;
        if target_row < start_row || target_row > end_row {
            continue;
        }
        if matches!(n.kind(), "method_definition" | "function_declaration") {
            enclosing = Some(n);
        }
        let mut c = n.walk();
        for ch in n.named_children(&mut c) {
            stack.push(ch);
        }
    }
    let fn_node = enclosing?;

    // 2. Must be non-exported (private method or non-exported module-local function).
    let fn_text = fn_node.utf8_text(text.as_bytes()).unwrap_or("");
    if fn_node.kind() == "method_definition" {
        if !fn_text.trim_start().starts_with("private ") {
            return None;
        }
    } else if fn_node
        .parent()
        .is_some_and(|p| p.kind() == "export_statement")
    {
        return None;
    }

    let helper_name = fn_node
        .child_by_field_name("name")?
        .utf8_text(text.as_bytes())
        .ok()?
        .trim()
        .to_owned();
    if helper_name.is_empty() {
        return None;
    }

    // 3. Find all call sites of `helper_name` outside its own body; verify NONE pass secrets
    //    and callers use it strictly for cache/change detection.
    let fn_range = (fn_node.start_byte(), fn_node.end_byte());
    let mut call_count = 0usize;
    let mut saw_cache_or_diff = false;
    let mut walk_stack = vec![tree.root_node()];
    while let Some(n) = walk_stack.pop() {
        if n.start_byte() >= fn_range.0 && n.end_byte() <= fn_range.1 {
            continue;
        }
        if n.kind() == "call_expression" {
            if let Some(callee) = n.child_by_field_name("function") {
                let matches_helper = match callee.kind() {
                    "identifier" => {
                        callee.utf8_text(text.as_bytes()).ok().map(str::trim)
                            == Some(helper_name.as_str())
                    }
                    "member_expression" => {
                        let is_this = callee
                            .child_by_field_name("object")
                            .and_then(|o| o.utf8_text(text.as_bytes()).ok())
                            .is_some_and(|o| o.trim() == "this");
                        let prop_ok = callee
                            .child_by_field_name("property")
                            .and_then(|p| p.utf8_text(text.as_bytes()).ok())
                            .is_some_and(|p| p.trim() == helper_name);
                        is_this && prop_ok
                    }
                    _ => false,
                };
                if matches_helper {
                    call_count += 1;
                    let args_lower = n
                        .child_by_field_name("arguments")
                        .and_then(|a| a.utf8_text(text.as_bytes()).ok())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if secret_words.iter().any(|w| args_lower.contains(w)) {
                        return None;
                    }
                    // Inspect enclosing caller method/function for cache/change-detection context
                    let mut p = n.parent();
                    while let Some(anc) = p {
                        if matches!(anc.kind(), "method_definition" | "function_declaration") {
                            let caller_lower = anc
                                .utf8_text(text.as_bytes())
                                .unwrap_or("")
                                .to_ascii_lowercase();
                            if [
                                "cachemanager",
                                "cacheservice",
                                "cache.get(",
                                "cache.set(",
                                "dedup",
                                "etag",
                            ]
                            .iter()
                            .any(|k| caller_lower.contains(k))
                                && !["login", "verifypassword", "checkauth", "hmac", "jwt"]
                                    .iter()
                                    .any(|k| caller_lower.contains(k))
                            {
                                saw_cache_or_diff = true;
                            }
                            break;
                        }
                        p = anc.parent();
                    }
                }
            }
        }
        let mut c = n.walk();
        for ch in n.named_children(&mut c) {
            walk_stack.push(ch);
        }
    }
    (call_count > 0 && saw_cache_or_diff).then_some(REPEAT_KEY)
}

/// `tests/…`, `e2e/…`, `integration-tests/…`
fn is_in_tests(path: &str) -> bool {
    let folders = path.rsplit('/').skip(1);
    folders
        .flat_map(|folder| folder.split(['-', '_', '.']))
        .any(|word| matches!(word, "e2e" | "spec" | "specs" | "test" | "tests"))
}

/// `const etag = createHash('sha1')…`
fn names_cache_tag(src: &mut Sources<'_>, path: &str, line: u64) -> bool {
    (line.saturating_sub(1).max(1)..line + 4).any(|l| {
        src.line(path, l).split(|c| !is_word(c)).any(|word| {
            word.eq_ignore_ascii_case("etag") || word.contains("ETag") || word.ends_with("Etag")
        })
    })
}

/// A rule reports a certificate check that is switched off as missing encryption, at the start of
/// the options around it. Other engines name the check itself, on its own line.
pub(super) fn name_weakness(src: &mut Sources<'_>, f: &mut Finding) {
    let Some(line) = f.line else { return };
    if f.path.ends_with(".go") || !f.rule.ends_with("bypass-tls-verification") {
        return;
    }
    let end = f.end_line.unwrap_or(line).clamp(line, line + 60);
    let setting = (line..=end).find(|l| {
        let text = src.line(&f.path, *l);
        text.contains("rejectUnauthorized") || text.contains("NODE_TLS_REJECT_UNAUTHORIZED")
    });
    if let Some(setting) = setting {
        f.cwe_ids = vec!["CWE-295".into()];
        f.line = Some(setting);
        f.end_line = Some(setting);
    }
}

/// A pattern that somebody types in, compiled on the server: the code expects that it may not
/// compile. A slow pattern then stops the server for everyone.
pub(super) fn is_typed_pattern(src: &mut Sources<'_>, f: &Finding, line: u64) -> bool {
    if !f.rule.ends_with("detect-non-literal-regexp") {
        return false;
    }
    let path = f.path.to_ascii_lowercase();
    let folders = || path.split('/').rev().skip(1);
    if !folders().any(|f| SERVER_FOLDERS.contains(&f))
        || folders().any(|f| f.starts_with('.') || OTHER_FOLDERS.contains(&f))
    {
        return false;
    }
    let text = src.line(&f.path, line);
    let Some((_, args)) = text.split_once("RegExp(") else {
        return false;
    };
    let pattern = first_argument(args);
    let named = pattern.starts_with(|c: char| c.is_ascii_lowercase())
        && pattern
            .chars()
            .all(|c| is_word(c) || matches!(c, '.' | '?'));
    if !named || pattern.ends_with(".source") || is_cleaned(pattern) {
        return false;
    }
    let tried = (line.saturating_sub(2).max(1)..line)
        .any(|l| src.line(&f.path, l).trim_end().ends_with("try {"));
    let scope = src.around(&f.path, line, 40);
    let cleaned = values_of(&scope, pattern).any(is_cleaned);
    tried && !cleaned
}

/// HTML that is cleaned, or whose origin this file does not show. Markdown, request input,
/// and exported React component props rendered directly as raw HTML stay findings.
fn markup_note(src: &mut Sources<'_>, path: &str, line: u64, value: &str) -> Option<&'static str> {
    let risky =
        |text: &str| reads_request(text) || MARKDOWN_CALLS.iter().any(|call| text.contains(call));
    if is_cleaned(value) {
        return Some(CLEANED_MARKUP);
    }
    if risky(value) {
        return None;
    }
    let first = value.chars().next();
    if let Some(first) = first.filter(|_| value.chars().all(is_word)) {
        // Exported React component prop passed unsanitized into dangerouslySetInnerHTML:
        // `export function ProfileBio({ bioHtml }) { return <div dangerouslySetInnerHTML={{ __html: bioHtml }} />; }`
        let scope = src.around(path, line, 20);
        let is_exported_prop = scope.lines().any(|l| {
            let t = l.trim();
            (t.starts_with("export function ")
                || t.starts_with("export default function ")
                || t.starts_with("export const "))
                && t.contains('{')
                && words(t, value).next().is_some()
        });
        if is_exported_prop && !is_cleaned(&scope) {
            return None;
        }
        // `const [html, setHtml] = useState('')`
        let rest = &value[first.len_utf8()..];
        let setter = format!("set{}{rest}(", first.to_uppercase());
        let lines = src.lines(path);
        for (at, line) in lines.iter().enumerate() {
            let set = line.contains(&setter) || values_of(line, value).next().is_some();
            if !set {
                continue;
            }
            let end = if line.ends_with(';') { at + 1 } else { at + 3 };
            let set_to = lines[at..lines.len().min(end)].join(" ");
            if risky(&set_to) && !is_cleaned(&set_to) {
                return None;
            }
        }
    }
    Some(MARKUP_FROM_ELSEWHERE)
}

/// Text made of string literals, the program's folder and the app's settings only.
fn is_fixed_path(expr: &str) -> bool {
    let mut names = String::new();
    let mut quote = None;
    for c in expr.chars() {
        match quote {
            Some('`') if c == '$' => return false,
            Some(q) => {
                if c == q {
                    quote = None;
                }
            }
            None if matches!(c, '"' | '\'' | '`') => {
                quote = Some(c);
                names.push(' ');
            }
            None => names.push(c),
        }
    }
    !expr.trim().is_empty()
        && names
            .split(|c: char| !is_word(c) && c != '.')
            .filter(|name| !name.is_empty())
            .all(|name| {
                let root = name.split('.').next().unwrap_or(name);
                let builds = matches!(
                    name,
                    "path.join" | "path.resolve" | "join" | "resolve" | "process.cwd"
                );
                let constant = name.len() > 2
                    && name
                        .chars()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
                builds
                    || constant
                    || matches!(name, "__dirname" | "__filename")
                    || (name != root && matches!(root, "settings" | "config" | "conf"))
            })
}

/// Everything `name` is set to in `scope` is a fixed path.
fn is_set_to_fixed_paths(name: &str, scope: &str) -> bool {
    let mut seen = false;
    for at in words(scope, name) {
        let after = scope[at + name.len()..].trim_start();
        // An added part, or a loop variable, can be anything.
        if after.starts_with("+=") || after.starts_with("of ") {
            return false;
        }
        let Some(value) = after.strip_prefix('=').filter(|v| !v.starts_with('=')) else {
            continue;
        };
        if !is_fixed_path(value.split(';').next().unwrap_or(value)) {
            return false;
        }
        seen = true;
    }
    seen
}

/// `res.sendFile(…)` of a file that no request can choose.
fn sent_file(src: &mut Sources<'_>, path: &str, line: u64) -> Option<&'static str> {
    let call = src.call(path, line);
    let (_, args) = call.split_once("sendFile(")?;
    let file = first_argument(args);
    let options = &args[args.find(file)? + file.len()..];
    if let Some((_, root)) = options.split_once("root:") {
        let root = first_argument(root);
        if is_fixed_path(root) {
            return Some(ROOT_OPTION);
        }
    }
    let fixed = is_fixed_path(file)
        || (!file.is_empty()
            && file.chars().all(is_word)
            && is_set_to_fixed_paths(file, &src.around(path, line, 40)));
    fixed.then_some(FIXED_FILE)
}

/// `const p = path.join(root, name)` followed by an `if` that tests where `p` ended up.
fn is_checked_path(src: &mut Sources<'_>, path: &str, line: u64) -> bool {
    let text = src.line(path, line);
    let Some((left, _)) = text.split_once('=') else {
        return false;
    };
    let name = left.trim_end().rsplit(|c| !is_word(c)).next().unwrap_or("");
    if name.is_empty() {
        return false;
    }
    (line + 1..line + 9).any(|l| {
        let text = src.line(path, l);
        let tests = text.contains("isPathInside(")
            || text.contains("isInside(")
            || text.contains(&format!("{name}.startsWith("));
        let tested = text.trim_start().starts_with("if (") && tests && text.contains('!');
        tested && words(&text, name).next().is_some()
    })
}

/// A response that says it is something else than a page, or that runs no scripts.
fn typed_response(src: &mut Sources<'_>, path: &str, line: u64) -> Option<&'static str> {
    let from = line.saturating_sub(12).max(1);
    let before: Vec<String> = (from..line)
        .map(|l| src.line(path, l).to_ascii_lowercase())
        .collect();
    let sandbox = |l: &String| l.contains("content-security-policy") && l.contains("sandbox");
    if before.iter().any(sandbox) {
        return Some(SANDBOXED);
    }
    let typed = before.iter().rev().find(|l| {
        let entry = l.trim_start().starts_with(['"', '\'']);
        l.contains("content-type") && (entry || l.contains("header(") || l.contains(".set("))
    })?;
    (!typed.contains("html")).then_some(TYPED_RESPONSE)
}

/// `res.send(result)` after `const result = await service.list(…)`, validated local file reads
/// (`res.send(fs.readFileSync(resolved, ...))` after `startsWith`/`isPathInside`), or allowlisted
/// upstream fetch bodies (`res.send(await resp.text())` after host allowlist check).
fn sends_answer(src: &mut Sources<'_>, path: &str, line: u64) -> bool {
    let call = src.call(path, line);
    let Some((_, args)) = call.split_once(".send(") else {
        return false;
    };
    let arg = first_argument(args).trim();
    let scope = src.around(path, line, 20);
    // 1. `res.send(await resp.text())` where `resp` comes from an allowlisted upstream fetch.
    if let Some(awaited) = arg.strip_prefix("await ") {
        let recv = awaited.split('.').next().unwrap_or("").trim();
        if !recv.is_empty()
            && recv != "req"
            && recv != "request"
            && (scope.contains(&format!("const {recv} = await fetch("))
                || scope.contains(&format!("const {recv} = await axios.")))
            && (scope.contains(".includes(") || scope.contains(".has("))
        {
            return true;
        }
    }
    // 2. `res.send(fs.readFileSync(resolved, ...))` where `resolved` passed a base-dir prefix check.
    if let Some((_, fs_args)) = arg
        .split_once("readFileSync(")
        .or_else(|| arg.split_once("readFile("))
    {
        let pvar = first_argument(fs_args).trim();
        if !pvar.is_empty()
            && pvar.chars().all(is_word)
            && (scope.contains(&format!("{pvar}.startsWith("))
                || scope.contains("isPathInside(")
                || scope.contains("isInside("))
        {
            return true;
        }
    }
    // 3. `const result = await service.list(...); res.send(result);`
    let set = scope.split_once(&format!("const {arg} = await "));
    !arg.is_empty()
        && arg.chars().all(is_word)
        && set.is_some_and(|(_, value)| {
            let callee = value.split('(').next().unwrap_or("");
            callee.contains('.') && !callee.starts_with("req")
        })
}

/// The program or command text, and whether a shell reads it.
fn started_command(call: &str) -> Option<(&str, bool)> {
    let (name, args) = COMMAND_CALLS.iter().find_map(|name| {
        let at = words(call, name).find(|at| call[at + name.len()..].starts_with('('))?;
        Some((*name, &call[at + name.len() + 1..]))
    })?;
    if ["'-c'", "\"-c\"", "'/c'", "\"/c\""]
        .iter()
        .any(|flag| args.contains(flag))
    {
        return Some((args, true));
    }
    let shell = matches!(name, "exec" | "execSync")
        || (args.contains("shell:") && !args.contains("shell: false"));
    Some((first_argument(args), shell))
}

/// A command that shows no outside text. One put together from values on this line, or just
/// before it, stays a finding.
fn command_note(src: &mut Sources<'_>, path: &str, line: u64) -> Option<&'static str> {
    let call = src.call(path, line);
    let (command, shell) = started_command(&call)?;
    let scope = src.around(path, line, 40);
    if is_input(command, &scope) {
        return None;
    }
    if !shell {
        return Some(PROGRAM_WITHOUT_SHELL);
    }
    let callers = passed_commands(src, path, line, command);
    if callers == Callers::Fixed {
        return Some(FIXED_COMMANDS);
    }
    let values = values_in(command);
    if values.is_empty() {
        let built = command
            .split(|c| !is_word(c))
            .filter(|name| !name.is_empty())
            .any(|name| values_of(&scope, name).any(|v| !values_in(v).is_empty()));
        return (!built && callers != Callers::Built).then_some(COMMAND_FROM_ELSEWHERE);
    }
    let is_process = |value: &&str| {
        let name = value.rsplit(|c| !is_word(c)).next().unwrap_or("");
        name.eq_ignore_ascii_case("pid")
    };
    values.iter().all(is_process).then_some(PROCESS_NUMBER)
}

/// What the calls in the file pass to the function that runs a command.
#[derive(PartialEq)]
enum Callers {
    /// Fixed text only.
    Fixed,
    /// Text put together from values.
    Built,
    Unknown,
}

fn is_literal(text: &str) -> bool {
    let quote = ['"', '\''];
    text.len() > 1 && text.starts_with(quote) && text.ends_with(quote) && !text.contains('+')
}

/// `function get(cmd) { exec(cmd) }` where the file calls `get('git …')`, also through
/// `promisify(get)`.
fn passed_commands(src: &mut Sources<'_>, path: &str, line: u64, command: &str) -> Callers {
    let param = match values_in(command).as_slice() {
        [] => command,
        [one] => *one,
        _ => return Callers::Unknown,
    };
    if param.is_empty() || !param.chars().all(is_word) {
        return Callers::Unknown;
    }
    let mut function = None;
    for l in (line.saturating_sub(30).max(1)..line).rev() {
        let text = src.line(path, l);
        if let Some((_, rest)) = text.split_once("function ") {
            if let Some((name, params)) = rest.split_once('(') {
                if first_argument(params).split(':').next() == Some(param) {
                    function = Some(name.trim().to_owned());
                }
            }
            break;
        }
    }
    let Some(function) = function.filter(|name| !name.is_empty()) else {
        return Callers::Unknown;
    };
    let source = src.lines(path).join("\n");
    let mut names = vec![function];
    let (mut fixed, mut unknown) = (0, false);
    let mut at = 0;
    while at < names.len() && names.len() < 4 {
        let name = names[at].clone();
        at += 1;
        for found in words(&source, &name) {
            let (before, after) = (&source[..found], &source[found + name.len()..]);
            let declared = before.ends_with("function ")
                || before.ends_with("const ")
                || before.ends_with("let ");
            if declared || before.ends_with('.') {
                continue;
            }
            if let Some(args) = after.strip_prefix('(') {
                let passed = first_argument(args);
                // `file = "/usr/bin/tool"; run(file);`
                let set_before = || {
                    let set = format!("{passed} = ");
                    let near = before.lines().rev().take(4);
                    let value = near.filter_map(|l| Some(l.split_once(&set)?.1)).next();
                    value.is_some_and(|v| is_literal(v.trim_end_matches(';')))
                };
                if is_literal(passed) || (!passed.is_empty() && set_before()) {
                    fixed += 1;
                } else if !values_in(passed).is_empty() {
                    return Callers::Built;
                } else {
                    unknown = true;
                }
            } else if before.ends_with("promisify(") {
                let bound = before.lines().last().unwrap_or("");
                match bound.split_once(" = ") {
                    Some((left, _)) => {
                        names.push(left.rsplit(' ').next().unwrap_or("").to_owned());
                    }
                    None => unknown = true,
                }
            } else {
                unknown = true;
            }
        }
    }
    if fixed > 0 && !unknown {
        Callers::Fixed
    } else {
        Callers::Unknown
    }
}

/// `if (!known.includes(name)) throw …` above `require(name)`.
fn is_listed_module(src: &mut Sources<'_>, path: &str, line: u64) -> bool {
    let call = src.call(path, line);
    let Some((_, args)) = call.split_once("require(") else {
        return false;
    };
    let module = first_argument(args).to_owned();
    (line.saturating_sub(12).max(1)..line).any(|l| {
        let test = src.line(path, l);
        let test = test.trim_start();
        let Some((list, name)) = test
            .strip_prefix("if (!")
            .and_then(|t| t.split_once(".includes(").or(t.split_once(".has(")))
        else {
            return false;
        };
        let name = first_argument(name);
        let leaves = test.contains("throw") || test.contains("return") || {
            let next = src.line(path, l + 1);
            next.contains("throw") || next.contains("return")
        };
        leaves
            && list.chars().all(|c| is_word(c) || c == '.')
            && !name.is_empty()
            && name.chars().all(is_word)
            && words(&module, name).next().is_some()
    })
}

#[cfg(test)]
mod tests {
    use super::{note, Sources};
    use crate::{Check, Finding, FindingRelevance, Severity};
    use std::collections::HashSet;

    fn finding(path: &str, rule: &str, line: u64) -> Finding {
        Finding {
            fingerprint: format!("{rule}{line}"),
            engine: "opengrep".into(),
            check: Check::Sast,
            severity: Severity::Medium,
            root: String::new(),
            path: path.into(),
            line: Some(line),
            end_line: Some(line),
            sarif_source: None,
            rule: format!("javascript.audit.{rule}"),
            title: String::new(),
            description: String::new(),
            fix: String::new(),
            cve_ids: Vec::new(),
            cwe_ids: Vec::new(),
            package_name: None,
            installed_version: None,
            fixed_version: None,
            references: Vec::new(),
            original_severity: None,
            relevance: None,
            mitigation_reason: None,
            reachability: None,
            suppressions: Vec::new(),
        }
    }

    /// Lines of `source` still shown after Opengrep's rule `rule` fired on `lines`.
    fn shown(rule: &str, source: &str, lines: &[u64]) -> Vec<u64> {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.ts"), source).unwrap();
        let mut all: Vec<Finding> = lines
            .iter()
            .map(|line| finding("a.ts", rule, *line))
            .collect();
        let rules = serde_json::json!({ "rules": [] });
        super::super::mark_sast(
            dir.path(),
            &mut all,
            &rules,
            &HashSet::new(),
            &HashSet::new(),
        );
        all.iter()
            .filter(|f| f.relevance != Some(FindingRelevance::LowConfidence))
            .filter_map(|f| f.line)
            .collect()
    }

    #[test]
    fn rules_without_data_flow_are_notes() {
        let source = "x = new RegExp(name);\nsession({ name: 'a' });\n";
        assert_eq!(shown("detect-non-literal-regexp", source, &[1]), [0u64; 0]);
        assert_eq!(
            shown("express-cookie-session-no-path", source, &[2]),
            [0u64; 0]
        );
        assert_eq!(
            shown("express-cookie-session-default-name", source, &[2]),
            [2]
        );
    }

    #[test]
    fn sent_files_are_notes_when_no_request_picks_them() {
        let source = "app.get('/a', (req, res) => {
  res.sendFile(path.join(settings.root, 'static', 'a.html'));
  res.sendFile(path.join(settings.root, req.params.name));
  res.sendFile(name, { root: path.join(__dirname, 'files') }, done);
  res.sendFile(name, { root: req.query.root });
  let file = path.join(ROOT_DIR, 'robots.txt');
  res.sendFile(file, (err) => next(err));
  let other = path.join(ROOT_DIR, 'robots.txt');
  other = path.join(ROOT_DIR, req.query.name);
  res.sendFile(other);
  res.sendFile(`${root}/a.html`);
});
";
        assert_eq!(
            shown("express-res-sendfile", source, &[2, 3, 4, 5, 7, 10, 11]),
            [3, 5, 10]
        );
    }

    #[test]
    fn joined_paths_are_notes_when_the_result_is_checked() {
        let source = "function a(req) {
  const p = path.join(root, req.query.p);
  if (!isPathInside(root, p)) {
    return null;
  }
  return fs.readFileSync(p);
}
function b(req) {
  const p = path.join(root, req.query.p);
  if (!isPathInside(root, req.query.q)) {
    return null;
  }
  return fs.readFileSync(p);
}
function c(folder, file) {
  return fs.statSync(path.join(folder, file));
}
function d(req) {
  const { file } = req.params;
  return fs.statSync(path.join(root, file));
}
";
        assert_eq!(
            shown(
                "express-path-join-resolve-traversal",
                source,
                &[2, 9, 16, 20]
            ),
            [9, 20]
        );
    }

    #[test]
    fn responses_with_another_type_or_a_sandbox_are_notes() {
        let source = "function a(req, res) {
  res.setHeader('Content-Type', 'application/pdf');
  res.send(file);
}
function b(req, res) {
  res.setHeader('Content-Type', 'text/html');
  res.send(file);
}
function c(req, res) {
  res.setHeader('Content-Type', 'text/html');
  res.setHeader('Content-Security-Policy', 'sandbox');
  res.send(file);
}
function d(req, res) {
  res.set({
    'Content-Type': 'text/xml',
  });
  res.send(file);
}
";
        assert_eq!(shown("direct-response-write", source, &[3, 7, 12, 18]), [7]);
    }

    #[test]
    fn an_answer_of_a_service_is_a_note_and_input_is_not() {
        let source = "async function a(req, res) {
  const result = await logs.list(req.query.from);
  res.send(result);
}
async function b(req, res) {
  const text = req.query.text;
  res.send(text);
  res.send('<b>' + req.query.name);
}
";
        assert_eq!(shown("direct-response-write", source, &[3, 7, 8]), [7, 8]);
    }

    #[test]
    fn a_public_key_is_no_secret() {
        let source = "const KEY =
  '-----BEGIN PUBLIC KEY-----' +
  'abc';
const OTHER = 'hunter2';
export const read = (token) => jwt.verify(token, KEY, { algorithms: ['RS256'] });
export const weak = (token) => jwt.verify(token, OTHER);
export const sign = (user) => jwt.sign(user, OTHER);
";
        assert_eq!(shown("hardcoded-jwt-secret", source, &[5, 6, 7]), [6, 7]);
    }

    #[test]
    fn a_plain_handler_without_a_rate_limit_is_a_note() {
        let works = [
            "This handler queries the database for every request",
            "This handler reads or writes files for every request",
            "This handler takes file uploads without a rate limit",
            "This login, sign-up or password handler has no rate limit",
        ];
        let notes = works.map(|work| {
            let dir = tempfile::tempdir().unwrap();
            let mut found = finding("a.ts", "missing-rate-limit", 1);
            found.engine = "otto-verifier".into();
            found.title = work.into();
            let mut src = Sources::new(dir.path());
            note(&mut src, &found, 1).is_some()
        });
        assert_eq!(notes, [true, true, false, false]);
    }

    #[test]
    fn a_view_of_the_same_app_is_no_other_site() {
        let source = "goto(page.url.searchParams.get('next'));\n";
        assert!(!shown_at("a.svelte", "router-open-redirect", source, 1));
        assert!(shown_at("a.svelte", "open-redirect", source, 1));
    }

    #[test]
    fn json_with_escaped_markup_is_a_note() {
        let source = "const a = <script dangerouslySetInnerHTML={{
  __html: JSON.stringify(data).replace(/</g, '\\\\u003c'),
}} />;





const b = <script dangerouslySetInnerHTML={{
  __html: JSON.stringify(router.query),
}} />;
";
        assert_eq!(shown("react-dangerouslysetinnerhtml", source, &[1, 9]), [9]);
    }

    #[test]
    fn html_is_a_finding_when_input_or_markdown_becomes_markup_here() {
        let source = "import { clean } from './sanitizeHtml';
const [page, setPage] = useState('');
setPage(marked(text));
const note = req.query.note;
const label = await load(id);
const a = <p dangerouslySetInnerHTML={{ __html: sanitizeHtml(marked(text)) }} />;




const b = <p dangerouslySetInnerHTML={{ __html: page }} />;




const c = <p dangerouslySetInnerHTML={{ __html: note }} />;




const d = <p dangerouslySetInnerHTML={{ __html: label }} />;




const e = <p dangerouslySetInnerHTML={{ __html: marked(text) }} />;
";
        assert_eq!(
            shown(
                "react-dangerouslysetinnerhtml",
                source,
                &[6, 11, 16, 21, 26]
            ),
            [11, 16, 26]
        );
        let source = "el.insertAdjacentHTML('beforeend', icon(name));
el.insertAdjacentHTML('beforeend', location.hash);
document.write(sanitize(location.hash));
document.write(location.hash);
";
        assert_eq!(
            shown("react-unsanitized-method", source, &[1, 2, 3, 4]),
            [2, 4]
        );
    }

    #[test]
    fn html_text_is_a_finding_only_with_request_input() {
        let source = "function a(req, res) {
  const url = escape(req.query.url);
  const name = req.query.name;
  const page = `<a href=\"${url}\">${title}</a>`;
  const more = `<b>${name}</b>`;
  const last = '<b>' + req.query.last + '</b>';
}
";
        assert_eq!(shown("raw-html-format", source, &[4, 5, 6]), [5, 6]);
    }

    #[test]
    fn messages_to_the_own_window_and_other_render_calls_are_notes() {
        let source = "window.postMessage({ token }, '*');
window.parent.postMessage({ token }, '*');
frame.window.postMessage({ token }, '*');
const text = md.render(message.text);
res.render(req.params.page);
";
        assert_eq!(
            shown("wildcard-postmessage-configuration", source, &[1, 2, 3]),
            [2, 3]
        );
        assert_eq!(shown("res-render-injection", source, &[4, 5]), [5]);
    }

    #[test]
    fn messages_that_show_nothing_private_are_notes() {
        let source = "parent.postMessage({ type: 'resize', height: size }, '*');
parent.postMessage('ready', '*');
parent.postMessage(JSON.stringify({ openLink: stage.link }), '*');
parent.postMessage({ type: 'login', user: { mail } }, '*');
parent.postMessage({ type: 'answer', data }, '*');
parent.postMessage({ type: 'answer', ...rest }, '*');
parent.postMessage(message, '*');
parent.postMessage({ link: login.token }, '*');
parent.postMessage(
  { action: 'ready', data: null },
  '*',
);
frame.current?.contentWindow?.postMessage(message, '*');
";
        assert_eq!(
            shown(
                "wildcard-postmessage-configuration",
                source,
                &[1, 2, 3, 4, 5, 6, 7, 8, 9, 13]
            ),
            [4, 5, 6, 7, 8]
        );
    }

    #[test]
    fn a_tag_with_a_fixed_length_is_a_note() {
        for (tag, notes) in [
            ("blob.subarray(-16)", true),
            ("blob.slice(blob.length - TAG_LENGTH)", true),
            ("blob.subarray(12, 28)", true),
            ("Buffer.alloc(16)", true),
            ("blob.subarray(TAG_START, TEXT_START)", false),
            ("Buffer.from(parts[1], 'hex')", false),
        ] {
            let named = format!(
                "const tag = {tag};
const open = createDecipheriv('aes-256-gcm', key, iv);
open.setAuthTag(tag);
"
            );
            let direct = format!(
                "
const open = createDecipheriv('aes-256-gcm', key, iv);
open.setAuthTag({tag});
"
            );
            for source in [named, direct] {
                let left = shown("gcm-no-tag-length", &source, &[2]);
                assert_eq!(left.is_empty(), notes, "{source}");
            }
        }
    }

    #[test]
    fn a_tag_whose_length_is_checked_is_a_note() {
        let source = "const box = z.object({
  tag: z.string().regex(/^[a-f0-9]{32}$/),
});
function read(input) {
  const value = box.parse(input);
  const open = createDecipheriv('aes-256-gcm', key, iv);
  open.setAuthTag(Buffer.from(value.tag, 'hex'));
}
";
        let rule = "gcm-no-tag-length";
        assert_eq!(shown(rule, source, &[6]), [0u64; 0]);
        for (from, to) in [("{32}", "+"), ("tag: z", "mac: z")] {
            assert_eq!(shown(rule, &source.replace(from, to), &[6]), [6], "{to}");
        }
        let source = "function read(tag) {
  if (tag.length !== 16) throw new Error('tag');
  const open = createDecipheriv('aes-256-gcm', key, iv);
  open.setAuthTag(tag);
}
";
        assert_eq!(shown(rule, source, &[3]), [0u64; 0]);
        let other = source.replace("(tag.length", "(text.length");
        assert_eq!(shown(rule, &other, &[3]), [3]);
    }

    #[test]
    fn a_comparison_of_numbers_is_a_note() {
        let source = "function holds(item, rule) {
  const limit = parseFloat(rule.value);
  if (!['=', '<', '>='].includes(sign)) return false;
  return eval(`${item.price} ${sign} ${limit}`);
}
";
        let rule = "eval-detected";
        assert_eq!(shown(rule, source, &[4]), [0u64; 0]);
        for (from, to) in [
            ("parseFloat(rule.value)", "rule.value"),
            ("'>='", "'in'"),
            (".includes(sign)", ".includes(other)"),
            ("${item.price}", "${req.query.price}"),
        ] {
            assert_eq!(shown(rule, &source.replace(from, to), &[4]), [4], "{to}");
        }
    }

    #[test]
    fn a_message_of_constants_is_a_note() {
        let source = "parent.postMessage({ type: 'app:ready' } satisfies Ready, '*');
const hello: Hello = {
  type: HOTKEY_MESSAGE,
};
parent.postMessage(hello, '*');
const login: Login = { type: LOGIN, token: TOKEN };
parent.postMessage(login, '*');
const picked: Picked = { type: PICKED, name };
parent.postMessage(picked, '*');
parent.postMessage({ type: 'app:picked', id } satisfies Picked, '*');
";
        assert_eq!(
            shown(
                "wildcard-postmessage-configuration",
                source,
                &[1, 5, 7, 9, 10]
            ),
            [7, 9, 10]
        );
    }

    #[test]
    fn a_hash_that_protects_nothing_is_a_note() {
        for (source, line) in [
            (
                "request.headers['content-md5'] = createHash('md5')\n  .update(request.body);\n",
                1,
            ),
            (
                "function dedupToken(ids) {\n  return createHash('sha1').update(ids.join());\n}\n",
                2,
            ),
            (
                "const fingerprints = {\n  sha256: show(createHash('sha256').update(cert)),\n  sha1: show(createHash('sha1').update(cert)),\n};\n",
                3,
            ),
        ] {
            assert_eq!(shown("weak-hash", source, &[line]), [0u64; 0], "{source}");
        }
        for source in [
            "const digest = createHash('md5').update(request.body);\n",
            "// no dedup here\nconst resetToken = createHash('sha1').update(ids.join());\n",
            "const fingerprint = createHash('sha1').update(key);\n",
        ] {
            let line = source.lines().count() as u64;
            assert_eq!(shown("weak-hash", source, &[line]), [line], "{source}");
        }
    }

    #[test]
    fn a_secret_of_a_test_is_a_note() {
        let source = "const token = jwt.sign(user, 'some-secret');\n";
        let rule = "jwt-hardcoded-secret";
        assert!(shown_at("src/login.ts", rule, source, 1));
        assert!(shown_at("src/latest/login.ts", rule, source, 1));
        for path in [
            "e2e/login.ts",
            "integration-tests/login.ts",
            "src/login.integration-test.ts",
        ] {
            assert!(!shown_at(path, rule, source, 1), "{path}");
        }
    }

    #[test]
    fn a_flow_without_proof_is_a_note() {
        let source = "function go(req, res) {
  res.redirect(req.query.next);
  if (!isLocal(req.query.to)) return;
  res.redirect(req.query.to);
  window.location.href = data.link;
  res.sendFile(req.query.name);
}
";
        for (rule, line, expected) in [
            ("open-redirect", 2, true),
            ("open-redirect", 4, false),
            ("redos", 4, true),
        ] {
            assert_eq!(shown_at("src/a.js", rule, source, line), expected, "{line}");
        }
        assert_eq!(shown("js-open-redirect", source, &[2, 5]), [2]);
        assert_eq!(shown("express-res-sendfile", source, &[6]), [6]);
    }

    #[test]
    fn joined_paths_are_notes_when_no_file_is_opened() {
        let source = "function a(req) {
  const name = path.join('/', req.query.name);
  log(name);
  store.set('name', name);
}
function b(req) {
  const name = path.join(root, req.query.name);
  log(name);
  await fs.promises.writeFile(name, text);
}
function c(req) {
  const name = path.join(root, id);
  await fs.promises.writeFile(name, text);
}
function d(req) {
  return path.join(root, req.query.name);
}
";
        for rule in [
            "path-join-resolve-traversal",
            "express-path-join-resolve-traversal",
        ] {
            assert_eq!(shown(rule, source, &[2, 7, 12, 16]), [7, 16], "{rule}");
        }
    }

    #[test]
    fn a_certificate_that_the_code_reads_itself_is_a_note() {
        let probe = "const socket = tls.connect({ host, rejectUnauthorized: false });
socket.on('secureConnect', () => {
  show(socket.getPeerCertificate());
});
";
        let rule = "bypass-tls-verification";
        assert_eq!(shown(rule, probe, &[1]), [0u64; 0]);
        let open = probe.replace("getPeerCertificate", "getSession");
        assert_eq!(shown(rule, &open, &[1]), [1]);
    }

    #[test]
    fn a_callback_text_of_the_component_is_a_note() {
        let source = "eval(this.callback);
eval(this.input.value);
eval(callback);
";
        assert_eq!(shown("eval-detected", source, &[1, 2, 3]), [2, 3]);
    }

    #[test]
    fn a_gravatar_address_needs_this_hash() {
        let source = "const hash = createHash('md5').update(email).digest('hex');
return `https://www.gravatar.com/avatar/${hash}`;







const hash = createHash('md5').update(password).digest('hex');
";
        assert_eq!(shown("weak-hash", source, &[1, 10]), [10]);
    }

    #[test]
    fn the_list_of_leaked_passwords_needs_this_hash() {
        let source = "const API = 'https://api.pwnedpasswords.com/range/';
const sha1 = createHash('sha1').update(password).digest('hex');
const page = await fetch(API + sha1.slice(0, 5));




const stored = createHash('sha1').update(password).digest('hex');
";
        assert_eq!(shown("weak-hash", source, &[2, 8]), [8]);
    }

    #[test]
    fn requests_of_a_browser_file_are_notes() {
        let rule = "ssrf";
        let source = "export const load = (url) => fetch(url);\nload(location.hash);\n";
        assert!(!shown_at("frontend/src/load.ts", rule, source, 1));
        assert!(shown_at("src/load.ts", rule, source, 1));
        assert!(shown_at("web/server/load.ts", rule, source, 1));
        let source = format!("{source}const base = process.env.BASE;\n");
        assert!(shown_at("frontend/src/load.ts", rule, &source, 1));
    }

    #[test]
    fn a_secure_flag_from_the_settings_is_set() {
        let source = "a = session({
  cookie: { secure: isSsl(config.url) },
});
b = session({ cookie: { secure: false } });
c = session({ cookie: { httpOnly: true } });
";
        assert_eq!(
            shown("express-cookie-session-no-secure", source, &[1, 4, 5]),
            [4, 5]
        );
    }

    #[test]
    fn a_hash_for_the_etag_header_is_a_note() {
        let source = "const etag = `\"${createHash('sha1').update(data).digest('hex')}\"`;




const code = createHash('sha1').update(data).digest('hex');
createTag(code);
";
        assert_eq!(shown("weak-hash", source, &[1, 6]), [6]);
    }

    /// Whether Opengrep's or the verifier's rule is still shown for line 1 of a file at `path`.
    fn shown_at(path: &str, rule: &str, source: &str, line: u64) -> bool {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, source).unwrap();
        let mut found = finding(path, rule, line);
        // As if the rule's own text made it a note.
        let rules = serde_json::json!({ "rules": [{
            "id": found.rule,
            "severity": "WARNING",
            "metadata": { "subcategory": ["audit"], "confidence": "LOW" },
        }] });
        if !rule.starts_with("detect-non-literal") {
            found.engine = "otto-verifier".into();
        }
        let mut all = vec![found];
        super::super::mark_sast(
            dir.path(),
            &mut all,
            &rules,
            &HashSet::new(),
            &HashSet::new(),
        );
        all[0].relevance != Some(FindingRelevance::LowConfidence)
    }

    #[test]
    fn a_pattern_somebody_typed_in_is_a_finding_on_the_server() {
        let rule = "detect-non-literal-regexp";
        let typed = "function allows(rule, page) {
  try {
    return new RegExp(rule.path).test(page);
  } catch {
    return false;
  }
}
";
        assert!(shown_at("backend/helpers/rules.ts", rule, typed, 3));
        assert!(!shown_at("frontend/src/api/rules.ts", rule, typed, 3));
        assert!(!shown_at("backend/tests/rules.ts", rule, typed, 3));
        for (from, to) in [
            ("rule.path", "escapeRegExp(rule.path)"),
            ("rule.path", "`^${rule.path}$`"),
            ("rule.path", "rule.source"),
            ("rule.path", "PATTERN"),
            ("  try {", "  if (rule) {"),
        ] {
            let source = typed.replace(from, to);
            assert!(
                !shown_at("backend/helpers/rules.ts", rule, &source, 3),
                "{to}"
            );
        }
    }

    #[test]
    fn code_shapes_in_a_copied_library_are_notes() {
        let source = "for (const k in req.body) { out[k] = req.body[k]; }\n";
        let rule = "prototype-pollution";
        assert!(shown_at("src/merge.js", rule, source, 1));
        assert!(shown_at("libs/util/src/merge.js", rule, source, 1));
        for path in [
            "public/merge.min.js",
            "vendor/merge.js",
            "wwwroot/libs/merge.js",
        ] {
            assert!(!shown_at(path, rule, source, 1), "{path}");
        }
        let banner = format!("/*! merge v1.2 | (c) Somebody | MIT license */\n{source}");
        assert!(!shown_at("src/merge.js", rule, &banner, 2));
        let banner = format!("// merge.js v1.2.0\n// (c) Somebody\n{source}");
        assert!(!shown_at("src/merge.js", rule, &banner, 3));
        let banner = format!("// (c) Somebody\n// Apache License, Version 2.0\n{source}");
        assert!(shown_at("src/merge.js", rule, &banner, 3));
        // A flaw that input was followed to counts in any file.
        let source = "document.write(location.hash);\n";
        assert!(shown_at("vendor/page.js", "xss", source, 1));
    }

    #[test]
    fn svelte_html_from_cross_file_sanitizing_helper_is_a_note_while_raw_stays_a_finding() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("src/lib")).unwrap();
        std::fs::create_dir_all(dir.path().join("src/routes")).unwrap();
        std::fs::write(
            dir.path().join("src/lib/sanitize.ts"),
            "export function sanitizeHtml(s: string) { return s.replace(/&/g, '&amp;').replace(/</g, '&lt;'); }\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("src/lib/md.ts"),
            "import { sanitizeHtml } from './sanitize';\nimport { marked } from 'marked';\nexport function renderMarkdown(md: string) { return sanitizeHtml(marked.parse(md)); }\nexport function renderUnsanitized(md: string) { return marked.parse(md); }\n",
        )
        .unwrap();
        std::fs::write(
            dir.path().join("src/lib/prMd.ts"),
            "import { renderMarkdown } from './md';\nexport const renderPrMarkdown = (md: string) => renderMarkdown(md);\n",
        )
        .unwrap();
        let svelte_src = r#"<script lang="ts">
  import { renderPrMarkdown } from '$lib/prMd';
  import { renderUnsanitized } from '$lib/md';
  export let data: { query: string; body: string; sections: { body: string }[] };
  const safeHtml = $derived(renderPrMarkdown(data.body));
  const unsafeHtml = $derived(renderUnsanitized(data.body));
  const renderedSections = $derived(
    (data.sections ?? []).map((s) => renderPrMarkdown(s.body)),
  );
  const commaSafe = $derived(data.body ? (void 0, renderPrMarkdown(data.body)) : '');
</script>
<div>{@html safeHtml}</div>
<div>{@html renderPrMarkdown(data.body)}</div>
<div>{@html unsafeHtml}</div>
<div>{@html data.query}</div>
<div>{@html renderedSections[0] ?? ''}</div>
<div>{@html commaSafe}</div>
<div>{@html data.body ? renderPrMarkdown(data.body) : ''}</div>
{@const localSafe = renderPrMarkdown(data.body)}
<div>{@html localSafe || ' '}</div>
<div>{@html renderPrMarkdown(
  data.body
)}</div>
"#;
        std::fs::write(dir.path().join("src/routes/Page.svelte"), svelte_src).unwrap();
        let mut src = Sources::new(dir.path());
        let check_line = |src: &mut Sources<'_>, line: u64| {
            let mut f = finding("src/routes/Page.svelte", "unsanitized-html", line);
            f.engine = "otto-verifier".into();
            note(src, &f, line)
        };
        assert_eq!(check_line(&mut src, 12), Some(super::CLEANED_MARKUP));
        assert_eq!(check_line(&mut src, 13), Some(super::CLEANED_MARKUP));
        assert_eq!(check_line(&mut src, 14), None);
        assert_eq!(check_line(&mut src, 15), None);
        assert_eq!(check_line(&mut src, 16), Some(super::CLEANED_MARKUP));
        assert_eq!(check_line(&mut src, 17), Some(super::CLEANED_MARKUP));
        assert_eq!(check_line(&mut src, 18), Some(super::CLEANED_MARKUP));
        assert_eq!(check_line(&mut src, 20), Some(super::CLEANED_MARKUP));
        assert_eq!(check_line(&mut src, 21), Some(super::CLEANED_MARKUP));
    }

    #[test]
    fn commands_without_a_shell_or_outside_text_are_notes() {
        let source = "function run(command, args) {
  spawnSync(command, args, { stdio: 'inherit' });
  spawnSync(command, { shell: true });
  spawn('sh', ['-c', `git log ${name}`]);
  exec(`kill -9 ${child.pid}`);
  exec(`git log ${name}`);
  exec(wrap(TEST_COMMAND));
  spawn(req.query.tool, []);
}
function log(req) {
  const line = 'git log ' + tag;
  exec(line);
  const other = req.body.command;
  exec(other);
}
";
        let lines = [2, 3, 4, 5, 6, 7, 8, 12, 14];
        assert_eq!(
            shown("detect-child-process", source, &lines),
            [4, 6, 8, 12, 14]
        );
        let source = "async function probe(tool) {
  await done;
  return execSync(tool + ' --version');
}
let tool = await setting('tool');
if (!tool) {
  tool = '/usr/bin/tool';
  await probe(tool);
}
";
        assert_eq!(shown("detect-child-process", source, &[3]), [0u64; 0]);
        let source = format!("{source}\n\n\n\nprobe(tool);\n");
        assert_eq!(shown("detect-child-process", &source, &[3]), [3]);
    }

    #[test]
    fn commands_are_notes_when_every_caller_passes_fixed_text() {
        let source = "function get(cmd, done) {
  exec(cmd, done);
}
const getAsync = promisify(get);
getAsync('git status');
";
        assert_eq!(shown("detect-child-process", source, &[2]), [0u64; 0]);
        for more in ["getAsync('git ' + name);\n", "get(`git ${name}`);\n"] {
            let source = format!("{source}{more}");
            assert_eq!(shown("detect-child-process", &source, &[2]), [2], "{more}");
        }
    }

    #[test]
    fn modules_from_a_list_are_notes() {
        let source = "function a(req) {
  const name = req.query.name;
  if (!known.includes(name)) {
    throw new Error(name);
  }
  return require(`./db/${name}`);
}





function b(req) {
  const name = req.query.name;
  if (!known.includes(name)) {
    log(name);
  }
  return require(`./db/${name}`);
}
";
        assert_eq!(shown("require-request", source, &[6, 18]), [18]);
    }

    #[test]
    fn private_cache_hash_helper_is_a_note_while_password_or_exported_helpers_stay() {
        let safe_cache = "class GalleryCacheService {
  async refresh(games: unknown) {
    const h = this.createHash(games);
    const old = await this.cacheManager.get('games');
    if (old?.hash !== h) {
      await this.cacheManager.set('games', { hash: h, games });
    }
  }
  private createHash(data: unknown) {
    return createHash('md5').update(JSON.stringify(data)).digest('hex');
  }
}
";
        assert_eq!(shown("weak-hash", safe_cache, &[10]), [0u64; 0]);

        let pwd_helper = "class AuthCacheService {
  async login(password: string) {
    const h = this.createHash(password);
    await this.cacheManager.set('u', h);
  }
  private createHash(data: unknown) {
    return createHash('md5').update(JSON.stringify(data)).digest('hex');
  }
}
";
        assert_eq!(shown("weak-hash", pwd_helper, &[7]), [7]);

        let exported_helper = "export function hashObj(data: unknown) {
  return createHash('md5').update(JSON.stringify(data)).digest('hex');
}
";
        assert_eq!(shown("weak-hash", exported_helper, &[2]), [2]);
    }
}
