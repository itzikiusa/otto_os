//! Notes for Go findings. They look at what the code does with a value: what goes into a hash, what
//! a random number becomes, where a cookie is sent and what a redirect target is made of.

use std::collections::HashSet;

use super::{
    file_mode, names_any, Sources, CHECKSUM, CODE_QUALITY, NO_DATA_FLOW, OUTSIDE_IMPORTS,
    OWN_INPUT, PATH_ONLY,
};
use crate::Finding;

mod cookies;
mod facts;
mod fixed;
mod markup;
mod project;
mod proof;
mod random;
mod redirects;

const NGINX_TEXT: &str =
    "The rule reads nginx configuration. This line is text in a Go file, not a running server.";
const DROPPED_HEADERS: &str =
    "The rule marks every proxy that changes requests. It does not show a header the server relies on.";
const FINGERPRINT: &str =
    "The hash covers many fields of one object, so it shows whether something changed. It protects no value.";
const PLAIN_NUMBERS: &str =
    "Nothing in the code shows that these random numbers become a token, password, key or code.";
const UNFOLLOWED: &str =
    "The rule saw a request near this redirect. Otto's own check did not see input reach it unchecked.";
const UNSEEN_HOST: &str =
    "Nothing in this function puts request input into the host of this address.";
const TEST_HELPER: &str = "The folder's name says that this package only helps tests.";
const ORDINARY_RIGHTS: &str =
    "These rights are usual here: others can't open the file, or can only run a program or read a file that names no secret.";
const OLD_SUITE: &str =
    "This names a cipher suite with modern encryption. It says nothing about the check of certificates.";
const WRAPPED_SERVER: &str =
    "The server goes through another function before it is used, which may set the time limits.";
const COOKIE_LIST: &str =
    "The cookie goes into a list, and nothing in this file answers a browser. Such lists are sent with outgoing requests, where these flags do not exist.";
const IN_LIMITS: &str = "The number is compared with a limit before it is converted.";
const KEPT_CANCEL: &str =
    "The cancel function is stored or handed on, so the context can still be cancelled.";
const LIMITED_BODY: &str =
    "Otto's code check: http.MaxBytesReader limits the body before it is read.";
const LIMITED_BY_CALLERS: &str =
    "Every function in this file that calls this one limits the body with http.MaxBytesReader first.";
const RANDOM_NONCE: &str =
    "Otto's code check: no nonce is given here. That only works with a cipher that makes a new random one for every message.";
const FIXED_SCRIPT: &str =
    "Otto's code check: the shell always runs the same script. It does not read the other arguments as code.";
const FIXED_HOST: &str =
    "Otto's code check: the address always starts with the same host. Input can only change what comes after it.";
const UPLOAD_NAME: &str =
    "The path uses the name of an uploaded file, and Go's form parser keeps only the last part of that name.";
const OWN_CERTIFICATE_CHECK: &str =
    "Go's own certificate check is off because this config has its own check, which can refuse a certificate.";
const PLAIN_YAML: &str =
    "Go's YAML decoder fills an `interface{}` with plain maps, lists and values, never with other types.";
const PUBLIC_KEY: &str = "The file holds a public key, which anyone may read.";
const SERVE_FILE: &str = "http.ServeFile refuses a request whose path has `..` in it.";
const OWN_ORIGIN_CHECK: &str =
    "This file sets a `CheckOrigin` function that looks at the request before it accepts it.";
const COPIED_COMMAND: &str = "Otto's code check: this copies a command that was already built.";
const TEST_CODE: &str = "This code only runs in tests: it works with Go's testing package.";
const ESCAPED_PARTS: &str =
    "Everything put into this markup is fixed text, a number, a setting or an escaped value.";
const NOT_A_PAGE: &str =
    "Otto's code check: the answer is marked as data or plain text, so a browser runs no script in it.";
const ONLY_REDIRECTS: &str =
    "Otto's code check: this server only answers certificate checks and sends visitors to HTTPS.";
const UNUSED_ROUTES: &str =
    "The import adds pages to Go's default routes, and no Go file here serves those.";
const NO_CONTENT: &str = "Otto's code check: the file is written empty.";
const PRIVATE_FOLDER: &str =
    "The path is in a new temporary folder, which only the user who runs the program can open.";
const OWN_PROGRAM: &str = "The program starts itself again, without a shell.";
const REPLACES_ITSELF: &str =
    "This function hands its parameters to syscall.Exec, which starts one program without a shell. Nothing here shows outside input in them.";
const CHECKED_NAME: &str =
    "A function of this package checks every character of a value with this name. Otto did not see that check on every way here.";
const CHECKED_ENTRY: &str =
    "The function stops when the joined path is outside the target folder, and this file ends the folder with a separator.";
const RANDOM_START: &str =
    "Otto's code check: the value is filled with random bytes before it is used.";
const FIXED_PROGRAM: &str =
    "Otto's code check: the program and its arguments are fixed in the code.";
const NO_NEW_FILE: &str =
    "Otto's code check: the file is opened without O_CREATE, so no file gets these rights.";
const JSON_INPUT: &str =
    "This line gives the program JSON made from the data. It does not choose which program runs.";
const RANGE_SEARCH: &str =
    "Only the first five characters of the hash leave the program, to look the password up in a list of leaked ones. Nothing stores the hash.";

const OWN_PATH: &str =
    "The target keeps the path this request asked for, on this host or on one the program chose. A link can't name another host there, unless a route lets a path start with two slashes.";
const TEST_DOUBLE: &str = "The file's name says that it holds a stand-in for tests.";
const LISTED_HOST: &str =
    "The address starts with an entry of a list that is written in this package. Input only stands behind the host.";
const LIMITED_BY_MIDDLEWARE: &str =
    "A middleware of this project limits the body with http.MaxBytesReader. Otto did not check that every route here uses it.";
const OWN_TEXT: &str =
    "The file gets a text that is written in this package, and other users can't change it.";
const PLAIN_SETTINGS: &str =
    "The file gets settings whose type has no field for a secret, and other users can't change it.";
const SERVER_CONFIG: &str =
    "The config shows a certificate this file makes itself, as a server does. A server never looks at InsecureSkipVerify.";
const OPENED_ALONE: &str =
    "Otto's code check: the file is opened with O_EXCL, which refuses a file or link that is already there.";
const OWN_BUILD: &str =
    "The program was made by this function a moment ago, in a new folder that only the user who runs it can open.";
const CLEANED_ROUTE: &str =
    "The path uses parts that Gorilla's router matched. It cleans a path before that, so no `..` is left.";
const QUOTED_MARKS: &str =
    "Otto's code check: each of these characters stands alone between quotes, so it hides no code.";

const HASHES: &[&str] = &["md5", "sha1", "md4", "ripemd160"];
/// Values nobody else may know.
const SECRET_NAMES: &[&str] = &[
    "passw",
    "passphrase",
    "pwd",
    "secret",
    "credential",
    "privatekey",
    "private_key",
];
/// Values that work like a password when they go into a hash.
const ACCESS_NAMES: &[&str] = &["apikey", "api_key", "token", "session"];
/// Values that must not be guessed.
const UNGUESSABLE: &[&str] = &[
    "token", "passw", "secret", "session", "otp", "salt", "csrf", "captcha", "verifier",
];
/// Reads of a request that the person who made the link controls.
const REQUEST_READS: &[&str] = &[
    ".Query()",
    ".FormValue(",
    ".PostFormValue(",
    ".Form.",
    ".Form[",
    ".PostForm",
    ".MultipartForm",
    ".Header.",
    ".Header[",
    ".Referer()",
    ".PathValue(",
    ".Param(",
    ".Cookie(",
    ".Cookies(",
    ".Body",
    ".RawQuery",
    "Vars(",
    "URLParam",
    "Unmarshal(",
];
/// Code that turns a number into a delay.
const WAITS: &[&str] = &[
    "time.Duration(",
    "time.Sleep(",
    "time.Second",
    "time.Minute",
    "time.Millisecond",
];
/// Otto's own rules that follow a value from a request to a call.
const DATA_FLOWS: &[&str] = &[
    "ssrf",
    "open-redirect",
    "path-traversal",
    "xss",
    "sql-injection",
];
/// Words of a file that answers browsers.
const ANSWERS: &[&str] = &[
    "ResponseWriter",
    "http.SetCookie(",
    "Set-Cookie",
    "gin-gonic",
    "/echo",
    "fiber",
    "/iris",
    "beego",
];

/// Why this finding, of any engine, is a note and not a weakness.
pub(super) fn note(src: &mut Sources<'_>, f: &Finding, line: u64) -> Option<&'static str> {
    let path = f.path.as_str();
    if is_test_code(src, path, line) {
        return Some(TEST_CODE);
    }
    if is_test_package(path) {
        return Some(TEST_HELPER);
    }
    if is_test_double(path) {
        return Some(TEST_DOUBLE);
    }
    let rule = f.rule.rsplit('.').next().unwrap_or("");
    if f.engine == "otto-verifier" && DATA_FLOWS.contains(&rule) {
        if rule == "open-redirect" && redirects::keeps_own_path(src, path, line) {
            return Some(OWN_PATH);
        }
        let open = proof::note(src, path, line, rule);
        if open.is_some() {
            return open;
        }
    }
    match rule {
        "request-host-used" => Some(NGINX_TEXT),
        // The verifier follows input to responses and paths itself.
        "no-direct-write-to-responsewriter"
        | "no-fprintf-to-responsewriter"
        | "no-io-writestring-to-responsewriter"
        | "dynamic-httptrace-clienttrace" => Some(NO_DATA_FLOW),
        "filepath-clean-misuse" => Some(PATH_ONLY),
        "reverseproxy-director" => Some(DROPPED_HEADERS),
        // They see neither a lock that another function releases nor what a loop did before.
        "missing-unlock-before-return"
        | "missing-runlock-on-rwmutex"
        | "waitgroup-add-called-inside-goroutine"
        | "waitgroup-wait-inside-loop" => Some(CODE_QUALITY),
        "G204" => {
            let function = Function::around(src, path, line)?;
            facts::starts_fixed_program(&function).then_some(FIXED_PROGRAM)
        }
        "dangerous-command-write" => {
            facts::writes_json(&Function::around(src, path, line)?).then_some(JSON_INPUT)
        }
        "math-random-used" => (!random::makes_secret(src, path, line)).then_some(PLAIN_NUMBERS),
        "weak-random" => (!random::call_makes_secret(src, path, line)).then_some(PLAIN_NUMBERS),
        rule @ ("cookie-missing-secure" | "cookie-missing-httponly" | "G124") => {
            if is_in_client_list(src, path, line) {
                return Some(COOKIE_LIST);
            }
            cookies::note(src, path, line, rule)
        }
        "formatted-template-string" => {
            markup::is_escaped(&Function::around(src, path, line)?).then_some(ESCAPED_PARTS)
        }
        "use-tls" => {
            let call = src.call(path, line);
            call.contains(".HTTPHandler(nil)").then_some(ONLY_REDIRECTS)
        }
        // They count when the value goes straight from a link into the redirect. The others come back
        // when Otto's own check reports the same line.
        "open-redirect" | "G710" if f.engine != "otto-verifier" => {
            let known = redirects::note(src, path, line);
            known.or_else(|| (!redirects::follows_link(src, path, line)).then_some(UNFOLLOWED))
        }
        "tainted-url-host" => (!proof::shows_input(src, path, line)).then_some(UNSEEN_HOST),
        "server-without-timeout" => {
            facts::wraps_server(&src.line(path, line)).then_some(WRAPPED_SERVER)
        }
        "string-to-int-signedness-cast" => {
            is_limited(&Function::around(src, path, line)?).then_some(IN_LIMITS)
        }
        "G118" => keeps_cancel(&Function::around(src, path, line)?).then_some(KEPT_CANCEL),
        "G120" => {
            let function = Function::around(src, path, line)?;
            facts::body_limit(src, path, &function)
                .or_else(|| project::limits_bodies(src.root).then_some(LIMITED_BY_MIDDLEWARE))
        }
        "G402" if facts::names_modern_suite(&src.line(path, line)) => Some(OLD_SUITE),
        "bypass-tls-verification" | "G402" => {
            let function = Function::around(src, path, line)?;
            if facts::checks_certificate(&function) {
                return Some(OWN_CERTIFICATE_CHECK);
            }
            facts::is_server_config(src, path, &function).then_some(SERVER_CONFIG)
        }
        "G302" if facts::opens_existing_file(&src.call(path, line)) => Some(NO_NEW_FILE),
        "G302" | "G306" if facts::has_ordinary_rights(src, path, line) => Some(ORDINARY_RIGHTS),
        "G301" | "G302" => is_in_temporary_folder(src, path, line).then_some(PRIVATE_FOLDER),
        "G306" => {
            let ordinary = file_mode(&src.line(path, line)).is_some_and(|m| m & 0o022 == 0);
            let call = src.call(path, line);
            let content = arguments(&call, "os.WriteFile(").and_then(|args| args.get(1).copied());
            if content.is_some_and(|c| matches!(c, "nil" | "[]byte{}" | "[]byte(\"\")")) {
                return Some(NO_CONTENT);
            }
            if is_in_temporary_folder(src, path, line) {
                return Some(PRIVATE_FOLDER);
            }
            if ordinary && fixed::writes_own_text(src, path, line) {
                return Some(OWN_TEXT);
            }
            if ordinary && fixed::writes_plain_settings(src, path, line) {
                return Some(PLAIN_SETTINGS);
            }
            let public = names_any(&call, &[&["publickey", "public_key", "pubkey"]])
                && !names_any(&call, &[SECRET_NAMES, &["private"]]);
            (ordinary && public).then_some(PUBLIC_KEY)
        }
        "G303" => {
            fixed::opens_exclusively(&Function::around(src, path, line)?).then_some(OPENED_ALONE)
        }
        "gosql-sqli" | "pgx-sqli" | "pg-sqli" | "G201" | "G202" => fixed::sql_note(src, path, line),
        "contains-bidirectional-characters" => {
            fixed::quotes_direction_marks(&src.line(path, line)).then_some(QUOTED_MARKS)
        }
        "G305" => {
            let function = Function::around(src, path, line)?;
            let ends_folder = src.lines(path).iter().any(|l| l.contains("Separator"));
            (ends_folder && refuses_other_folders(&function)).then_some(CHECKED_ENTRY)
        }
        "G702" => command_note(src, path, line),
        "G703" => {
            let function = Function::around(src, path, line)?;
            if serves_request_path(&function) {
                return Some(SERVE_FILE);
            }
            if uses_cleaned_route(src, path, &function) {
                return Some(CLEANED_ROUTE);
            }
            has_checked_name(src, path, &function).then_some(CHECKED_NAME)
        }
        "path-traversal" => {
            let function = Function::around(src, path, line)?;
            if serves_request_path(&function) {
                return Some(SERVE_FILE);
            }
            facts::names_upload(&function).then_some(UPLOAD_NAME)
        }
        "G704" => {
            if facts::has_fixed_host(src, path, line) {
                return Some(FIXED_HOST);
            }
            facts::has_listed_host(src, path, line).then_some(LISTED_HOST)
        }
        "dangerous-exec-command" => {
            if src.runs_plain_command(path, line) {
                return Some(NO_DATA_FLOW);
            }
            if fixed::starts_own_build(&Function::around(src, path, line)?) {
                return Some(OWN_BUILD);
            }
            facts::runs_fixed_script(src, path, line).then_some(FIXED_SCRIPT)
        }
        "go-unsafe-deserialization-interface" => {
            let near = src.around(path, line, 12);
            let other = ["gob.", "xml.", "msgpack."];
            (near.contains("yaml.") && !other.iter().any(|d| near.contains(d)))
                .then_some(PLAIN_YAML)
        }
        "G705" => answers_with_data(src, path, line).then_some(NOT_A_PAGE),
        "G108" => (!project::serves_default_routes(src.root)).then_some(UNUSED_ROUTES),
        "G407" => {
            let function = Function::around(src, path, line)?;
            let call = function.statement(function.at);
            let nonce = arguments(&call, ".Seal(").and_then(|args| args.get(1).copied());
            if nonce == Some("nil") {
                return Some(RANDOM_NONCE);
            }
            is_filled_with_random(&function).then_some(RANDOM_START)
        }
        "websocket-missing-origin-check" => {
            checks_origin(&src.lines(path).join("\n")).then_some(OWN_ORIGIN_CHECK)
        }
        "dangerous-exec-cmd" => {
            let function = Function::around(src, path, line)?;
            copies_command(&function.statement(function.at)).then_some(COPIED_COMMAND)
        }
        _ => None,
    }
}

/// A rule reports `InsecureSkipVerify` as missing encryption, at the start of the config around it.
/// What is missing is the check of the certificate, which other engines report on the line itself.
pub(super) fn name_weakness(src: &mut Sources<'_>, f: &mut Finding) {
    let Some(line) = f.line.filter(|_| f.path.ends_with(".go")) else {
        return;
    };
    if !f.rule.ends_with("bypass-tls-verification") {
        return;
    }
    let end = f.end_line.unwrap_or(line).clamp(line, line + 60);
    let setting = (line..=end).find(|l| src.line(&f.path, *l).contains("InsecureSkipVerify"));
    if let Some(setting) = setting {
        f.cwe_ids = vec!["CWE-295".into()];
        f.line = Some(setting);
        f.end_line = Some(setting);
    }
}

/// Why a weak hash at this line protects nothing: no password, key or token goes into it.
pub(super) fn hash_note(src: &mut Sources<'_>, path: &str, line: u64) -> Option<&'static str> {
    let Some(function) = Function::around(src, path, line) else {
        let around = src.around(path, line, 15);
        return (!around.is_empty() && !names_any(&around, &[SECRET_NAMES])).then_some(CHECKSUM);
    };
    let (code, at) = (&function.code, function.at);
    let call = function.statement(at);
    let summed = HASHES
        .iter()
        .find_map(|hash| arguments(&call, &format!("{hash}.Sum(")));
    // What is written into the hash, and the other lines that name it.
    let (written, others) = if let Some(ref args) = summed {
        (args.join(", "), String::new())
    } else if let Some(hash) = hash_variable(&code[at]) {
        let writes = [
            format!("{hash}.Write("),
            format!("WriteString({hash},"),
            format!("Fprint({hash},"),
            format!("Fprintf({hash},"),
        ];
        let (written, others): (Vec<&str>, Vec<&str>) = code[at + 1..]
            .iter()
            .map(String::as_str)
            .filter(|l| uses(l, hash) && !l.contains(&format!("{hash}.Sum(")))
            .partition(|l| writes.iter().any(|w| l.contains(w)));
        (written.join("\n"), others.join("\n"))
    } else {
        let near = code[at.saturating_sub(15)..(at + 16).min(code.len())].join("\n");
        return (!names_any(&near, &[SECRET_NAMES])).then_some(CHECKSUM);
    };
    let name = function.name();
    let signs = names_any(name, &[&["sign", "verif", "mac"]]);
    if !signs && has_many_fields(&written) {
        return Some(FINGERPRINT);
    }
    let from = origin(code, &written);
    // The lookup of leaked passwords by the start of their hash.
    let is_cut = code.iter().any(|l| l.contains("[:5]"));
    let asks_here = code
        .iter()
        .any(|l| l.to_ascii_lowercase().contains("pwned"));
    if asks_here || (is_cut && src.lines(path).iter().any(|l| l.contains("pwned"))) {
        return Some(RANGE_SEARCH);
    }
    if names_any(&from, &[SECRET_NAMES, ACCESS_NAMES])
        || names_any(&others, &[SECRET_NAMES])
        || names_any(name, &[SECRET_NAMES, ACCESS_NAMES])
    {
        return None;
    }
    // Check if the hash output variable (e.g. `expected := md5.Sum(...)`) is compared against
    // a secret/token/auth variable on subsequent lines (e.g. `hex.EncodeToString(expected[:]) == token`).
    let result_var = code[at]
        .split_once(":=")
        .or_else(|| code[at].split_once('='))
        .map(|(lhs, _)| {
            lhs.trim()
                .trim_start_matches("var ")
                .split_whitespace()
                .next()
                .unwrap_or("")
        })
        .filter(|v| !v.is_empty() && *v != "_");
    if let Some(rv) = result_var {
        if summed.is_some() && names_any(rv, &[SECRET_NAMES, ACCESS_NAMES]) {
            return None;
        }
        let compares = |l: &str| {
            l.contains("==")
                || l.contains("!=")
                || l.contains("Equal(")
                || l.contains("EqualFold(")
                || l.contains("ConstantTimeCompare(")
        };
        if code[at + 1..]
            .iter()
            .any(|l| uses(l, rv) && compares(l) && names_any(l, &[SECRET_NAMES, ACCESS_NAMES]))
        {
            return None;
        }
    }
    // The hash is part of a signature.
    let signature = ["hmac.New(", "PKCS1v15(", "SignPSS(", "VerifyPSS(", "ecdsa."];
    if code
        .iter()
        .any(|l| signature.iter().any(|call| l.contains(call)))
    {
        return None;
    }
    // A token made of the time or of ordinary random numbers can be guessed.
    let guessable = ["time.Now(", "rand."].iter().any(|v| from.contains(v));
    let target = code[at].split('=').next().unwrap_or("");
    let access: [&[&str]; 2] = [ACCESS_NAMES, &["reset", "invite"]];
    if guessable && (names_any(name, &access) || names_any(target, &access)) {
        return None;
    }
    let head = &code[0];
    let takes_input = !head.starts_with("func (")
        && names(&from)
            .iter()
            .any(|(_, value)| uses(head, value) && *value != name);
    let secret = takes_input && gets_secret(&code_only(&src.lines(path).join("\n")), name, 0);
    (!secret).then_some(CHECKSUM)
}

fn import_lines(lines: &[String]) -> impl Iterator<Item = &String> {
    lines.iter().take_while(|l| !l.starts_with("func "))
}

/// `internal/testenv`, `testhelpers` or `servertest`: like `httptest`, a package for tests.
fn is_test_package(path: &str) -> bool {
    const NAMES: &[&str] = &[
        "test",
        "tests",
        "e2e",
        "testenv",
        "testhelper",
        "testhelpers",
        "testutil",
        "testutils",
    ];
    const OTHERS: &[&str] = &[
        "latest",
        "greatest",
        "fastest",
        "contest",
        "attest",
        "protest",
        "pentest",
        "speedtest",
        "loadtest",
        "abtest",
    ];
    let mut folders = path.rsplit('/').skip(1);
    let is_named = |folder: &str| {
        let is_own = folder.len() > "test".len() && folder.ends_with("test");
        NAMES.contains(&folder) || (is_own && !OTHERS.iter().any(|name| folder.ends_with(name)))
    };
    folders.any(is_named)
}

/// `fake_client.go`, `mock.go` or `store_mock.go`.
fn is_test_double(path: &str) -> bool {
    let file = path.rsplit('/').next().unwrap_or(path);
    let name = file.strip_suffix(".go").unwrap_or(file);
    ["fake", "mock"].iter().any(|kind| {
        name.strip_prefix(kind)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with('_'))
            || name
                .strip_suffix(kind)
                .is_some_and(|rest| rest.ends_with('_'))
    })
}

/// A helper for tests that sits in an ordinary file.
fn is_test_code(src: &mut Sources<'_>, path: &str, line: u64) -> bool {
    const LIBRARIES: &[&str] = &["/testify", "onsi/ginkgo", "onsi/gomega", "gotest.tools"];
    let is_import = |l: &String, name: &str| l.trim_end().ends_with('"') && l.contains(name);
    let is_library = |l: &String| LIBRARIES.iter().any(|name| is_import(l, name));
    if import_lines(src.lines(path)).any(is_library) {
        return true;
    }
    let has_testing = import_lines(src.lines(path)).any(|l| is_import(l, "\"testing\""));
    Function::around(src, path, line).is_some_and(|function| {
        let head = function.signature();
        let types = [
            "testing.T",
            "testing.B",
            "testing.M",
            "testing.F",
            "TestingT",
        ];
        types.iter().any(|ty| head.contains(ty))
            || (has_testing && names_any(function.name(), &[&["test", "mock", "fake"]]))
    })
}

/// The file or folder made at the finding is inside one from `os.MkdirTemp`.
fn is_in_temporary_folder(src: &mut Sources<'_>, path: &str, line: u64) -> bool {
    let Some(function) = Function::around(src, path, line) else {
        return false;
    };
    let call = function.statement(function.at);
    let calls = [
        "os.MkdirAll(",
        "os.Mkdir(",
        "os.WriteFile(",
        "os.OpenFile(",
        "os.Chmod(",
    ];
    let args = calls.iter().find_map(|name| arguments(&call, name));
    args.and_then(|args| args.first().copied())
        .is_some_and(|target| {
            let from = origin(&function.code[..=function.at], target);
            from.contains("os.MkdirTemp(")
                || from.contains("ioutil.TempDir(")
                || (target.trim() == "os.TempDir()" && call.contains("ModeSticky"))
        })
}

/// A program that starts itself, or a command from the environment of a program that serves
/// nobody.
fn command_note(src: &mut Sources<'_>, path: &str, line: u64) -> Option<&'static str> {
    let function = Function::around(src, path, line)?;
    let call = function.statement(function.at);
    let starts = [
        "exec.CommandContext(",
        "exec.Command(",
        "syscall.Exec(",
        "os.StartProcess(",
    ];
    let start = *starts.iter().find(|start| call.contains(**start))?;
    let args = arguments(&call, start)?;
    let args = &args[usize::from(start == "exec.CommandContext(").min(args.len())..];
    let code = &function.code[..=function.at];
    let from = origin(code, &args.join(", "));
    if REQUEST_READS.iter().any(|read| from.contains(read)) {
        return None;
    }
    let program = origin(code, args.first()?);
    if program.contains("os.Args[0]") || program.contains("os.Executable()") {
        return Some(OWN_PROGRAM);
    }
    let is_handed_in =
        |arg: &&str| function.parameter_type(arg).is_some() || arg.starts_with("os.Environ(");
    if start == "syscall.Exec(" && args.iter().all(is_handed_in) {
        return Some(REPLACES_ITSELF);
    }
    let outside = ["http.Request", "ResponseWriter", "websocket"];
    // A file that uses the network or archives may get the value from there on another way.
    let imports_input = import_lines(src.lines(path))
        .any(|l| l.contains('"') && OUTSIDE_IMPORTS.iter().any(|name| l.contains(name)));
    let is_served = src.lines(path).iter().any(|l| {
        // Anyone who may push over SSH chooses this value. A check whether it is there is no use.
        let over_ssh = l.contains("SSH_ORIGINAL_COMMAND") && !l.contains(" == \"\"");
        over_ssh
            || outside.iter().any(|word| l.contains(word))
            || REQUEST_READS.iter().any(|read| l.contains(read))
    });
    let is_own = from.contains("os.Getenv(") || from.contains("os.Args");
    (is_own && !imports_input && !is_served).then_some(OWN_INPUT)
}

/// `filepath.Join(mux.Vars(r)["dir"], …)`, where nothing else of the request is in the path.
fn uses_cleaned_route(src: &mut Sources<'_>, path: &str, function: &Function) -> bool {
    let from = origin(
        &function.code[..=function.at],
        &function.statement(function.at),
    );
    let mut reads = REQUEST_READS.iter().filter(|read| from.contains(**read));
    from.contains("mux.Vars(")
        && reads.all(|read| *read == "Vars(")
        && project::cleans_routes(src, path)
}

/// Every text parameter in the path at the finding has a check in this package that lets no dot
/// and no slash through.
fn has_checked_name(src: &mut Sources<'_>, path: &str, function: &Function) -> bool {
    let from = origin(
        &function.code[..=function.at],
        &function.statement(function.at),
    );
    if REQUEST_READS.iter().any(|read| from.contains(read)) {
        return false;
    }
    let texts: HashSet<&str> = names(&from)
        .into_iter()
        .map(|(_, name)| name)
        .filter(|name| function.parameter_type(name).as_deref() == Some("string"))
        .collect();
    let source = src.lines(path).join("\n");
    !texts.is_empty()
        && texts.iter().all(|name| {
            function.has_matched(&source, name) || project::checks_name(src.root, path, name)
        })
}

/// The answer's type is set to data or plain text on every way to the finding.
fn answers_with_data(src: &mut Sources<'_>, path: &str, line: u64) -> bool {
    const DATA: &[&str] = &[
        "\"application/json",
        "\"application/octet-stream",
        "\"application/activity+json",
        "\"application/vnd.apple.mpegurl",
        "\"application/pdf",
        "\"application/zip",
        "\"text/plain",
        "\"text/csv",
        "\"text/markdown",
        "\"text/event-stream",
        "\"image/png",
        "\"image/jpeg",
        "\"image/gif",
        "\"image/webp",
        "\"audio/",
        "\"video/",
    ];
    let Some(function) = Function::around(src, path, line) else {
        return false;
    };
    let at = (line as usize).saturating_sub(1);
    let lines = &src.lines(path)[at - function.at..at];
    let indent = |l: &String| l.len() - l.trim_start().len();
    let sets: Vec<usize> = (0..lines.len())
        .filter(|i| lines[*i].contains("\"Content-Type\"") && lines[*i].contains(".Set("))
        .collect();
    let is_data = |i: &usize| {
        let value = lines[*i].rsplit_once("\"Content-Type\"");
        value.is_some_and(|(_, value)| {
            let value = value.trim_start_matches([',', ' ']);
            DATA.iter().any(|ty| value.starts_with(ty))
        })
    };
    // No line between them closes the block in which the type is set.
    let reaches = |i: &usize| {
        let depth = indent(&lines[*i]);
        lines[*i..]
            .iter()
            .all(|l| l.trim().is_empty() || indent(l) >= depth)
    };
    sets.iter().all(is_data) && sets.iter().any(reaches)
}

/// `path := filepath.Join(dir, f.Name)`, then `if !strings.HasPrefix(path, dir) { return err }`.
fn refuses_other_folders(function: &Function) -> bool {
    let after = &function.code[function.at..];
    let Some((left, right)) = after[0].split_once('=') else {
        return false;
    };
    let path = left.trim().trim_end_matches(':').trim_end();
    let check = format!("if !strings.HasPrefix({path}, ");
    let checked = after[1..]
        .iter()
        .position(|l| l.trim_start().starts_with(&check));
    let leaves = |l: &String| {
        let l = l.trim_start();
        l.starts_with("return") || l.starts_with("continue")
    };
    right.contains("filepath.Join(")
        && checked.is_some_and(|at| {
            let (before, rest) = after[1..].split_at(at);
            let mut block = rest[1..].iter().take_while(|l| l.trim() != "}");
            block.any(leaves) && !before.iter().any(|l| uses(l, path))
        })
}

/// `io.ReadFull(rand.Reader, nonce)` before `gcm.Seal(nil, nonce, …)`
fn is_filled_with_random(function: &Function) -> bool {
    let call = function.statement(function.at);
    let before = &function.code[..function.at];
    names(&call).iter().any(|(_, name)| {
        let fills = [
            format!("io.ReadFull(rand.Reader, {name}"),
            format!("rand.Read({name}"),
        ];
        before.iter().any(|l| {
            fills.iter().any(|fill| {
                l.split_once(fill.as_str())
                    .is_some_and(|(_, rest)| rest.starts_with([')', '[']))
            })
        })
    })
}

/// A top-level function, without comments and with every text emptied.
struct Function {
    code: Vec<String>,
    /// Index of the finding's line in `code`.
    at: usize,
}

impl Function {
    fn around(src: &mut Sources<'_>, path: &str, line: u64) -> Option<Self> {
        let lines = src.lines(path);
        let at = (line as usize).checked_sub(1)?;
        let from = lines
            .get(..=at)?
            .iter()
            .rposition(|l| l.starts_with("func "))?;
        let ends = |l: &String| l.starts_with('}');
        let to = if lines[from].trim_end().ends_with('}') {
            from
        } else {
            let rest = lines[from..].iter().position(ends);
            rest.map_or(lines.len() - 1, |length| from + length)
        };
        if at > to {
            return None;
        }
        let code = code_only(&lines[from..=to].join("\n"));
        let code: Vec<String> = code.split('\n').map(str::to_owned).collect();
        let at = at - from;
        (at < code.len()).then_some(Self { code, at })
    }

    fn name(&self) -> &str {
        let head = self.code[0].trim_start_matches("func ").trim_start();
        let head = if head.starts_with('(') {
            head.split_once(')').map_or("", |(_, rest)| rest)
        } else {
            head
        };
        head.trim_start().split(['(', '[']).next().unwrap_or("")
    }

    fn statement(&self, at: usize) -> String {
        statement(&self.code, at)
    }

    /// The line where the statement of line `at` starts: `http.NewRequest(` above its arguments.
    fn start_of(&self, at: usize) -> usize {
        let goes_on = |l: &&String| l.trim_end().ends_with(['(', ',', '.', '+']);
        let above = self.code[..at].iter().rev().take(10);
        at - above.take_while(goes_on).count()
    }

    /// The lines as they are in the file. `line` is the finding's.
    fn raw(&self, src: &mut Sources<'_>, path: &str, line: u64) -> Vec<String> {
        let from = (line as usize).saturating_sub(self.at + 1);
        let lines = src.lines(path).iter().skip(from);
        lines.take(self.code.len()).cloned().collect()
    }

    /// `loginPath`: a name that is neither set nor given in this function, so the package has it.
    fn is_package_name(&self, name: &str) -> bool {
        let is_name = name.starts_with(|c: char| c.is_alphabetic())
            && name.chars().all(|c| c.is_alphanumeric() || c == '_');
        let declares = |l: &String| {
            let start = l.trim_start();
            l.contains("func(")
                || start.starts_with("var ")
                || start.starts_with(&format!("{name} string"))
        };
        is_name
            && !uses(&self.signature(), name)
            && assigned(&self.code, name).is_empty()
            && !self.code.iter().any(|l| declares(l) && uses(l, name))
    }
}

/// Code without comments and with every text emptied, but for a leading `/`, `?` or `#`. Lines keep
/// their numbers.
fn code_only(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match (c, chars.peek().copied()) {
            ('/', Some('/')) => while chars.next_if(|n| *n != '\n').is_some() {},
            ('/', Some('*')) => {
                let mut last = ' ';
                for n in chars.by_ref() {
                    if n == '\n' {
                        out.push(n);
                    }
                    if last == '*' && n == '/' {
                        break;
                    }
                    last = n;
                }
            }
            ('"' | '\'' | '`', _) => {
                out.push(c);
                // How a text starts tells whether it goes on a URL: `base + "/login"`.
                if let Some(first) = chars.next_if(|n| matches!(n, '/' | '?' | '#')) {
                    if !matches!(chars.peek(), Some('/' | '\\')) {
                        out.push(first);
                    }
                }
                while let Some(n) = chars.next() {
                    if n == c {
                        break;
                    }
                    if n == '\n' {
                        out.push(n);
                    } else if n == '\\' && c != '`' {
                        chars.next();
                    }
                }
                out.push(c);
            }
            _ => out.push(c),
        }
    }
    out
}

/// The names in `code` that are not a field or method of something, with their place.
fn names(code: &str) -> Vec<(usize, &str)> {
    let mut found = Vec::new();
    let mut start = None;
    for (at, c) in code.char_indices().chain([(code.len(), ' ')]) {
        let in_name = c.is_alphanumeric() || c == '_';
        match (start, in_name) {
            (None, true) => start = Some(at),
            (Some(from), false) => {
                if !code[..from].ends_with('.') {
                    found.push((from, &code[from..at]));
                }
                start = None;
            }
            _ => {}
        }
    }
    found
}

/// The text after an opening brace, up to the brace that closes it.
fn inside_braces(text: &str) -> &str {
    let mut depth = 1;
    let end = text.find(|c: char| {
        depth += i32::from(c == '{') - i32::from(c == '}');
        depth == 0
    });
    &text[..end.unwrap_or(text.len())]
}

fn uses(code: &str, name: &str) -> bool {
    names(code).iter().any(|(_, n)| *n == name)
}

/// The code from line `at` until its brackets are closed, also when it goes on after a `.` or `+`.
fn statement(code: &[String], at: usize) -> String {
    let mut text = String::new();
    for line in code.iter().skip(at).take(20) {
        text.push_str(line);
        text.push('\n');
        let count = |c: char| text.matches(c).count();
        let end = line.trim_end();
        let goes_on = end.ends_with(['.', '+']) && !end.ends_with("++");
        if !goes_on && count('(') <= count(')') && count('{') <= count('}') {
            break;
        }
    }
    text
}

/// The arguments of the first `call`, which ends with its opening parenthesis.
fn arguments<'t>(code: &'t str, call: &str) -> Option<Vec<&'t str>> {
    let inner = &code[code.find(call)? + call.len()..];
    let mut found = Vec::new();
    let (mut depth, mut from) = (0, 0);
    for (at, c) in inner.char_indices() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' if depth > 0 => depth -= 1,
            ')' => {
                found.push(inner[from..at].trim());
                return Some(found);
            }
            ',' if depth == 0 => {
                found.push(inner[from..at].trim());
                from = at + 1;
            }
            _ => {}
        }
    }
    None
}

/// Every value assigned to `name`.
fn assigned(code: &[String], name: &str) -> Vec<String> {
    let mut found = Vec::new();
    for (at, line) in code.iter().enumerate() {
        let Some((left, right)) = line.split_once('=') else {
            continue;
        };
        if right.starts_with('=') || left.ends_with(['!', '<', '>']) {
            continue;
        }
        let targets = left.trim_end().trim_end_matches([':', '+']);
        if !targets
            .split([',', ' ', '\t', '{', ';', '('])
            .any(|t| t == name)
        {
            continue;
        }
        let head = line.trim_start();
        let has_block = ["if ", "for ", "switch "]
            .iter()
            .any(|word| head.starts_with(word));
        found.push(if has_block {
            right.split(';').next().unwrap_or("").to_owned()
        } else {
            statement(code, at)[left.len() + 1..].to_owned()
        });
    }
    found
}

/// Every text added to the buffer or builder `name`.
fn written(code: &[String], name: &str) -> Vec<String> {
    let calls = [
        format!("{name}.WriteString("),
        format!("{name}.Write("),
        format!("Fprintf(&{name},"),
        format!("Fprint(&{name},"),
    ];
    let writes = |l: &String| uses(l, name) && calls.iter().any(|call| l.contains(call));
    let lines = (0..code.len()).filter(|at| writes(&code[*at]));
    lines.map(|at| statement(code, at)).collect()
}

/// `expr` with the values of its variables, and of the variables in those.
fn origin(code: &[String], expr: &str) -> String {
    origin_with(code, expr, str::to_owned)
}

/// `origin`, where `read` may drop parts of every value before its variables are looked up.
fn origin_with(code: &[String], expr: &str, mut read: impl FnMut(&str) -> String) -> String {
    let mut text = read(expr);
    let mut seen: HashSet<String> = HashSet::new();
    for _ in 0..3 {
        let mut more = String::new();
        for (_, name) in names(&text) {
            if seen.insert(name.to_owned()) {
                for value in assigned(code, name).into_iter().chain(written(code, name)) {
                    more.push('\n');
                    more.push_str(&read(&value));
                }
            }
        }
        if more.is_empty() {
            break;
        }
        text.push_str(&more);
    }
    text
}

/// `h` in `h := md5.New()`.
fn hash_variable(line: &str) -> Option<&str> {
    let (left, right) = line.split_once('=')?;
    let (package, _) = right.trim_start().split_once(".New(")?;
    let name = left.trim_end().trim_end_matches(':').trim();
    let name = name.strip_prefix("var ").unwrap_or(name).trim();
    let is_name = !name.is_empty() && name.chars().all(|c| c.is_alphanumeric() || c == '_');
    (HASHES.contains(&package) && is_name).then_some(name)
}

/// Five or more fields of one object are written, one after the other.
fn has_many_fields(code: &str) -> bool {
    let fields: HashSet<(&str, &str)> = names(code)
        .into_iter()
        .filter_map(|(at, owner)| {
            let rest = code[at + owner.len()..].strip_prefix('.')?;
            let end = rest
                .find(|c: char| !(c.is_alphanumeric() || c == '_'))
                .unwrap_or(rest.len());
            (end > 0 && !rest[end..].starts_with('(')).then(|| (owner, &rest[..end]))
        })
        .collect();
    fields
        .iter()
        .any(|(owner, _)| fields.iter().filter(|(o, _)| o == owner).count() >= 5)
}

/// `sha1Hex("user:" + password)`: this file, given without its texts, hands a secret to its
/// function `name`, maybe through one or two others: `func hexHash(s string) … sha1Hex(s)`.
fn gets_secret(text: &str, name: &str, depth: u8) -> bool {
    let call = format!("{name}(");
    let found = text.match_indices(&call).any(|(at, _)| {
        let before = &text[..at];
        if before.ends_with(|c: char| c.is_alphanumeric() || matches!(c, '_' | '.'))
            || before.ends_with("func ")
        {
            return false;
        }
        let Some(args) = arguments(&text[at..], &call) else {
            return false;
        };
        let given = args.join(", ");
        names_any(&given, &[SECRET_NAMES])
            || (depth < 2
                && hands_on(before, &given)
                    .is_some_and(|outer| outer != name && gets_secret(text, outer, depth + 1)))
    });
    found
}

/// The function that is still open at the end of `before`, when `given` uses its parameters.
fn hands_on<'t>(before: &'t str, given: &str) -> Option<&'t str> {
    let (_, function) = before.rsplit_once("\nfunc ")?;
    let (name, _) = function.split_once('(')?;
    let head = function.lines().next()?;
    let uses_parameter = names(given).iter().any(|(_, value)| {
        !matches!(*value, "byte" | "string") && *value != name && uses(head, value)
    });
    (!name.is_empty() && uses_parameter).then_some(name)
}

/// A cookie put into a `[]*http.Cookie` in a file that never answers a browser.
fn is_in_client_list(src: &mut Sources<'_>, path: &str, line: u64) -> bool {
    let text = src.line(path, line);
    let in_list = text.contains("append(")
        || text.trim_start().starts_with('{')
        || text
            .split_once('[')
            .is_some_and(|(_, rest)| rest.contains("]."))
        || Function::around(src, path, line).is_some_and(|f| facts::goes_into_list(&f));
    let lines = src.lines(path);
    let mentions = |words: &[&str]| lines.iter().any(|l| words.iter().any(|w| l.contains(w)));
    in_list && mentions(&["[]*http.Cookie", "[]http.Cookie"]) && !mentions(ANSWERS)
}

/// `n, err := strconv.Atoi(x)` followed by `if n < 1 || n > max` before `n` is converted.
fn is_limited(function: &Function) -> bool {
    let line = &function.code[function.at];
    let Some((left, _)) = line.split_once('=').filter(|(_, r)| r.contains("strconv.")) else {
        return false;
    };
    let name = left.trim_end().trim_end_matches(':');
    let name = name.split(',').next().unwrap_or("").trim();
    let name = name.strip_prefix("if ").unwrap_or(name);
    let after = &function.code[function.at + 1..];
    // `if n, err := strconv.ParseInt(v, 10, 64); err == nil && n > 0 {`, then `uint64(n)`: only the
    // sign can get lost there.
    let tests = line.split_once(';').map_or("", |(_, tests)| tests);
    let is_positive = !tests.contains("||")
        && [format!(" {name} > 0"), format!(" {name} >= 0")]
            .iter()
            .any(|test| tests.contains(test.as_str()));
    let converts = |ty: &str| {
        let call = format!("{ty}({name})");
        after.iter().any(|l| l.contains(&call))
    };
    let is_cut = ["int8", "int16", "int32"].iter().any(|ty| converts(ty));
    if is_positive && converts("uint64") && !is_cut {
        return true;
    }
    let limits = [
        format!("{name} > "),
        format!("{name} >= "),
        format!(" < {name}"),
        format!(" <= {name}"),
    ];
    let converted = format!("int32({name})");
    after
        .iter()
        .take_while(|l| !l.contains(&converted))
        .any(|l| uses(l, name) && limits.iter().any(|limit| l.contains(limit)))
}

/// `task.cancel = cancel` or `return ctx, cancel`.
fn keeps_cancel(function: &Function) -> bool {
    let line = &function.code[function.at];
    let Some((left, _)) = line.split_once('=') else {
        return false;
    };
    let name = left.trim_end().trim_end_matches(':');
    let name = name.rsplit(',').next().unwrap_or("").trim();
    let is_field = name.contains('.');
    let is_used = |l: &String| uses(l, name) && l.trim() != format!("_ = {name}");
    is_field || (name != "_" && function.code[function.at + 1..].iter().any(is_used))
}

/// `http.ServeFile(w, r, p)` where `p` holds nothing of the request but its path.
fn serves_request_path(function: &Function) -> bool {
    let call = function.statement(function.at);
    let Some(args) = arguments(&call, "http.ServeFile(") else {
        return false;
    };
    let (Some(request), Some(target)) = (args.get(1), args.get(2)) else {
        return false;
    };
    let from = origin(&function.code[..=function.at], target);
    from.contains(&format!("{request}.URL.Path"))
        && !REQUEST_READS.iter().any(|read| from.contains(read))
}

/// Every `CheckOrigin` in the file is a function that can say no.
fn checks_origin(source: &str) -> bool {
    let text = code_only(source);
    let is_name = |c: char| c.is_alphanumeric() || c == '_';
    let can_refuse = |at: usize| {
        let value = text[at + "CheckOrigin".len()..].trim_start();
        let value = value.trim_start_matches([':', '=']).trim_start();
        let function = if value.starts_with("func(") {
            Some(value)
        } else {
            let end = value.find(|c: char| !is_name(c)).unwrap_or(value.len());
            text.find(&format!("func {}(", &value[..end]))
                .filter(|_| end > 0)
                .map(|start| &text[start..])
        };
        let body = function.and_then(|f| f.split_once('{')).map(|(_, b)| b);
        body.is_some_and(|body| {
            let body = inside_braces(body);
            body.match_indices("return ")
                .any(|(at, word)| !body[at + word.len()..].trim_start().starts_with("true"))
        })
    };
    let mut places = text
        .match_indices("CheckOrigin")
        .map(|(at, _)| at)
        .peekable();
    places.peek().is_some() && places.all(can_refuse)
}

/// `exec.Cmd{Path: cmd.Path, Args: cmd.Args}`
fn copies_command(literal: &str) -> bool {
    let field = |name: &str| {
        let (_, value) = literal.split_once(name)?;
        value.split([',', '\n', '}']).next().map(str::trim)
    };
    let Some(command) = field("Path:").and_then(|path| path.strip_suffix(".Path")) else {
        return false;
    };
    literal.contains("exec.Cmd{")
        && field("Args:").and_then(|args| args.strip_suffix(".Args")) == Some(command)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Check, Severity};

    fn finding(rule: &str, line: u64) -> Finding {
        Finding {
            fingerprint: format!("{rule}{line}"),
            engine: "opengrep".into(),
            check: Check::Sast,
            severity: Severity::Medium,
            root: String::new(),
            path: "a.go".into(),
            line: Some(line),
            end_line: Some(line),
            sarif_source: None,
            rule: rule.into(),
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

    /// The lines whose finding of `rule` is no note.
    fn shown(rule: &str, src: &str, lines: &[u64]) -> Vec<u64> {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.go"), src).unwrap();
        let mut all = Sources::new(dir.path());
        // A redirect nobody followed is a note as well. These tests ask for the stronger reasons.
        let shown = |line: &u64| {
            let reason = note(&mut all, &finding(rule, *line), *line);
            reason.is_none() || reason == Some(UNFOLLOWED)
        };
        lines.iter().copied().filter(shown).collect()
    }

    /// The numbers of the lines with a weak hash that still counts.
    fn hashes(src: &str) -> Vec<u64> {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.go"), src).unwrap();
        let mut all = Sources::new(dir.path());
        let calls = ["md5.New(", "md5.Sum(", "sha1.New(", "sha1.Sum("];
        src.lines()
            .zip(1u64..)
            .filter(|(l, _)| calls.iter().any(|c| l.contains(c)))
            .map(|(_, line)| line)
            .filter(|line| hash_note(&mut all, "a.go", *line).is_none())
            .collect()
    }

    #[test]
    fn a_hash_counts_when_a_secret_goes_into_it() {
        // Words around the hash say nothing. What is written into it does.
        let src = r#"package a

func deviceSign(id string) string {
	signatureBase := fmt.Sprintf("%s%s", id, "app")
	h := sha1.New()
	h.Write([]byte(signatureBase))
	token := hex.EncodeToString(h.Sum(nil))
	return token
}

func upload(f io.Reader, certificate string) string {
	h := md5.New()
	io.Copy(h, f)
	return hex.EncodeToString(h.Sum(nil))
}

func stored(password string) string {
	data := []byte(password)
	sum := md5.Sum(data)
	return hex.EncodeToString(sum[:])
}

func crypt(password, salt []byte) []byte {
	h := md5.New()
	h.Write(password)
	h.Write(salt)
	return h.Sum(nil)
}

func signed(path string, privateKey string) string {
	return fmt.Sprintf("%x", md5.Sum([]byte(fmt.Sprintf("%s-%s",
		path, privateKey))))
}

func aesKey(c *Config) []byte {
	k := md5.Sum([]byte(c.Secret))
	return k[:]
}
"#;
        assert_eq!(hashes(src), [19, 24, 31, 36]);
    }

    #[test]
    fn a_hash_in_a_signature_or_a_guessable_token_counts() {
        let src = r#"package a

func requestID(device string) string {
	id := md5.Sum([]byte(device + time.Now().String()))
	return hex.EncodeToString(id[:])
}

func newResetToken(email string) string {
	sum := md5.Sum([]byte(email + time.Now().String()))
	return hex.EncodeToString(sum[:])
}

func sign(path string, key []byte) []byte {
	h := sha1.New()
	h.Write([]byte(path))
	mac := hmac.New(sha256.New, key)
	mac.Write(h.Sum(nil))
	return mac.Sum(nil)
}
"#;
        assert_eq!(hashes(src), [9, 14]);
    }

    #[test]
    fn a_hash_over_many_fields_only_shows_a_change() {
        let fields = "\th.Write([]byte(a.User + a.Password))\n\th.Write([]byte(a.Device))\n\th.Write([]byte(a.Client))\n\th.Write([]byte(a.Version))\n\treturn h.Sum(nil)\n}\n";
        let identity =
            format!("package a\nfunc (a *Login) Identity() []byte {{\n\th := md5.New()\n{fields}");
        assert_eq!(hashes(&identity), [0u64; 0]);
        // The same fields as a signature, and a hash of the login alone.
        assert_eq!(hashes(&identity.replace("Identity", "Signature")), [3]);
        let login = "package a\nfunc (a *Login) Identity() []byte {\n\th := md5.New()\n\th.Write([]byte(a.User + a.Password))\n\treturn h.Sum(nil)\n}\n";
        assert_eq!(hashes(login), [3]);
    }

    #[test]
    fn a_hash_helper_counts_when_this_file_gives_it_a_password() {
        let helper = "package a\nfunc sum(data string) string {\n\th := sha1.New()\n\th.Write([]byte(data))\n\treturn hex.EncodeToString(h.Sum(nil))\n}\n";
        let page =
            format!("{helper}func a(p Page) string {{\n\treturn sum(\"password\" + p.Body)\n}}\n");
        assert_eq!(hashes(&page), [0u64; 0]);
        let login =
            format!("{helper}func a(u User) string {{\n\treturn sum(\"site:\" + u.Password)\n}}\n");
        assert_eq!(hashes(&login), [3]);
    }

    #[test]
    fn rules_without_a_data_flow_are_notes() {
        for rule in [
            "generic.nginx.security.request-host-used.request-host-used",
            "go.xss.no-direct-write-to-responsewriter.no-direct-write-to-responsewriter",
            "go.lang.security.filepath-clean-misuse.filepath-clean-misuse",
            "go.lang.security.reverseproxy-director.reverseproxy-director",
            "go.xss.no-fprintf-to-responsewriter.no-fprintf-to-responsewriter",
            "go.xss.no-io-writestring-to-responsewriter.no-io-writestring-to-responsewriter",
            "trailofbits.go.missing-unlock-before-return.missing-unlock-before-return",
            "trailofbits.go.missing-runlock-on-rwmutex.missing-runlock-on-rwmutex",
            "trailofbits.go.waitgroup-add-called-inside-goroutine",
            "trailofbits.go.waitgroup-wait-inside-loop.waitgroup-wait-inside-loop",
        ] {
            assert_eq!(shown(rule, "package a\n", &[1]), [0u64; 0], "{rule}");
        }
        assert_eq!(shown("go.other", "package a\n", &[1]), [1]);
    }

    #[test]
    fn random_numbers_count_when_they_may_become_a_secret() {
        let run = |body: &str| {
            let src = format!("package a\nimport (\n\t\"math/rand\"\n)\n{body}\n");
            shown("go.math-random-used", &src, &[3]).is_empty()
        };
        assert!(run(
            "func start(cookie string) {\n\tnum := rand.Intn(4) + 6\n\tcron(time.Minute * num)\n}"
        ));
        assert!(run(
            "func a(secret string) time.Duration {\n\treturn time.Duration(rand.Int63n(9))\n}"
        ));
        assert!(run("func a(key string) string {\n\tn := rand.Int()\n\tauthKey := fmt.Sprint(n, md5.Sum([]byte(key)))\n\treturn authKey\n}"));
        assert!(run(
            "func a(key string) {\n\tif rand.Intn(10) == 0 {\n\t\tlog(key)\n\t}\n}"
        ));
        for body in [
            "func a() string {\n\ttoken := fmt.Sprint(rand.Int())\n\treturn token\n}",
            "func a() string {\n\tn := rand.Int()\n\ttoken := fmt.Sprint(n)\n\treturn token\n}",
            "func newOTP() int {\n\tn := rand.Intn(900000)\n\treturn n\n}",
            "func a(n int) string {\n\tb[0] = letters[rand.Intn(len(letters))]\n\treturn string(b)\n}\nfunc b() {\n\ttoken := a(9)\n}",
            "func a(secret []byte) {\n\trand.Read(secret)\n}",
            "func inviteCode() int {\n\treturn rand.Int()\n}",
        ] {
            assert!(!run(body), "{body}");
        }
        // Nothing here says what the numbers are for.
        for body in [
            "func a(n int) string {\n\tb[0] = letters[rand.Intn(len(letters))]\n\treturn string(b)\n}",
            "var src = rand.NewSource(time.Now().UnixNano())",
            "func a(b []byte) {\n\trand.Read(b)\n}",
            "func a() int {\n\treturn rand.Int()\n}",
        ] {
            assert!(run(body), "{body}");
        }
    }

    #[test]
    fn cookies_in_a_list_belong_to_a_client() {
        let src = "package a\nfunc add(cookies []*http.Cookie, n, v string) []*http.Cookie {\n\tcookies[0].Value = v\n\tcookies = append(cookies, &http.Cookie{Name: n, Value: v})\n\treturn cookies\n}\nfunc one(n string) *http.Cookie {\n\treturn &http.Cookie{Name: n}\n}\n";
        for rule in [
            "G124",
            "go.cookie-missing-secure",
            "go.cookie-missing-httponly",
        ] {
            assert_eq!(shown(rule, src, &[3, 4, 8]), [8], "{rule}");
            let server = format!("{src}func b(w http.ResponseWriter) {{}}\n");
            assert_eq!(shown(rule, &server, &[3, 4, 8]), [3, 4, 8], "{rule}");
        }
    }

    #[test]
    fn gosec_cookies_with_flags_from_a_value_are_notes() {
        let run = |fields: &str| {
            let src = format!("package a\nfunc set(w http.ResponseWriter, v string, on bool) {{\n\thttp.SetCookie(w, &http.Cookie{{ // {{ note\n\t\tName: \"n\",\n{fields}\t}})\n}}\n");
            shown("G124", &src, &[3]).is_empty()
        };
        assert!(run("\t\tValue: v,\n\t\tHttpOnly: true,\n\t\tSecure: on,\n"));
        assert!(run("\t\tValue: \"\",\n\t\tMaxAge: -1,\n"));
        assert!(!run("\t\tValue: v,\n\t\tHttpOnly: true,\n"));
        assert!(!run(
            "\t\tValue: v,\n\t\tHttpOnly: true,\n\t\tSecure: false,\n"
        ));
        assert!(!run("\t\tValue: v,\n\t\tSecure: on,\n"));
        assert!(!run("\t\tValue: v,\n\t\tMaxAge: -1,\n"));
        assert!(run("\t\tValue: \"x\",\n\t\tMaxAge: 60,\n"));
    }

    #[test]
    fn redirects_to_the_own_host_or_an_unread_result_are_notes() {
        let run = |body: &str| {
            let line = body.lines().count() as u64 + 2;
            let src = format!("package a\nfunc (h *H) f(w http.ResponseWriter, r *http.Request, to string) {{\n{body}\n}}\n");
            shown("go.open-redirect.open-redirect", &src, &[line]).is_empty()
        };
        assert!(run("\thost := r.Host\n\tif name, _, err := net.SplitHostPort(r.Host); err == nil {\n\t\thost = name\n\t}\n\tu := &url.URL{\n\t\tScheme: \"https\",\n\t\tHost: host,\n\t}\n\thttp.Redirect(w, r, u.String(), 302)"));
        assert!(run("\tpath, err := h.strip(r.URL.Path)\n\tu := h.link(path)\n\thttp.Redirect(w, r, u, 302)"));
        for body in [
            "\tnext := r.URL.Query().Get(\"next\")\n\tu, err := url.Parse(next)\n\thttp.Redirect(w, r, u.String(), 302)",
            "\tnext := r.FormValue(\"next\")\n\thttp.Redirect(w, r, \"https://\"+r.Host+next, 302)",
            "\thttp.Redirect(w, r, h.next(r), 302)",
            "\thttp.Redirect(w, r, h.fix(to), 302)",
            "\tvar form Form\n\tdecoder.Decode(&form)\n\thttp.Redirect(w, r, h.fix(form.Next), 302)",
            "\thttp.Redirect(w, r, r.URL.Path+\"/\", 302)",
            "\thttp.Redirect(w, r, strings.TrimPrefix(r.URL.Path, \"/to\"), 302)",
        ] {
            assert!(!run(body), "{body}");
        }
    }

    #[test]
    fn a_number_inside_its_limits_can_be_converted() {
        let rule = "trailofbits.go.string-to-int-signedness-cast.string-to-int-signedness-cast";
        let run = |check: &str| {
            let src = format!("package a\nfunc f(s string) int32 {{\n\tn, err := strconv.Atoi(s)\n{check}\treturn int32(n)\n}}\n");
            shown(rule, &src, &[3]).is_empty()
        };
        assert!(run(
            "\tif n <= 0 || n > math.MaxInt32 {\n\t\treturn 0\n\t}\n"
        ));
        assert!(!run("\tif err != nil {\n\t\treturn 0\n\t}\n"));
        assert!(!run("\tif n < 0 {\n\t\treturn 0\n\t}\n"));
    }

    #[test]
    fn a_kept_cancel_function_is_not_lost() {
        let src = "package a\nfunc a(t *Task) {\n\tctx, cancel := context.WithCancel(bg)\n\tt.ctx = ctx\n\tt.cancel = cancel\n}\nfunc b(t *Task) {\n\tctx, cancel := context.WithCancel(bg)\n\tt.ctx = ctx\n\t_ = cancel\n}\nfunc c(t *Task) {\n\tctx, _ := context.WithCancel(bg)\n\tt.ctx = ctx\n}\n";
        assert_eq!(shown("G118", src, &[3, 8, 13]), [8, 13]);
    }

    #[test]
    fn a_limited_body_cannot_fill_the_memory() {
        let src = "package a\nfunc a(w http.ResponseWriter, r *http.Request) {\n\tr.Body = http.MaxBytesReader(w, r.Body, max)\n\tr.ParseMultipartForm(max)\n}\nfunc b(w http.ResponseWriter, r *http.Request) {\n\t// http.MaxBytesReader(w, r.Body, max)\n\tr.ParseMultipartForm(max)\n}\n";
        assert_eq!(shown("G120", src, &[4, 8]), [8]);
    }

    #[test]
    fn a_public_key_may_be_read_but_not_changed() {
        let src = "package a\nfunc a() {\n\tos.WriteFile(publicKeyPath, publicBytes, 0644)\n\tos.WriteFile(privateKeyPath, privateBytes, 0644)\n\tos.WriteFile(publicKeyPath, publicBytes, 0666)\n\tos.WriteFile(publicDir+name, secret, 0644)\n}\n";
        assert_eq!(shown("G306", src, &[3, 4, 5, 6]), [4, 5, 6]);
    }

    #[test]
    fn serve_file_refuses_parent_steps_in_the_request_path() {
        let src = "package a\nfunc a(w http.ResponseWriter, r *http.Request) {\n\tp := filepath.Join(dir, r.URL.Path)\n\tos.Stat(p)\n\thttp.ServeFile(w, r, p)\n\tq := filepath.Join(dir, r.URL.Query().Get(\"f\"))\n\thttp.ServeFile(w, r, q)\n}\n";
        assert_eq!(shown("G703", src, &[4, 5, 7]), [4, 7]);
    }

    #[test]
    fn an_origin_check_must_be_able_to_refuse() {
        let rule = "go.gorilla.websocket-missing-origin-check";
        let run = |check: &str| {
            let src = format!("package a\nfunc up() *websocket.Upgrader {{\n\treturn &websocket.Upgrader{{\n\t\tCheckOrigin: {check},\n\t}}\n}}\nfunc same(r *http.Request) bool {{\n\treturn r.Host == host\n}}\nfunc all(r *http.Request) bool {{\n\treturn true\n}}\n");
            shown(rule, &src, &[3]).is_empty()
        };
        assert!(run(
            "func(r *http.Request) bool {\n\t\t\treturn allowed(r, origins)\n\t\t}"
        ));
        assert!(run("same"));
        assert!(!run("func(r *http.Request) bool { return true }"));
        assert!(!run(
            "func(r *http.Request) bool {\n\t\t\tlog(r)\n\t\t\treturn true // false\n\t\t}"
        ));
        assert!(!run("all"));
        assert!(!run("other.Check"));
    }

    #[test]
    fn copied_commands_are_harmless() {
        let src = "package a\nfunc a(cmd *exec.Cmd) *exec.Cmd {\n\treturn &exec.Cmd{\n\t\tPath: cmd.Path,\n\t\tArgs: cmd.Args,\n\t}\n}\nfunc b(args []string) *exec.Cmd {\n\treturn &exec.Cmd{\n\t\tPath: args[0],\n\t\tArgs: args,\n\t}\n}\n";
        assert_eq!(shown("go.dangerous-exec-cmd", src, &[3, 9]), [9]);
    }

    /// Whether the finding on the last line of `body`, in a function with this `head`, is a note.
    fn is_note_in(rule: &str, top: &str, head: &str, body: &str) -> bool {
        let line = (top.lines().count() + body.lines().count() + 2) as u64;
        let src = format!("package a\n{top}{head} {{\n{body}\n}}\n");
        shown(rule, &src, &[line]).is_empty()
    }

    #[test]
    fn test_helpers_are_notes_and_their_neighbours_are_not() {
        let body = "\tos.MkdirAll(dir, 0777)";
        let run = |top: &str, head: &str| is_note_in("G301", top, head, body);
        assert!(run("", "func newDir(t *testing.T, dir string)"));
        assert!(run(
            "import \"github.com/stretchr/testify/require\"\n",
            "func newDir(dir string)"
        ));
        assert!(run("import \"testing\"\n", "func fakeDir(dir string)"));
        assert!(!run("import \"testing\"\n", "func newDir(dir string)"));
        assert!(!run("", "func testDir(dir string)"));
    }

    #[test]
    fn markup_from_escaped_and_fixed_parts_is_a_note() {
        let run = |body: &str| {
            let head = "func (h *H) f(name string, size int, icon template.HTML, r *http.Request) template.HTML";
            let icon = "\tkind := \"a\"\n\tif size > 3 {\n\t\tkind = \"b\"\n\t}\n";
            is_note_in(
                "go.formatted-template-string",
                "",
                head,
                &format!("{icon}{body}"),
            )
        };
        for body in [
            "\treturn template.HTML(`<a>` + html.EscapeString(name) + `</a>`)",
            "\treturn template.HTML(fmt.Sprintf(`<i width=\"%d\" class=\"%s\">`, size, kind))",
            "\treturn template.HTML(`<img src=\"` + setting.AssetURL + `/x.png\">`)",
            "\tsafe := url.PathEscape(name)\n\treturn template.HTML(\"<a href='\" + safe + \"'>\")",
        ] {
            assert!(run(body), "{body}");
        }
        for body in [
            "\treturn template.HTML(`<a>` + name + `</a>`)",
            "\treturn template.HTML(fmt.Sprintf(`<i>%s</i>`, r.FormValue(\"q\")))",
            "\treturn template.HTML(`<a>` + html.UnescapeString(name) + `</a>`)",
            "\tsafe := url.PathEscape(name)\n\tsafe += name\n\treturn template.HTML(\"<a>\" + safe)",
            "\treturn template.HTML(`<img src=\"` + h.URL + `\">`)",
        ] {
            assert!(!run(body), "{body}");
        }
    }

    #[test]
    fn redirects_to_a_configured_address_are_notes() {
        let handler = "func (h *Site) f(w http.ResponseWriter, r *http.Request)";
        let run = |head: &str, body: &str| is_note_in("G710", "", head, body);
        for body in [
            "\thttp.Redirect(w, r, strings.TrimSuffix(setting.AppURL, \"/\")+r.URL.RequestURI(), 302)",
            "\thttp.Redirect(w, r, h.cfg.PublicURL+\"?error=\"+r.FormValue(\"e\"), 302)",
            "\ttarget := h.baseURL + \"/login\"\n\ttarget += \"?next=\" + r.FormValue(\"n\")\n\thttp.Redirect(w, r, target, 302)",
            "\tto, err := h.store.Link(r.PathValue(\"id\"))\n\thttp.Redirect(w, r, to, 302)",
        ] {
            assert!(run(handler, body), "{body}");
        }
        for body in [
            "\thttp.Redirect(w, r, setting.AppURL+r.FormValue(\"n\"), 302)",
            "\thttp.Redirect(w, r, r.FormValue(\"n\")+\"/login\", 302)",
            "\tto := url.PathUnescape(r.PathValue(\"to\"))\n\thttp.Redirect(w, r, to, 302)",
            "\tcfg := h.read(r.FormValue(\"n\"))\n\thttp.Redirect(w, r, cfg.URL+\"/login\", 302)",
        ] {
            assert!(!run(handler, body), "{body}");
        }
        // The function that makes the handler gets the address when the program starts.
        let made = "func toHTTPS(base string) http.Handler";
        let body = "\treturn http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {\n\t\thttp.Redirect(w, r, base+r.URL.Path, 302)";
        assert!(run(made, body));
        assert!(!run(
            "func send(w http.ResponseWriter, r *http.Request, base string)",
            "\thttp.Redirect(w, r, base+r.URL.Path, 302)"
        ));
    }

    #[test]
    fn a_reader_of_the_whole_request_counts_by_what_it_reads() {
        let run = |reader: &str| {
            let src = format!("package a\nfunc (h *H) f(w http.ResponseWriter, r *http.Request) {{\n\tto := h.place(r)\n\thttp.Redirect(w, r, to, 302)\n}}\n{reader}");
            shown("G710", &src, &[4]).is_empty()
        };
        assert!(run(""));
        assert!(run(
            "func (h *H) place(r *http.Request) string {\n\treturn \"/a\" + r.URL.RequestURI()\n}\n"
        ));
        assert!(!run(
            "func (h *H) place(r *http.Request) string {\n\treturn r.URL.Query().Get(\"to\")\n}\n"
        ));
    }

    #[test]
    fn cookies_without_a_secret_are_notes() {
        let run = |rule: &str, fields: &str| {
            let body = format!("\thttp.SetCookie(w, &http.Cookie{{{fields}}})");
            let head = "func set(w http.ResponseWriter, v string)";
            is_note_in(rule, "", head, &body)
        };
        let http_only = "go.cookie-missing-httponly";
        assert!(run(
            http_only,
            "Name: \"csrf_token\", Value: v, Secure: true"
        ));
        assert!(!run(http_only, "Name: \"csrf_token\", Value: v"));
        assert!(!run(http_only, "Name: \"session\", Value: v, Secure: true"));
        assert!(run(http_only, "Name: \"lang\", Value: v"));
        assert!(!run(http_only, "Name: \"lang_session\", Value: v"));
        assert!(run(http_only, "Name: \"login\", Value: \"true\""));
        assert!(!run(http_only, "Name: \"login\", Value: \"id:\" + v"));
        assert!(run(http_only, "Name: \"session\", MaxAge: -1"));
        assert!(run(
            "go.cookie-missing-secure",
            "Name: \"session\", Path: \"/\""
        ));
        assert!(!run(
            "go.cookie-missing-secure",
            "Name: \"session\", Value: v"
        ));
        let later = |age: &str| {
            let body = format!("\tc := newCookie(v)\n\tc.MaxAge = {age}\n\thttp.SetCookie(w, c)");
            is_note_in("G124", "", "func end(w http.ResponseWriter)", &body)
        };
        assert!(later("-1"));
        assert!(!later("3600"));
    }

    #[test]
    fn random_fractions_and_strong_generators_are_plain() {
        let run = |imports: &str, body: &str| {
            let src = format!("package a\nimport (\n\t\"math/rand\"\n{imports})\n{body}\n");
            shown("go.math-random-used", &src, &[3]).is_empty()
        };
        assert!(run("", "func a() float64 {\n\treturn rand.Float64()\n}"));
        assert!(!run("", "func a() {\n\tsave(token, rand.Float64())\n}"));
        assert!(run(
            "",
            "func a(seed [32]byte) *rand.Rand {\n\treturn rand.New(rand.NewChaCha8(seed))\n}"
        ));
        assert!(!run(
            "",
            "func a(seed int64) int64 {\n\ttoken := rand.New(rand.NewSource(seed)).Int63()\n\treturn token\n}"
        ));
        assert!(run(
            "\t\"image\"\n",
            "type noise struct {\n\trng *rand.Rand\n}"
        ));
        let pick = |name: &str| {
            format!("func {name}(n int) string {{\n\treturn string(letters[rand.Intn(n)])\n}}\nfunc b() {{\n\ttoken := {name}(9)\n}}")
        };
        assert!(run("\t\"crypto/rand\"\n", &pick("PseudoText")));
        assert!(!run("\t\"crypto/rand\"\n", &pick("Text")));
    }

    #[test]
    fn a_leaked_password_lookup_and_a_built_signature() {
        let lookup = "package a\nconst api = \"https://api.pwnedpasswords.com/range/\"\nfunc find(password string) {\n\th := sha1.New()\n\th.Write([]byte(password))\n\tsum := hex.EncodeToString(h.Sum(nil))\n\tget(api + sum[:5])\n}\n";
        assert_eq!(hashes(lookup), [0u64; 0]);
        assert_eq!(
            hashes(&lookup.replace("get(api + sum[:5])", "save(sum)")),
            [4]
        );
        let built = "package a\nfunc (c *client) call(m string) string {\n\tmsg := strings.Builder{}\n\tmsg.WriteString(m)\n\tmsg.WriteString(c.secret)\n\tsum := md5.Sum([]byte(msg.String()))\n\treturn hex.EncodeToString(sum[:])\n}\n";
        assert_eq!(hashes(built), [6]);
        assert_eq!(hashes(&built.replace("c.secret", "c.version")), [0u64; 0]);
    }

    #[test]
    fn private_folders_and_empty_files_are_notes() {
        let head = "func a(name string)";
        let run = |rule: &str, body: &str| is_note_in(rule, "", head, body);
        let folder = "\tdir, err := os.MkdirTemp(\"\", \"a\")\n\tos.MkdirAll(filepath.Join(dir, name), 0777)";
        assert!(run("G301", folder));
        assert!(!run(
            "G301",
            &folder.replace("os.MkdirTemp(\"\", \"a\")", "os.Getwd()")
        ));
        assert!(run("G306", "\tos.WriteFile(name, nil, 0666)"));
        assert!(!run("G306", "\tos.WriteFile(name, data, 0666)"));
    }

    #[test]
    fn a_name_that_is_checked_letter_by_letter_is_no_path() {
        let read = "package a\nfunc read(sid string) ([]byte, error) {\n\treturn os.ReadFile(filepath.Join(dir, sid))\n}\n";
        let run = |check: &str| shown("G703", &format!("{read}{check}"), &[3]).is_empty();
        let letters = "func isValid(sid string) bool {\n\tfor _, c := range sid {\n\t\tif (c < '0' || c > '9') && (c < 'a' || c > 'f') {\n\t\t\treturn false\n\t\t}\n\t}\n\treturn true\n}\n";
        assert!(run(letters));
        assert!(run("var ok = regexp.MustCompile(`^[a-z0-9]+$`)\nfunc isValid(sid string) bool {\n\treturn ok.MatchString(sid)\n}\n"));
        assert!(!run(""));
        assert!(!run(&letters.replace("sid", "name")));
        assert!(!run(&letters.replace("c > '9'", "c > '9' && c != '/'")));
        assert!(!run("var ok = regexp.MustCompile(`^[a-z./]+$`)\nfunc isValid(sid string) bool {\n\treturn ok.MatchString(sid)\n}\n"));
    }

    #[test]
    fn commands_of_the_program_itself_are_notes() {
        let run = |head: &str, body: &str| is_note_in("G702", "", head, body);
        let plain = "func a()";
        assert!(run(
            plain,
            "\tself, _ := os.Executable()\n\texec.Command(self, os.Args[1:]...)"
        ));
        assert!(run(plain, "\texec.Command(os.Getenv(\"EDITOR\"), file)"));
        assert!(run(
            "func replace(path string, args []string) error",
            "\treturn syscall.Exec(path, args, os.Environ())"
        ));
        let handler = "func a(w http.ResponseWriter, r *http.Request)";
        assert!(!run(handler, "\texec.Command(r.FormValue(\"cmd\"))"));
        assert!(!run(handler, "\texec.Command(os.Getenv(\"EDITOR\"), file)"));
        assert!(!run(
            plain,
            "\texec.Command(\"sh\", \"-c\", os.Getenv(\"SSH_ORIGINAL_COMMAND\"))"
        ));
    }

    #[test]
    fn data_answers_and_filled_nonces_are_safe() {
        let head = "func a(w http.ResponseWriter, r *http.Request)";
        let run = |body: &str| is_note_in("G705", "", head, body);
        let typed = "\tw.Header().Set(\"Content-Type\", \"application/json\")\n\tw.Write(data)";
        assert!(run(typed));
        assert!(!run(&typed.replace("application/json", "text/html")));
        assert!(!run("\tif api {\n\t\tw.Header().Set(\"Content-Type\", \"application/json\")\n\t}\n\tw.Write(data)"));
        assert!(!run("\tw.Write(data)"));
        let seal = |fill: &str| {
            let body =
                format!("\tnonce := make([]byte, 12)\n{fill}\tgcm.Seal(nil, nonce, data, nil)");
            is_note_in("G407", "", "func a(data []byte)", &body)
        };
        assert!(seal("\tio.ReadFull(rand.Reader, nonce)\n"));
        assert!(!seal(""));
    }

    #[test]
    fn profiling_pages_count_when_a_server_shows_them() {
        let rule = "G108";
        let import = "package a\nimport _ \"net/http/pprof\"\n";
        let run = |code: &str| shown(rule, &format!("{import}{code}"), &[2]).is_empty();
        assert!(run("func a() {\n\thttp.ListenAndServe(addr, router)\n}\n"));
        assert!(!run("func a() {\n\thttp.ListenAndServe(addr, nil)\n}\n"));
        assert!(run("var s = http.Server{Addr: addr, Handler: router}\n"));
        assert!(!run("var s = http.Server{Addr: addr}\n"));
        assert!(!run(
            "func a() {\n\tmux.HandleFunc(\"/p\", pprof.Index)\n}\n"
        ));
    }

    #[test]
    fn a_joined_archive_path_is_checked_with_its_separator() {
        let run = |check: &str| {
            let src = format!("package a\nfunc one(f *zip.File, dir string) error {{\n\tpath := filepath.Join(dir, f.Name)\n{check}\treturn write(path)\n}}\nfunc all(dir string) {{\n\tdir = filepath.Clean(dir) + string(os.PathSeparator)\n}}\n");
            shown("G305", &src, &[3]).is_empty()
        };
        assert!(run(
            "\tif !strings.HasPrefix(path, dir) {\n\t\treturn errBad\n\t}\n"
        ));
        assert!(!run(""));
        assert!(!run(
            "\tif !strings.HasPrefix(path, dir) {\n\t\tlog(path)\n\t}\n"
        ));
    }

    #[test]
    fn a_server_for_certificate_checks_only_redirects() {
        let src = "package a\nfunc a() {\n\thttp.ListenAndServe(\":80\", manager.HTTPHandler(nil))\n\thttp.ListenAndServe(\":80\", router)\n}\n";
        assert_eq!(shown("go.lang.use-tls.use-tls", src, &[3, 4]), [4]);
    }

    #[test]
    fn a_target_from_a_checking_function_is_a_note() {
        let run = |to: &str, check: &str| {
            let src = format!("package a\nfunc f(w http.ResponseWriter, r *http.Request, host string) {{\n\tnext := r.FormValue(\"next\")\n\thttp.Redirect(w, r, {to}, 302)\n}}\n{check}");
            shown("go.open-redirect.open-redirect", &src, &[4]).is_empty()
        };
        let check = |body: &str| format!("func checkNext(to string) string {{\n{body}\n}}\n");
        let slashes =
            check("\tif strings.HasPrefix(to, \"//\") {\n\t\treturn \"/\"\n\t}\n\treturn to");
        let hosts = check(
            "\tu, _ := url.Parse(to)\n\tif u.Host != own {\n\t\treturn \"/\"\n\t}\n\treturn to",
        );
        assert!(run("checkNext(next)", &slashes));
        assert!(run("checkNext(next)", &hosts));
        assert!(run(
            "checkNext(next)",
            &check("\treturn safeRedirectURL(to)")
        ));
        assert!(run("safeRedirectURL(next)", ""));
        assert!(run(
            "fmt.Sprintf(\"https://%s%s\", host, checkNext(next))",
            &slashes
        ));
        // The function looks at nothing that matters, or its name promises nothing.
        assert!(!run("checkNext(next)", ""));
        assert!(!run(
            "checkNext(next)",
            &check("\treturn strings.TrimSpace(to)")
        ));
        assert!(!run(
            "checkNext(next)",
            &hosts.replace("u.Host != own", "u.Host == \"\"")
        ));
        assert!(!run("unsafeRedirectURL(next)", ""));
        assert!(!run("checkNext(next)+r.FormValue(\"more\")", &slashes));
    }

    #[test]
    fn redirects_to_a_path_of_the_package_are_notes() {
        let run = |body: &str| {
            let head = "func f(w http.ResponseWriter, r *http.Request)";
            is_note_in("go.open-redirect.open-redirect", "", head, body)
        };
        let added = "\tto := loginPath\n\tto += \"?next=\" + url.QueryEscape(r.FormValue(\"n\"))\n\thttp.Redirect(w, r, to, 302)";
        assert!(run(added));
        assert!(!run(&added.replace("\"?next=\"", "\"next\"")));
        assert!(!run(&added.replace("loginPath", "r.FormValue(\"to\")")));
        let joined =
            "\tto := path.Join(sharesPath, r.FormValue(\"id\"))\n\thttp.Redirect(w, r, to, 302)";
        assert!(run(joined));
        assert!(!run(&joined.replace(
            "sharesPath, r.FormValue(\"id\")",
            "r.FormValue(\"id\"), \"x\""
        )));
        let read = "\tvar to string\n\tto = loginPath\n\tfmt.Sscan(r.FormValue(\"n\"), &to)\n\thttp.Redirect(w, r, to, 302)";
        assert!(!run(read));
    }

    #[test]
    fn a_link_sets_no_request_header_but_the_referer() {
        let run = |name: &str| {
            let head = "func f(w http.ResponseWriter, r *http.Request)";
            let body = format!("\tu := r.URL\n\thost := r.Host\n\tif h := r.Header.Get(\"{name}\"); h != \"\" {{\n\t\thost = h\n\t}}\n\tu.Host = host\n\thttp.Redirect(w, r, u.String(), 302)");
            is_note_in("G710", "", head, &body)
        };
        assert!(run("X-Forwarded-Host"));
        assert!(!run("Referer"));
    }

    #[test]
    fn a_config_with_its_own_certificate_check_is_a_note() {
        let run = |check: &str| {
            let src = format!("package a\nfunc a() *tls.Config {{\n\treturn &tls.Config{{\n\t\tInsecureSkipVerify: true,\n{check}\t}}\n}}\n");
            shown("G402", &src, &[4]).is_empty()
        };
        assert!(run("\t\tVerifyConnection: func(s tls.ConnectionState) error {\n\t\t\treturn verify(s)\n\t\t},\n"));
        assert!(run("\t\tVerifyPeerCertificate: verifyChain,\n"));
        assert!(!run(""));
        assert!(!run("\t\tVerifyPeerCertificate: nil,\n"));
        assert!(!run(
            "\t\tVerifyConnection: func(s tls.ConnectionState) error {\n\t\t\treturn nil\n\t\t},\n"
        ));
    }

    #[test]
    fn a_seal_without_a_nonce_makes_its_own() {
        let head = "func a(gcm cipher.AEAD, data []byte)";
        let run = |body: &str| is_note_in("G407", "", head, body);
        assert!(run("\tgcm.Seal(nil, nil, data, nil)"));
        assert!(!run("\tgcm.Seal(nil, fixed, data, nil)"));
        assert!(!run("\tgcm.Seal(nil, []byte(\"0123456789ab\"), data, nil)"));
    }

    #[test]
    fn a_body_limited_by_every_caller_is_a_note() {
        let run = |name: &str, other: &str| {
            let src = format!("package a\nfunc {name}(r *http.Request) error {{\n\treturn r.ParseMultipartForm(max)\n}}\nfunc one(w http.ResponseWriter, r *http.Request) {{\n\tr.Body = http.MaxBytesReader(w, r.Body, max)\n\t{name}(r)\n}}\n{other}");
            shown("G120", &src, &[3]).is_empty()
        };
        assert!(run("read", ""));
        assert!(!run("Read", ""));
        assert!(!run(
            "read",
            "func two(w http.ResponseWriter, r *http.Request) {\n\tread(r)\n}\n"
        ));
        let alone = "package a\nfunc read(r *http.Request) error {\n\treturn r.ParseMultipartForm(max)\n}\n";
        assert_eq!(shown("G120", alone, &[3]), [3]);
    }

    #[test]
    fn a_fixed_host_or_script_cannot_be_changed() {
        let head = "func a(id, script string)";
        let get = |address: &str| {
            let body = format!("\tto := {address}\n\treq, err := http.NewRequest(http.MethodGet, to, nil)\n\tclient.Do(req)");
            is_note_in("G704", "", head, &body)
        };
        assert!(get("fmt.Sprintf(\"https://api.example.com/users/%v\", id)"));
        assert!(get("\"https://api.example.com/\" + id"));
        assert!(!get("fmt.Sprintf(\"https://%s/users\", id)"));
        assert!(!get("\"https://api.example.com\" + id"));
        assert!(!get("id"));

        let rule = "go.dangerous-exec-command.dangerous-exec-command";
        let run = |body: &str| is_note_in(rule, "", head, body);
        assert!(run(
            "\tprobe := `x=1 && printf ok`\n\texec.Command(shell, \"-c\", probe)"
        ));
        assert!(run("\texec.Command(\"sh\", \"-c\", \"echo $0\", id)"));
        assert!(run("\texec.Command(tool, id)"));
        assert!(!run("\texec.Command(\"sh\", \"-c\", script)"));
        assert!(!run("\texec.Command(\"sh\", \"-c\", \"echo \"+id)"));
    }

    #[test]
    fn upload_names_and_served_paths_stay_in_the_folder() {
        let rule = "otto.verifier.go.path-traversal";
        let head = "func (c *Api) up(w http.ResponseWriter, r *http.Request)";
        let run = |body: &str| is_note_in(rule, "", head, body);
        let upload = "\t_, file, err := r.FormFile(\"f\")\n\tname := fmt.Sprintf(\"%s_%s\", id(), file.Filename)\n\tos.Remove(tempPath(name))";
        assert!(run(upload));
        assert!(!run(&upload.replace("id()", "r.FormValue(\"id\")")));
        assert!(!run(
            &upload.replace("file.Filename", "unescape(file.Filename)")
        ));
        assert!(!run(&upload.replace("os.Remove(", "os.RemoveAll(")));
        assert!(run("\thttp.ServeFile(w, r, folder(r.URL.Path))"));
        assert!(!run("\thttp.ServeFile(w, r, folder(r.FormValue(\"p\")))"));
    }

    #[test]
    fn yaml_fills_an_interface_with_plain_values() {
        let rule = "go.go-unsafe-deserialization-interface.go-unsafe-deserialization-interface";
        let run = |package: &str| {
            let body = format!("\tvar v interface{{}}\n\t{package}.Unmarshal(data, &v)");
            is_note_in(rule, "", "func a(data []byte)", &body)
        };
        assert!(run("yaml"));
        assert!(!run("msgpack"));
    }

    #[test]
    fn padding_and_delays_need_no_strong_random_numbers() {
        let run = |body: &str| {
            let src = format!("package a\nimport (\n\t\"math/rand/v2\"\n)\n{body}\n");
            shown("go.math-random-used", &src, &[3]).is_empty()
        };
        assert!(run(
            "func a() message {\n\treturn message{\n\t\tNonce: strings.Repeat(\"0\", rand.IntN(20)),\n\t}\n}"
        ));
        assert!(!run(
            "func a() message {\n\treturn message{\n\t\tNonce: fmt.Sprint(rand.IntN(20)),\n\t}\n}"
        ));
        let delay = "var draw = rand.Int64N\nfunc wait(n int64) time.Duration {\n\treturn time.Duration(draw(n))\n}";
        assert!(run(delay));
        assert!(!run(&format!(
            "{delay}\nfunc newToken() int64 {{\n\treturn draw(1 << 60)\n}}"
        )));
    }

    #[test]
    fn a_program_started_with_fixed_arguments_is_safe() {
        let body = "\tmode := \"echo\"\n\tif !on {\n\t\tmode = \"-echo\"\n\t}\n\tpid, err := syscall.ForkExec(\"/bin/stty\", []string{\"stty\", mode}, &attrs)";
        let run = |head: &str, body: &str| is_note_in("G204", "", head, body);
        assert!(run("func a(on bool)", body));
        assert!(!run(
            "func a(on bool, file string)",
            &body.replace("mode}", "file}")
        ));
        assert!(!run(
            "func a(on bool, file string)",
            &body.replace("\"/bin/stty\"", "file")
        ));
    }

    #[test]
    fn rights_only_matter_for_files_that_are_made() {
        let run = |flags: &str| {
            let body = format!("\tf, err := os.OpenFile(name, {flags}, 0777)");
            is_note_in("G302", "", "func a(name string, flags int)", &body)
        };
        assert!(run("os.O_RDWR"));
        assert!(run("os.O_WRONLY|os.O_APPEND"));
        assert!(!run("os.O_RDWR|os.O_CREATE"));
        assert!(!run("flags"));
    }

    #[test]
    fn a_cookie_added_to_a_list_below_belongs_to_a_client() {
        let src = "package a\nfunc fill(jar http.CookieJar, u *url.URL, v string) {\n\tvar all []*http.Cookie\n\tc := &http.Cookie{\n\t\tValue: v,\n\t}\n\tall = append(all, c)\n\tjar.SetCookies(u, all)\n}\n";
        assert_eq!(shown("go.cookie-missing-secure", src, &[4]), [0u64; 0]);
        let sent = src.replace("all = append(all, c)", "send(c)");
        assert_eq!(shown("go.cookie-missing-secure", &sent, &[4]), [4]);
    }

    #[test]
    fn json_for_another_program_is_no_command() {
        let run = |made: &str| {
            let body = format!("\tdata, err := {made}\n\tstdin.Write(data)");
            is_note_in("go.dangerous-command-write", "", "func a(in string)", &body)
        };
        assert!(run("json.Marshal(in)"));
        assert!(!run("[]byte(in), check(in)"));
    }

    #[test]
    fn a_random_number_can_label_a_request() {
        let run = |name: &str| {
            let src = format!("package a\nimport (\n\t\"math/rand\"\n)\nfunc a(req *http.Request) {{\n\treq.Header.Set(\"{name}\", fmt.Sprint(rand.Uint64()))\n}}\n");
            shown("go.math-random-used", &src, &[3]).is_empty()
        };
        assert!(run("X-Request-Id"));
        assert!(!run("X-Session-Request-Id"));
        assert!(!run("X-Auth"));
    }

    #[test]
    fn a_hash_counts_when_a_password_comes_through_another_helper() {
        let src = "package a\nfunc sum(data []byte) []byte {\n\th := md5.Sum(data)\n\treturn h[:]\n}\nfunc hexSum(s string) string {\n\tb := sum([]byte(s))\n\treturn hex.EncodeToString(b)\n}\nfunc (m *Manager) Hash(password string) string {\n\treturn hexSum(password)\n}\n";
        assert_eq!(hashes(src), [3]);
        assert_eq!(hashes(&src.replace("password", "page")), [0u64; 0]);
    }

    #[test]
    fn a_redirect_needs_input_that_was_followed() {
        let dir = tempfile::tempdir().unwrap();
        let src = "package a\nfunc f(w http.ResponseWriter, r *http.Request) {\n\tnext := r.FormValue(\"next\")\n\thttp.Redirect(w, r, next, 302)\n}\nfunc g(w http.ResponseWriter, r *http.Request) {\n\tnext := r.FormValue(\"next\")\n\tif next != own {\n\t\treturn\n\t}\n\thttp.Redirect(w, r, next, 302)\n}\n";
        std::fs::write(dir.path().join("a.go"), src).unwrap();
        let mut all = Sources::new(dir.path());
        let mut run = |engine: &str, rule: &str, line: u64| {
            let mut f = finding(rule, line);
            f.engine = engine.into();
            note(&mut all, &f, line)
        };
        assert_eq!(run("opengrep", "go.open-redirect", 4), None);
        assert_eq!(run("gosec", "G710", 4), None);
        assert_eq!(run("opengrep", "go.open-redirect", 11), Some(UNFOLLOWED));
        assert_eq!(run("gosec", "G710", 11), Some(UNFOLLOWED));
        let own = "otto.verifier.go.open-redirect";
        assert_eq!(run("otto-verifier", own, 4), None);
        assert!(run("otto-verifier", own, 11).is_some());
    }

    #[test]
    fn a_redirect_needs_a_link_that_names_the_host() {
        let dir = tempfile::tempdir().unwrap();
        let run = |engine: &str, rule: &str, body: &str| {
            let src = format!(
                "package a\nfunc (h *H) f(w http.ResponseWriter, r *http.Request) {{\n{body}\n}}\n"
            );
            std::fs::write(dir.path().join("a.go"), src).unwrap();
            let line = body.lines().count() as u64 + 2;
            let mut f = finding(rule, line);
            f.engine = engine.into();
            note(&mut Sources::new(dir.path()), &f, line)
        };
        let own = "otto.verifier.go.open-redirect";
        for body in [
            "\thttp.Redirect(w, r, r.URL.String()+\"/\", 302)",
            "\tw.Header().Set(\"Location\", r.URL.Path+\"index.html\")",
            "\tto := h.server + r.URL.RequestURI()\n\thttp.Redirect(w, r, to, 302)",
        ] {
            assert_eq!(run("otto-verifier", own, body), Some(OWN_PATH), "{body}");
        }
        for body in [
            "\thttp.Redirect(w, r, r.URL.Path[4:], 302)",
            "\tto := r.FormValue(\"host\")\n\thttp.Redirect(w, r, to+r.URL.Path, 302)",
        ] {
            assert_eq!(run("otto-verifier", own, body), None, "{body}");
        }
        let host = "\tu, _ := url.Parse(\"https://a.example/x\")\n\tu.Host = r.FormValue(\"host\")\n\thttp.Redirect(w, r, u.String(), 302)";
        assert_eq!(run("opengrep", "go.open-redirect", host), None);
        for body in [
            "\tto := r.FormValue(\"to\")\n\thttp.Redirect(w, r, h.login()+\"?to=\"+to, 302)",
            "\tto := url.QueryEscape(r.FormValue(\"to\"))\n\thttp.Redirect(w, r, to, 302)",
            "\thttp.Redirect(w, r, r.PostFormValue(\"to\"), 302)",
        ] {
            let found = run("opengrep", "go.open-redirect", body);
            assert_eq!(found, Some(UNFOLLOWED), "{body}");
        }
    }

    #[test]
    fn a_host_from_a_list_in_the_code_is_a_note() {
        let top = "type shop struct {\n\tURL string\n}\nvar shops = []shop{\n\t{URL: \"https://a.example\"},\n}\n";
        let run = |head: &str, address: &str| {
            let body = format!("\treq, err := http.NewRequest(\n\t\t\"GET\", {address}, nil)");
            is_note_in("G704", top, head, &body)
        };
        let head = "func f(from shop, id string)";
        assert!(run(
            head,
            "strings.TrimRight(from.URL, \"/\")+\"/v1/\"+url.PathEscape(id)"
        ));
        assert!(!run(head, "from.URL+id"));
        assert!(!run("func f(from Form, id string)", "from.URL+\"/v1/\"+id"));
        assert!(run(head, "\"https://api.example.com/v1?q=\"+id"));
        assert!(!run(head, "\"https://\"+id"));
        // The client's own methods take the address first.
        let get = |address: &str| is_note_in("G704", "", head, &format!("\tc.Get({address})"));
        assert!(get("\"https://api.example.com/v1?q=\" + id"));
        assert!(!get("id"));
    }

    #[test]
    fn a_middleware_may_limit_every_body() {
        let run = |next: &str| {
            let top = format!("func limit(h http.Handler) http.Handler {{\n\treturn http.HandlerFunc(func(w http.ResponseWriter, r *http.Request) {{\n\t\tr.Body = http.MaxBytesReader(w, r.Body, max)\n\t\t{next}\n\t}})\n}}\n");
            let head = "func (s *S) Upload(w http.ResponseWriter, r *http.Request)";
            is_note_in("G120", &top, head, "\tr.ParseMultipartForm(max)")
        };
        assert!(run("h.ServeHTTP(w, r)"));
        assert!(!run("read(r)"));
    }

    #[test]
    fn a_config_that_shows_its_own_certificate_is_a_servers() {
        let run = |make: &str, fields: &str| {
            let src = format!("package a\nfunc pair() {{\n\tx509.{make}(rand.Reader, t, t, pub, key)\n}}\nfunc config() *tls.Config {{\n\treturn &tls.Config{{\n{fields}\t\tInsecureSkipVerify: true,\n\t}}\n}}\n");
            let line = src.lines().position(|l| l.contains("Insecure")).unwrap() as u64 + 1;
            shown("G402", &src, &[line]).is_empty()
        };
        let own = "\t\tCertificates: []tls.Certificate{*cert},\n";
        assert!(run("CreateCertificate", own));
        assert!(!run("CreateCertificate", ""));
        assert!(!run("ParseCertificate", own));
        let client = format!("{own}\t\tServerName: name,\n");
        assert!(!run("CreateCertificate", &client));
    }

    #[test]
    fn parts_of_a_cleaned_path_stay_in_the_folder() {
        let run = |router: &str, part: &str| {
            let top = format!("import (\n\t\"github.com/gorilla/mux\"\n)\nfunc routes() {{\n\tr := mux.NewRouter()\n\t{router}\n}}\n");
            let head = "func send(w http.ResponseWriter, r *http.Request)";
            let body =
                format!("\tfile := filepath.Join(mux.Vars(r)[\"dir\"], {part})\n\tos.Stat(file)");
            is_note_in("G703", &top, head, &body)
        };
        assert!(run("r.Use(log)", "\"a\""));
        assert!(!run("r.SkipClean(true)", "\"a\""));
        assert!(!run("r.Use(log)", "r.FormValue(\"file\")"));
    }

    #[test]
    fn a_number_that_is_positive_keeps_its_value() {
        let run = |test: &str, ty: &str| {
            let src = format!("package a\nfunc f(v string) {{\n\tif n, err := strconv.ParseInt(v, 10, 64); {test} {{\n\t\tsize = {ty}(n)\n\t}}\n}}\n");
            shown("go.string-to-int-signedness-cast", &src, &[3]).is_empty()
        };
        assert!(run("err == nil && n > 0", "uint64"));
        assert!(!run("err == nil", "uint64"));
        assert!(!run("err == nil && n > 0", "int32"));
        assert!(!run("err == nil || n > 0", "uint64"));
    }

    #[test]
    fn stand_ins_for_tests_have_a_name() {
        for path in ["a/fake_client.go", "a/mock.go", "a/store_mock.go"] {
            assert!(is_test_double(path), "{path}");
        }
        for path in ["a/client.go", "mock/a.go", "a/mocking.go", "a/hammock.go"] {
            assert!(!is_test_double(path), "{path}");
        }
    }

    #[test]
    fn packages_for_tests_are_test_code() {
        for path in [
            "internal/testenv/upstreams/http.go",
            "server/servertest/server.go",
            "pkg/testhelpers/db.go",
        ] {
            assert!(is_test_package(path), "{path}");
        }
        for path in [
            "internal/latest/a.go",
            "speedtest/run.go",
            "test.go",
            "a/servertest.go",
        ] {
            assert!(!is_test_package(path), "{path}");
        }
    }

    #[test]
    fn rights_are_judged_by_the_file() {
        let run = |rule: &str, body: &str| is_note_in(rule, "", "func a(name string)", body);
        for body in [
            "\tos.Chmod(name, 0755)",
            "\tos.Chmod(tokenFile, 0660)",
            "\tos.OpenFile(name, os.O_CREATE, 0o640)",
            "\tlog(config.Name)\n\tos.OpenFile(\"/etc/a.d/b\", os.O_CREATE, 0o644) // for the config",
        ] {
            assert!(run("G302", body), "{body}");
        }
        for body in [
            "\tos.Chmod(name, 0777)",
            "\tos.Chmod(name, 0666)",
            "\tos.Chmod(tokenFile, 0644)",
            "\tos.OpenFile(\"/etc/a/config.yaml\", os.O_CREATE, 0o644)",
        ] {
            assert!(!run("G302", body), "{body}");
        }
        assert!(run("G306", "\tos.WriteFile(name, source, 0644)"));
        assert!(!run("G306", "\tos.WriteFile(name, password, 0644)"));
    }

    #[test]
    fn a_host_counts_when_a_request_sets_it() {
        let run = |host: &str| {
            let head = "func (s *S) f(w http.ResponseWriter, r *http.Request)";
            let body = format!("\tto := fmt.Sprintf(\"%s/%s\", {host}, id)\n\treq, err := http.NewRequest(\"GET\", to, nil)");
            is_note_in("go.tainted-url-host", "", head, &body)
        };
        assert!(run("s.config.BaseURL"));
        assert!(!run("r.FormValue(\"host\")"));
    }

    #[test]
    fn a_wrapped_server_and_a_modern_suite_are_notes() {
        let run = |rule: &str, body: &str| is_note_in(rule, "", "func a()", body);
        let rule = "otto.verifier.go.server-without-timeout";
        assert!(run(
            rule,
            "\tserver := safe.WithDefaults(&http.Server{Addr: a})"
        ));
        assert!(!run(rule, "\tserver := &http.Server{Addr: a}"));
        assert!(!run(rule, "\tserve(&http.Server{Addr: a})"));
        assert!(run("G402", "\t\ttls.TLS_RSA_WITH_AES_128_GCM_SHA256,"));
        assert!(!run("G402", "\t\ttls.TLS_RSA_WITH_RC4_128_SHA,"));
    }

    #[test]
    fn md5_used_to_validate_auth_token_is_not_demoted_as_checksum() {
        let src = r#"package a

func (m *Auth) isTokenValid(brandID int, playerID, token string) bool {
	expected := md5.Sum([]byte(strconv.Itoa(brandID) + "_" + playerID))
	return hex.EncodeToString(expected[:]) == token
}

func (s *Svc) HandlePendingWithdrawals(brandID, playerID int) string {
	tokenBytes := md5.Sum([]byte(strconv.Itoa(brandID) + "_" + strconv.Itoa(playerID)))
	return hex.EncodeToString(tokenBytes[:])
}

func (s *Svc) ComputeETag(fileBytes []byte) string {
	sum := md5.Sum(fileBytes)
	return hex.EncodeToString(sum[:])
}
"#;
        // Line 4 (`isTokenValid`) and line 9 (`tokenBytes`) stay active; line 14 (`ComputeETag`) is demoted.
        assert_eq!(hashes(src), [4, 9]);
    }
}
