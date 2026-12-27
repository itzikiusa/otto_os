//! Notes for Java findings. They read the method around the finding: what a socket is used for, what
//! a hash names, and whether a path was checked before the file is opened.

use std::path::Path;

use tree_sitter::{Node, Parser, Point};

use super::{Sources, NO_DATA_FLOW, PLAIN_RANDOM, STRONG_KEY};
use crate::Finding;

const LINE_BREAKS: &str =
    "Servlet containers refuse or replace line breaks in a header value, so it cannot start a new header.";
const SESSION_VALUE: &str =
    "Keeping a request value in the session is normal. It matters only where the code trusts it later.";
const PORT_PROBE: &str =
    "Otto's code check: the socket only shows whether a port is free or answers. Nothing is sent.";
const CERTIFICATE_NAME: &str =
    "The hash is the short name of a certificate, used to look it up. It protects no value.";
const LIMITED_SPEL: &str =
    "Otto's code check: the expression runs in a SimpleEvaluationContext, which cannot create objects or call static methods.";
const PLACEHOLDER_LIST: &str =
    "Otto's code check: only a list of `?` placeholders is added to the query. The values are bound.";
const CHECKED_PATH: &str =
    "The method opens the file only after it checked that the path stays in the folder.";
const FIXED_FILE: &str =
    "The file name is fixed, and the folder belongs to an object the server opened before.";
const LOCAL_SOCKET: &str =
    "Otto's code check: the connection stays on this machine, so nobody on the network can read it.";
const NEGOTIATED_TLS: &str =
    "Otto's code check: with this name Java picks the TLS version itself, and refuses the old ones.";
const TEST_CODE: &str = "This is test code. It is not part of the program that runs.";
const OWN_TLS_CHOICE: &str =
    "Otto's code check: this file names no TLS version, so Java picks it and refuses the old ones.";
const NAME_ONLY: &str =
    "This line passes a name on or builds text. It opens no file, and Otto reports the file access when input gets there unchecked.";

/// Calls on a socket that send and read nothing.
const PORT_CALLS: &[&str] = &[
    "bind",
    "close",
    "connect",
    "getLocalAddress",
    "getLocalPort",
    "getPort",
    "isBound",
    "isClosed",
    "isConnected",
    "setReuseAddress",
    "setSoTimeout",
];
/// Names of SSL contexts that stand for a version with known breaks.
const OLD_TLS: &[&str] = &[
    "\"SSLv2\"",
    "\"SSLv2Hello\"",
    "\"SSLv3\"",
    "\"TLSv1\"",
    "\"TLSv1.1\"",
];
/// Verbs of methods that change something.
const CHANGES: &[&str] = &[
    "add", "approve", "cancel", "change", "clear", "create", "delete", "disable", "edit", "enable",
    "import", "insert", "kill", "modify", "pause", "publish", "reject", "remove", "reset",
    "resume", "revoke", "save", "start", "stop", "submit", "trigger", "update", "upload",
];
/// Words in the names of methods that only show something.
const SHOWS: &[&str] = &[
    "check", "detail", "download", "export", "find", "form", "get", "index", "is", "list", "load",
    "next", "page", "query", "search", "show", "to", "view",
];
/// Ends of the names of objects that store data or run jobs.
const STORES: &[&str] = &[
    "biz",
    "client",
    "dao",
    "engine",
    "facade",
    "manager",
    "mapper",
    "repository",
    "scheduler",
    "service",
    "template",
];
const REQUEST_READS: &[&str] = &[
    "getParameter",
    "getHeader",
    "getQueryString",
    "getRequestURI",
    "getRequestURL",
    "getPathInfo",
    "getCookies",
    "getInputStream",
    "getReader",
    "getOriginalFilename",
];
/// Annotations of parameters that hold request data.
const REQUEST_PARAMETERS: &[&str] = &[
    "@CookieValue",
    "@FormParam",
    "@HeaderParam",
    "@ModelAttribute",
    "@PathParam",
    "@PathVariable",
    "@QueryParam",
    "@RequestBody",
    "@RequestHeader",
    "@RequestParam",
];
/// Annotations that don't make a framework call the method.
const PLAIN_ANNOTATIONS: &[&str] = &[
    "Deprecated",
    "NonNull",
    "NotNull",
    "Nullable",
    "SuppressWarnings",
    "VisibleForTesting",
];
/// Code that names a file.
const FILE_NAMING: &[&str] = &["new File(", "Path.of(", "Paths.get(", ".resolve("];
/// Code that opens or changes a file.
const FILE_ACCESS: &[&str] = &[
    "Files.",
    "FileUtils.",
    "IOUtils.",
    "ImageIO.",
    "new ClassPathResource(",
    "new FileInputStream(",
    "new FileOutputStream(",
    "new FileReader(",
    "new FileSystemResource(",
    "new FileWriter(",
    "new PrintWriter(",
    "new RandomAccessFile(",
    "new Scanner(",
    "new UrlResource(",
    "new ZipFile(",
    ".delete(",
    ".getResource(",
    ".getResourceAsStream(",
    ".mkdirs(",
    ".renameTo(",
    ".transferTo(",
];

type Look = fn(&Method<'_>, u64) -> Option<&'static str>;

/// One method of a Java file.
struct Method<'t> {
    node: Node<'t>,
    source: &'t str,
}

impl<'t> Method<'t> {
    fn text(&self, node: Node<'_>) -> &'t str {
        &self.source[node.byte_range()]
    }

    fn field(&self, node: Node<'_>, name: &str) -> &'t str {
        node.child_by_field_name(name).map_or("", |n| self.text(n))
    }

    fn all(&self, kinds: &[&str]) -> Vec<Node<'t>> {
        let mut found = Vec::new();
        let mut stack = vec![self.node];
        while let Some(cur) = stack.pop() {
            if kinds.contains(&cur.kind()) {
                found.push(cur);
            }
            stack.extend(cur.named_children(&mut cur.walk()));
        }
        found
    }

    fn on_line(&self, kinds: &[&str], line: u64) -> Vec<Node<'t>> {
        let row = (line as usize).saturating_sub(1);
        let mut found = self.all(kinds);
        found.retain(|n| (n.start_position().row..=n.end_position().row).contains(&row));
        found
    }

    fn arguments(&self, call: Node<'t>) -> Vec<Node<'t>> {
        call.child_by_field_name("arguments")
            .map(|list| list.named_children(&mut list.walk()).collect())
            .unwrap_or_default()
    }

    /// The type of the parameter `name`, when the method never gives it another value.
    fn parameter_type(&self, name: &str) -> Option<&'t str> {
        let is_set = self
            .all(&["assignment_expression"])
            .into_iter()
            .any(|a| self.field(a, "left") == name);
        if is_set {
            return None;
        }
        self.all(&["formal_parameter"])
            .into_iter()
            .find(|p| self.field(*p, "name") == name && !self.text(*p).contains('@'))
            .map(|p| self.field(p, "type"))
    }

    /// No framework calls the method, and it reads no request: its caller chose every value.
    fn is_helper(&self) -> bool {
        let modifiers = self
            .node
            .named_children(&mut self.node.walk())
            .find(|c| c.kind() == "modifiers");
        let annotations: Vec<Node<'t>> = modifiers
            .map(|m| m.named_children(&mut m.walk()).collect())
            .unwrap_or_default();
        let is_plain = annotations
            .into_iter()
            .filter(|a| a.kind().ends_with("annotation"))
            .all(|a| PLAIN_ANNOTATIONS.contains(&self.field(a, "name")));
        let text = self.text(self.node);
        is_plain && !REQUEST_READS.iter().any(|read| text.contains(read))
    }
}

/// Runs `look` on the method around `line`.
fn in_method<T>(
    src: &mut Sources<'_>,
    f: &Finding,
    line: u64,
    look: impl Fn(&Method<'_>, u64) -> T,
) -> Option<T> {
    if !f.path.ends_with(".java") {
        return None;
    }
    let source = src.lines(&f.path).join("\n");
    let row = (line as usize).checked_sub(1)?;
    let code = source.lines().nth(row)?;
    let at = Point::new(row, code.len() - code.trim_start().len());
    let mut parser = Parser::new();
    parser
        .set_language(&tree_sitter_java::LANGUAGE.into())
        .ok()?;
    let tree = parser.parse(&source, None)?;
    let mut node = tree.root_node().named_descendant_for_point_range(at, at)?;
    while !matches!(
        node.kind(),
        "method_declaration" | "constructor_declaration"
    ) {
        node = node.parent()?;
    }
    let method = Method {
        node,
        source: &source,
    };
    Some(look(&method, line))
}

/// `src/test/`, `src/androidTest/`, `src/test-integration/`, `src/it/`.
fn is_test_code(path: &str) -> bool {
    let is_test_set = |folder: &str| {
        folder == "it"
            || folder
                .split(['-', '_'])
                .flat_map(words)
                .any(|word| matches!(word.as_str(), "test" | "tests"))
    };
    let folders: Vec<&str> = path.split('/').collect();
    folders
        .windows(3)
        .any(|part| part[0] == "src" && is_test_set(part[1]))
}

/// The code shows the weakness of a rule whose findings are notes otherwise.
pub(super) fn is_weakness(src: &mut Sources<'_>, f: &Finding, line: u64) -> bool {
    let is = |name: &str| f.rule.ends_with(name);
    if !f.path.ends_with(".java") || is_test_code(&f.path) {
        return false;
    }
    if is("insecure-trust-manager") {
        in_method(src, f, line, accepts_every_server) == Some(true)
    } else if is("insecure-hostname-verifier") {
        let from = (line as usize).saturating_sub(1);
        src.lines(&f.path)
            .iter()
            .skip(from)
            .take(12)
            .any(|code| code.contains("return true;") || code.contains("-> true"))
    } else if is("ldap-injection") {
        in_method(src, f, line, searches_for_a_raw_name) == Some(true)
    } else if is("unrestricted-request-mapping") {
        in_method(src, f, line, changes_data) == Some(true) && src.has_open_cookie_login()
    } else {
        false
    }
}

/// Why this finding, of any engine, is a note and not a weakness.
pub(super) fn note(src: &mut Sources<'_>, f: &Finding, line: u64) -> Option<&'static str> {
    let is = |name: &str| f.rule.ends_with(name);
    if is_test_code(&f.path) {
        return Some(TEST_CODE);
    }
    if is("weak-ssl-context") {
        let call = src.call(&f.path, line);
        return (!OLD_TLS.iter().any(|name| call.contains(name))).then_some(NEGOTIATED_TLS);
    }
    if is("disallow-old-tls-versions1") {
        let names_old = |code: &String| OLD_TLS.iter().any(|name| code.contains(name));
        return (!src.lines(&f.path).iter().any(names_old)).then_some(OWN_TLS_CHOICE);
    }
    if is("http-response-splitting") {
        return Some(LINE_BREAKS);
    }
    if is("tainted-session-from-http-request") {
        return Some(SESSION_VALUE);
    }
    let look: Look = if is("unencrypted-socket") {
        carries_nothing
    } else if is("use-of-sha1") || is("use-of-md5") || is("weak-hash-config") {
        names_a_certificate
    } else if is("use-of-weak-rsa-key") {
        makes_a_strong_key
    } else if is("weak-random") {
        plain_random_method
    } else if is("unvalidated-redirect") {
        redirects_for_its_caller
    } else if is("spel-injection") {
        limits_the_expression
    } else if is("trust-boundary-session") {
        stores_a_server_value
    } else if is("spring-sqli") {
        adds_only_placeholders
    } else if is("httpservlet-path-traversal") || is("tainted-file-path") {
        keeps_the_folder
    } else {
        return None;
    };
    in_method(src, f, line, look)?
}

/// `java.util.Random` used for non-security values (picking a map/list element, formatting
/// a random number in range) when the enclosing method touches no security-sensitive value
/// or HTTP session/cookie/response.
fn plain_random_method(method: &Method<'_>, _line: u64) -> Option<&'static str> {
    const SECURITY_RANDOM_TERMS: &[&str] = &[
        "salt",
        "token",
        "secret",
        "password",
        "passwd",
        "nonce",
        "otp",
        "session",
        "csrf",
        "auth",
        "pin",
        "cipher",
        "crypt",
        "cookie",
        "rememberme",
        "apikey",
        "api_key",
        "secretkey",
        "privatekey",
        "signingkey",
        "sessionkey",
        "authkey",
        "aeskey",
        "hmackey",
        "encryptkey",
        "masterkey",
        "accesskey",
        "keygen",
        "generatekey",
        "captcha",
        "invite",
        "reset",
        "verify",
        "challenge",
        "signature",
        "hmac",
        "credential",
        "bearer",
        "jwt",
        "httpservlet",
        "addcookie",
        "getsession",
        "setheader",
    ];
    let text = method.text(method.node).to_ascii_lowercase();
    (!SECURITY_RANDOM_TERMS.iter().any(|kw| text.contains(kw))).then_some(PLAIN_RANDOM)
}

/// `checkServerTrusted` does nothing, so every certificate passes.
fn accepts_every_server(method: &Method<'_>, _line: u64) -> bool {
    let Some(body) = method.node.child_by_field_name("body") else {
        return false;
    };
    let is_empty = body
        .named_children(&mut body.walk())
        .filter(|s| !s.kind().ends_with("comment"))
        .all(|s| method.text(s) == "return;");
    is_empty && method.field(method.node, "name") == "checkServerTrusted"
}

/// The name somebody logs in with is part of an LDAP filter, and nothing escapes it.
fn searches_for_a_raw_name(method: &Method<'_>, _line: u64) -> bool {
    const ESCAPES: &[&str] = &[
        "filterencode",
        "encodefilter",
        "encodeforldap",
        "escapeldap",
        "ldapescape",
        "escapefilter",
        "escapesearch",
    ];
    let file = method.source.to_ascii_lowercase();
    let text = method.text(method.node).to_ascii_lowercase();
    if ESCAPES.iter().any(|way| file.contains(way))
        || text.contains("escape")
        || text.contains("encode")
    {
        return false;
    }
    let is_login_name = |name: &str| {
        let lower = name.to_ascii_lowercase();
        ["user", "login", "account", "uid", "mail", "principal"]
            .iter()
            .any(|word| lower.contains(word))
            && method.parameter_type(name) == Some("String")
    };
    // The filter is the second argument. The library escapes what it fills in for `{0}`.
    let mut parts: Vec<Node<'_>> = method
        .all(&["method_invocation"])
        .into_iter()
        .filter(|call| method.field(*call, "name") == "search")
        .filter_map(|call| method.arguments(call).get(1).copied())
        .collect();
    let mut seen = Vec::new();
    while let Some(part) = parts.pop() {
        if part.kind() != "identifier" {
            parts.extend(part.named_children(&mut part.walk()));
            continue;
        }
        let name = method.text(part);
        if seen.contains(&name) {
            continue;
        }
        if is_login_name(name) {
            return true;
        }
        seen.push(name);
        let values = method
            .all(&["variable_declarator", "assignment_expression"])
            .into_iter()
            .filter(|v| method.field(*v, "name") == name || method.field(*v, "left") == name)
            .filter_map(|v| {
                v.child_by_field_name("value")
                    .or_else(|| v.child_by_field_name("right"))
            });
        parts.extend(values);
    }
    false
}

/// `clear` and `log` for `clearLog`.
fn words(name: &str) -> Vec<String> {
    let mut words: Vec<String> = Vec::new();
    for c in name.chars() {
        if c.is_ascii_uppercase() || words.is_empty() {
            words.push(String::new());
        }
        if let Some(word) = words.last_mut() {
            word.push(c.to_ascii_lowercase());
        }
    }
    words
}

/// A handler named after a change that also makes one: `jobService.remove(id)`.
fn changes_data(method: &Method<'_>, _line: u64) -> bool {
    let name = words(method.field(method.node, "name"));
    let has = |list: &[&str]| name.iter().any(|word| list.contains(&word.as_str()));
    // A page of another site cannot set a header of its own.
    if !has(CHANGES) || has(SHOWS) || method.text(method.node).contains("@RequestHeader") {
        return false;
    }
    method.all(&["method_invocation"]).into_iter().any(|call| {
        let object = method.field(call, "object").to_ascii_lowercase();
        let does = words(method.field(call, "name"));
        STORES.iter().any(|store| object.ends_with(store))
            && does
                .first()
                .is_some_and(|verb| CHANGES.contains(&verb.as_str()))
    })
}

impl Sources<'_> {
    fn has_open_cookie_login(&mut self) -> bool {
        let root = self.root;
        *self
            .cookie_login
            .get_or_insert_with(|| has_open_cookie_login(root))
    }
}

/// The project logs users in with a cookie or a session, and no file of it has CSRF protection.
/// Spring Security has it unless it is turned off.
fn has_open_cookie_login(root: &Path) -> bool {
    const MAX_FILES: usize = 20_000;
    const MAX_BYTES: u64 = 1024 * 1024;
    let files = ignore::WalkBuilder::new(root)
        .build()
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "java"))
        .take(MAX_FILES);
    let mut logs_in = false;
    for entry in files {
        let path = entry.path().strip_prefix(root).unwrap_or(entry.path());
        let path = path.to_string_lossy().replace('\\', "/");
        if is_test_code(&path) || !entry.metadata().is_ok_and(|m| m.len() <= MAX_BYTES) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(entry.path()) else {
            continue;
        };
        let lower = text.to_ascii_lowercase();
        let is_protected = if lower.contains("csrf") {
            !lower.contains("disable")
        } else {
            ["SecurityFilterChain", "WebSecurityConfigurerAdapter"]
                .iter()
                .any(|class| text.contains(class))
        };
        if is_protected {
            return false;
        }
        logs_in |= lower.contains("login") && text.lines().any(sets_a_cookie);
    }
    logs_in
}

fn sets_a_cookie(code: &str) -> bool {
    let code = code.trim_start();
    !code.starts_with("//")
        && !code.starts_with('*')
        && [
            "new Cookie(",
            "ResponseCookie.from",
            "WithCookie(",
            ".formLogin(",
            "ession.setAttribute(",
            "ession().setAttribute(",
        ]
        .iter()
        .any(|way| code.contains(way))
}

fn carries_nothing(method: &Method<'_>, line: u64) -> Option<&'static str> {
    let made = method
        .on_line(&["object_creation_expression"], line)
        .into_iter()
        .find(|n| matches!(method.field(*n, "type"), "Socket" | "ServerSocket"))?;
    let to = method.field(made, "arguments");
    let is_local = [
        "\"127.0.0.1\"",
        "\"localhost\"",
        "\"::1\"",
        "getLoopbackAddress()",
    ]
    .iter()
    .any(|host| to.contains(host));
    if is_local {
        return Some(LOCAL_SOCKET);
    }
    let owner = made.parent()?;
    let probes = |object: Node<'_>| {
        object.parent().is_some_and(|call| {
            call.kind() == "method_invocation"
                && call.child_by_field_name("object") == Some(object)
                && PORT_CALLS.contains(&method.field(call, "name"))
        })
    };
    let only_probes = match owner.kind() {
        "variable_declarator" | "resource" => {
            let name = method.field(owner, "name");
            method
                .all(&["identifier"])
                .into_iter()
                .filter(|n| method.text(*n) == name)
                .all(|n| {
                    let is_declared = n.parent().is_some_and(|p| {
                        matches!(p.kind(), "variable_declarator" | "resource")
                            && p.child_by_field_name("name") == Some(n)
                    });
                    is_declared || probes(n)
                })
        }
        _ => probes(made),
    };
    only_probes.then_some(PORT_PROBE)
}

fn names_a_certificate(method: &Method<'_>, line: u64) -> Option<&'static str> {
    let made = method
        .on_line(&["method_invocation"], line)
        .into_iter()
        .find(|n| {
            method.field(*n, "name") == "getInstance"
                && method.field(*n, "object").ends_with("MessageDigest")
        })?;
    let digest = made
        .parent()
        .filter(|p| p.kind() == "method_invocation" && method.field(*p, "name") == "digest")?;
    let hashed = method.field(digest, "arguments").to_ascii_lowercase();
    let text = method.text(method.node);
    // A pinned certificate is compared, and there a weak hash matters.
    let is_compared = ["isEqual(", "equalsIgnoreCase(", "Arrays.equals("]
        .iter()
        .any(|c| text.contains(c));
    let text = text.to_ascii_lowercase();
    let is_name = ["thumbprint", "fingerprint", "alias"]
        .iter()
        .any(|w| text.contains(w));
    (hashed.contains("cert") && is_name && !is_compared).then_some(CERTIFICATE_NAME)
}

fn makes_a_strong_key(method: &Method<'_>, _line: u64) -> Option<&'static str> {
    let mut sizes = method
        .all(&["method_invocation"])
        .into_iter()
        .filter(|call| method.field(*call, "name") == "initialize")
        .map(|call| {
            let first = method.arguments(call).first().copied();
            first.and_then(|size| method.text(size).parse::<u32>().ok())
        })
        .peekable();
    sizes.peek()?;
    sizes
        .all(|size| size.is_some_and(|bits| bits >= 2048))
        .then_some(STRONG_KEY)
}

fn redirects_for_its_caller(method: &Method<'_>, _line: u64) -> Option<&'static str> {
    // The rule may name the line of an annotation or of the method itself.
    let mut targets = method
        .all(&["method_invocation"])
        .into_iter()
        .filter(|call| method.field(*call, "name") == "sendRedirect")
        .map(|call| method.arguments(call).first().copied())
        .peekable();
    targets.peek()?;
    let is_given = targets
        .all(|target| target.is_some_and(|url| method.parameter_type(method.text(url)).is_some()));
    (is_given && method.is_helper()).then_some(NO_DATA_FLOW)
}

/// The method itself reads nothing from the request.
fn stores_a_server_value(method: &Method<'_>, _line: u64) -> Option<&'static str> {
    let text = method.text(method.node);
    let reads = REQUEST_READS
        .iter()
        .chain(REQUEST_PARAMETERS)
        .chain(&["Parameter("])
        .any(|read| text.contains(read));
    (!reads).then_some(SESSION_VALUE)
}

fn limits_the_expression(method: &Method<'_>, _line: u64) -> Option<&'static str> {
    if !method.source.contains("SimpleEvaluationContext")
        || method.source.contains("StandardEvaluationContext")
        || method.source.contains("withInstanceMethods")
    {
        return None;
    }
    let mut runs = method
        .all(&["method_invocation"])
        .into_iter()
        .filter(|call| matches!(method.field(*call, "name"), "getValue" | "setValue"))
        .peekable();
    runs.peek()?;
    // Without a context of its own, an expression runs in one that allows everything.
    runs.all(|call| {
        method.arguments(call).first().is_some_and(|context| {
            context.kind() == "identifier"
                && method
                    .text(*context)
                    .to_ascii_lowercase()
                    .contains("context")
        })
    })
    .then_some(LIMITED_SPEL)
}

fn adds_only_placeholders(method: &Method<'_>, _line: u64) -> Option<&'static str> {
    let text = method.text(method.node);
    let builds_otherwise = [
        ".append(",
        "String.format(",
        ".formatted(",
        ".concat(",
        "+=",
    ]
    .iter()
    .any(|way| text.contains(way));
    if builds_otherwise {
        return None;
    }
    let is_list = |part: Node<'_>| {
        let name = method.text(part);
        let mut values = method
            .all(&["variable_declarator", "assignment_expression"])
            .into_iter()
            .filter_map(|v| match v.kind() {
                "variable_declarator" if method.field(v, "name") == name => {
                    Some(method.field(v, "value"))
                }
                "assignment_expression" if method.field(v, "left") == name => {
                    Some(method.field(v, "right"))
                }
                _ => None,
            })
            .peekable();
        part.kind() == "identifier" && values.peek().is_some() && values.all(is_placeholder_list)
    };
    let mut lists = 0;
    for sum in method.all(&["binary_expression"]) {
        if sum
            .parent()
            .is_some_and(|p| p.kind() == "binary_expression")
        {
            continue;
        }
        let query = method.text(sum).to_ascii_uppercase();
        let is_query = ["SELECT ", "INSERT ", "UPDATE ", "DELETE ", "WHERE "]
            .iter()
            .any(|word| query.contains(word));
        if !is_query {
            continue;
        }
        let mut parts = vec![sum];
        while let Some(part) = parts.pop() {
            match part.kind() {
                "binary_expression" => {
                    parts.extend(part.child_by_field_name("left"));
                    parts.extend(part.child_by_field_name("right"));
                }
                "string_literal" => {}
                _ if is_list(part) => lists += 1,
                _ => return None,
            }
        }
    }
    (lists > 0).then_some(PLACEHOLDER_LIST)
}

/// `ids.stream().map(id -> "?")`, `Collections.nCopies(n, "?")`, `"?,".repeat(n)`.
fn is_placeholder_list(value: &str) -> bool {
    let value: String = value.chars().filter(|c| !c.is_whitespace()).collect();
    value.contains("->\"?\")")
        || (value.contains("nCopies(") && value.contains(",\"?\")"))
        || value.starts_with("\"?\".repeat(")
        || value.starts_with("\"?,\".repeat(")
}

fn keeps_the_folder(method: &Method<'_>, line: u64) -> Option<&'static str> {
    let kinds = [
        "local_variable_declaration",
        "expression_statement",
        "return_statement",
        "resource",
    ];
    let checks: Vec<(Node<'_>, String)> = method
        .all(&["if_statement"])
        .into_iter()
        .filter_map(|check| Some((check, checked_file(method, check)?)))
        .collect();
    let is_check = |(check, _): &(Node<'_>, String)| check.start_position().row as u64 + 1 == line;
    if checks.iter().any(is_check) {
        return Some(CHECKED_PATH);
    }
    let on_line = method.on_line(&kinds, line);
    if on_line.is_empty() {
        return only_compares_a_name(method, line);
    }
    let smallest = |calls: &[&str]| {
        on_line
            .iter()
            .copied()
            .filter(|n| contains_code(method.text(*n), calls))
            .min_by_key(|n| n.byte_range().len())
    };
    let access = smallest(FILE_ACCESS);
    let Some(statement) = access.or_else(|| smallest(FILE_NAMING)) else {
        return Some(NAME_ONLY);
    };
    let inside = |n: &Node<'_>| {
        statement.start_byte() <= n.start_byte() && n.end_byte() <= statement.end_byte()
    };
    let names: Vec<&str> = method
        .all(&["identifier"])
        .into_iter()
        .filter(inside)
        .map(|n| method.text(n))
        .collect();
    let is_checked = checks.iter().any(|(check, file)| {
        // Building the path before the check is fine, opening it is not.
        let in_time = check.end_byte() <= statement.start_byte()
            || (access.is_none() && statement.end_byte() <= check.start_byte());
        in_time && names.contains(&file.as_str())
    });
    if is_checked {
        return Some(CHECKED_PATH);
    }
    let mut files = method
        .all(&["object_creation_expression"])
        .into_iter()
        .filter(inside)
        .filter(|made| method.field(*made, "type") == "File")
        .peekable();
    if files.peek().is_some() && files.all(|made| is_fixed_file(method, made)) {
        return Some(FIXED_FILE);
    }
    let mut opened = method
        .all(&["object_creation_expression"])
        .into_iter()
        .filter(inside)
        .flat_map(|made| method.arguments(made))
        .peekable();
    let is_given = opened.peek().is_some()
        && opened.all(|file| {
            matches!(
                method.parameter_type(method.text(file)),
                Some("File" | "Path")
            )
        });
    (is_given && method.is_helper()).then_some(NO_DATA_FLOW)
}

/// `if (isBlank(entity.getPath())) {`: the condition on this line names and opens no file.
fn only_compares_a_name(method: &Method<'_>, line: u64) -> Option<&'static str> {
    let row = (line as usize).checked_sub(1)?;
    let mut conditions = method
        .on_line(&["if_statement"], line)
        .into_iter()
        .filter_map(|check| check.child_by_field_name("condition"))
        .filter(|c| (c.start_position().row..=c.end_position().row).contains(&row))
        .map(|c| method.text(c))
        .peekable();
    conditions.peek()?;
    conditions
        .all(|c| !contains_code(c, FILE_ACCESS) && !contains_code(c, FILE_NAMING))
        .then_some(NAME_ONLY)
}

/// `new File(module.getPath(), "langs")` with a local variable `module` that is no text.
fn is_fixed_file<'t>(method: &Method<'t>, made: Node<'t>) -> bool {
    let args = method.arguments(made);
    let [folder, name] = args.as_slice() else {
        return false;
    };
    let owner = method.field(*folder, "object");
    let is_getter =
        method.field(*folder, "name").starts_with("get") && method.arguments(*folder).is_empty();
    let is_object = method
        .all(&["local_variable_declaration"])
        .into_iter()
        .filter(|v| !matches!(method.field(*v, "type"), "String" | "var"))
        .filter_map(|v| v.child_by_field_name("declarator"))
        .any(|v| method.field(v, "name") == owner);
    is_getter && is_object && name.kind() == "string_literal"
}

/// `text` uses one of `calls`. `McpFiles.x` is not `Files.x`, and `upload.getResource()` names no file.
fn contains_code(text: &str, calls: &[&str]) -> bool {
    calls.iter().any(|call| {
        text.match_indices(call).any(|(at, _)| {
            let is_whole = call.starts_with('.')
                || !text[..at].ends_with(|c: char| c.is_alphanumeric() || c == '_');
            is_whole && !(*call == ".getResource(" && text[at + call.len()..].starts_with(')'))
        })
    })
}

/// `file` in `if (!file.toPath().normalize().startsWith(folder)) { return; }`. Text needs a
/// separator behind the folder: `/data-old` starts with `/data`.
fn checked_file(method: &Method<'_>, check: Node<'_>) -> Option<String> {
    let then = method.field(check, "consequence");
    if !then.contains("return") && !then.contains("throw ") {
        return None;
    }
    let condition: String = method
        .field(check, "condition")
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();
    // `&&` lets some paths through.
    if condition.contains("&&") {
        return None;
    }
    let (path, folder) = condition.strip_prefix("(!")?.split_once(".startsWith(")?;
    let (file, path) = path.trim_start_matches('(').split_once('.')?;
    // `File file = new File(folder, name).getCanonicalFile();` compared as a path.
    if path == "toPath()" && is_made_canonical(method, file) {
        return Some(file.to_owned());
    }
    let is_text = ["getCanonicalPath()", "getAbsolutePath()", "toString()"]
        .iter()
        .any(|call| path.ends_with(call));
    let is_resolved = [
        "normalize()",
        "getCanonicalPath()",
        "getCanonicalFile()",
        "toRealPath(",
    ]
    .iter()
    .any(|call| path.contains(call));
    let is_folder = !is_text || folder.contains("separator") || folder.contains("\"/\"");
    (is_resolved && is_folder).then(|| file.to_owned())
}

/// The file `name` was resolved where it was declared, and never got another value.
fn is_made_canonical(method: &Method<'_>, name: &str) -> bool {
    let is_set = method
        .all(&["assignment_expression"])
        .into_iter()
        .any(|a| method.field(a, "left") == name);
    !is_set
        && method
            .all(&["variable_declarator"])
            .into_iter()
            .filter(|v| method.field(*v, "name") == name)
            .any(|v| method.field(v, "value").ends_with(".getCanonicalFile()"))
}

#[cfg(test)]
mod tests {
    use super::super::Sources;
    use super::{is_weakness, note};
    use crate::{Check, Finding, Severity};

    fn finding(rule: &str, line: u64) -> Finding {
        Finding {
            fingerprint: format!("{rule}{line}"),
            engine: "opengrep".into(),
            check: Check::Sast,
            severity: Severity::Medium,
            root: String::new(),
            path: "A.java".into(),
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

    /// Lines marked `//-` get a note, lines marked `//+` stay findings.
    fn check(rule: &str, source: &str) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("A.java"), source).unwrap();
        let mut src = Sources::new(dir.path());
        let mut seen = 0;
        for (at, code) in source.lines().enumerate() {
            let is_note = code.contains("//-");
            if !is_note && !code.contains("//+") {
                continue;
            }
            seen += 1;
            let line = at as u64 + 1;
            let found = note(&mut src, &finding(rule, line), line);
            assert_eq!(found.is_some(), is_note, "line {line}: {code} {found:?}");
        }
        assert!(seen > 0);
    }

    /// Lines marked `//+` are shown although their rule only gives notes, lines marked `//-` are not.
    /// `login` is another file of the project.
    fn check_shown(rule: &str, login: &str, source: &str) {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("A.java"), source).unwrap();
        std::fs::write(dir.path().join("Login.java"), login).unwrap();
        let mut src = Sources::new(dir.path());
        let mut seen = 0;
        for (at, code) in source.lines().enumerate() {
            let is_shown = code.contains("//+");
            if !is_shown && !code.contains("//-") {
                continue;
            }
            seen += 1;
            let line = at as u64 + 1;
            let found = is_weakness(&mut src, &finding(rule, line), line);
            assert_eq!(found, is_shown, "line {line}: {code}");
        }
        assert!(seen > 0);
    }

    #[test]
    fn an_empty_certificate_check_is_shown_once() {
        check_shown(
            "java.lang.security.audit.crypto.ssl.insecure-trust-manager.insecure-trust-manager",
            "",
            r#"
class A implements X509TrustManager {
  public X509Certificate[] getAcceptedIssuers() { return null; } //-
  @Override //-
  public void checkClientTrusted(X509Certificate[] c, String a) { }
  @Override //+
  public void checkServerTrusted(X509Certificate[] c, String a) {
    // trust everybody
  }
}
class B implements X509TrustManager {
  @Override //-
  public void checkServerTrusted(X509Certificate[] c, String a) throws CertificateException {
    real.checkServerTrusted(c, a);
  }
}
"#,
        );
    }

    #[test]
    fn a_login_name_in_a_filter_is_shown() {
        let rule = "java.lang.security.audit.ldap-injection.ldap-injection";
        check_shown(
            rule,
            "",
            r#"
class A {
  private String find(final String userName, LdapContext ctx) throws NamingException { //+
    return ctx.search(base, dnFilter.replace(TOKEN, userName), SCOPE).next().getName();
  }
  private String built(String login, LdapContext ctx) throws NamingException { //+
    String filter = "(uid=" + login + ")";
    return ctx.search(base, filter, SCOPE).next().getName();
  }
  private String bound(String userName, LdapContext ctx) throws NamingException { //-
    return ctx.search(base, "(uid={0})", new Object[] {userName}, SCOPE).next().getName();
  }
  private String escaped(String userName, LdapContext ctx) throws NamingException { //-
    return ctx.search(base, "(uid=" + escape(userName) + ")", SCOPE).next().getName();
  }
  private String group(String filter, LdapContext ctx) throws NamingException { //-
    return ctx.search(base, filter, SCOPE).next().getName();
  }
}
"#,
        );
    }

    #[test]
    fn a_change_by_a_plain_link_is_shown_when_a_cookie_logs_in() {
        let rule = "java.spring.security.unrestricted-request-mapping.unrestricted-request-mapping";
        let source = r#"
class A {
  @RequestMapping("/delete") //+
  public Result delete(int id) { return jobService.remove(id); }
  @RequestMapping("/clearLog") //+
  public Result clearLog(int id) { logMapper.clearLog(id); return OK; }
  @RequestMapping("/pageList") //-
  public Result pageList(int id) { return jobMapper.pageList(id); }
  @RequestMapping("/updatePage") //-
  public String updatePage(int id) { visitService.save(id); return "job/update"; }
  @RequestMapping("/add") //-
  public String add(Model model) { model.addAttribute("a", 1); return "job/add"; }
  @RequestMapping("/stop") //-
  public Result stop(@RequestHeader("X-Token") String t, int id) { return jobService.stop(id); }
}
"#;
        let safe = source.replace("//+", "//-");
        let cookie = "class Login { void login() { res.addCookie(new Cookie(\"s\", id)); } }";
        check_shown(rule, cookie, source);
        check_shown(
            rule,
            "class Login { void login() { return token; } }",
            &safe,
        );
        let filter = format!("{cookie}\nclass C {{ SecurityFilterChain chain() {{ return x; }} }}");
        check_shown(rule, &filter, &safe);
        let off = filter.replace("return x;", "return http.csrf().disable();");
        check_shown(rule, &off, source);
    }

    #[test]
    fn only_an_old_tls_version_is_weak() {
        check(
            "java.lang.security.audit.weak-ssl-context.weak-ssl-context",
            r#"
class A {
  SSLContext a = SSLContext.getInstance("TLS"); //-
  SSLContext b = SSLContext.getInstance("SSL"); //-
  SSLContext c = SSLContext.getInstance("TLSv1"); //+
  SSLContext d = SSLContext.getInstance("SSLv3"); //+
}
"#,
        );
    }

    #[test]
    fn a_socket_to_this_machine_is_not_on_the_network() {
        check(
            "java.lang.security.audit.crypto.unencrypted-socket.unencrypted-socket",
            r#"
class A {
  void a(int port) throws IOException {
    Socket s = new Socket(InetAddress.getByName("127.0.0.1"), port); //-
    s.getOutputStream().write(1);
  }
  void b(int port) throws IOException {
    ServerSocket s = new ServerSocket(port, 1, InetAddress.getLoopbackAddress()); //-
    serve(s.accept());
  }
  void c(int port) throws IOException {
    ServerSocket s = new ServerSocket(port); //+
    serve(s.accept());
  }
}
"#,
        );
    }

    #[test]
    fn test_code_is_a_note() {
        let dir = tempfile::tempdir().unwrap();
        let mut src = Sources::new(dir.path());
        let mut found = finding("otto.verifier.java.hardcoded-key", 1);
        assert_eq!(note(&mut src, &found, 1), None);
        found.path = "app/src/test/java/a/ATest.java".into();
        assert!(note(&mut src, &found, 1).is_some());
        found.path = "app/src/latest/java/a/A.java".into();
        assert_eq!(note(&mut src, &found, 1), None);
    }

    #[test]
    fn a_socket_that_only_probes_a_port_sends_nothing() {
        check(
            "java.lang.security.audit.crypto.unencrypted-socket.unencrypted-socket",
            r#"
class A {
  static boolean listens(int port) {
    try (var socket = new Socket()) { //-
      socket.connect(new InetSocketAddress(LOCAL, port), 100);
      return true;
    } catch (IOException e) { return false; }
  }
  static int free() throws IOException {
    try (ServerSocket socket = new ServerSocket(0)) { //-
      return socket.getLocalPort();
    }
  }
  static void send(String host, byte[] data) throws IOException {
    try (Socket socket = new Socket(host, 80)) { //+
      socket.getOutputStream().write(data);
    }
  }
  static void hand(String host) throws IOException {
    Socket socket = new Socket(host, 80); //+
    serve(socket);
  }
  static Socket open(String host) throws IOException {
    return new Socket(host, 80); //+
  }
}
"#,
        );
    }

    #[test]
    fn a_hash_that_names_a_certificate_is_no_secret() {
        check(
            "java.lang.security.audit.crypto.use-of-sha1.use-of-sha1",
            r#"
class A {
  byte[] a(X509Certificate cert) throws Exception {
    byte[] thumbprint = MessageDigest.getInstance("SHA-1").digest(cert.getEncoded()); //-
    return lookup(thumbprint);
  }
  boolean b(X509Certificate cert, byte[] pin) throws Exception {
    byte[] thumbprint = MessageDigest.getInstance("SHA-1").digest(cert.getEncoded()); //+
    return MessageDigest.isEqual(thumbprint, pin);
  }
  byte[] c(String password) throws Exception {
    return MessageDigest.getInstance("SHA-1").digest(password.getBytes()); //+
  }
}
"#,
        );
    }

    #[test]
    fn a_long_rsa_key_is_not_weak() {
        check(
            "java.lang.security.audit.crypto.weak-rsa.use-of-weak-rsa-key",
            r#"
class A {
  KeyPair a() throws Exception {
    KeyPairGenerator g = KeyPairGenerator.getInstance("RSA"); //-
    g.initialize(2048);
    return g.generateKeyPair();
  }
  KeyPair b() throws Exception {
    KeyPairGenerator g = KeyPairGenerator.getInstance("RSA"); //+
    g.initialize(1024);
    return g.generateKeyPair();
  }
  KeyPair c(int bits) throws Exception {
    KeyPairGenerator g = KeyPairGenerator.getInstance("RSA"); //+
    g.initialize(bits);
    return g.generateKeyPair();
  }
}
"#,
        );
    }

    #[test]
    fn a_redirect_helper_reads_no_request() {
        check(
            "java.lang.security.audit.unvalidated-redirect.unvalidated-redirect",
            r#"
class A {
  static void a(HttpServletResponse res, String url) throws IOException {
    res.sendRedirect(url); //-
  }
  @Deprecated //-
  static void old(HttpServletResponse res, String url) throws IOException { //-
    res.sendRedirect(url);
  }
  @GetMapping("/go")
  void b(HttpServletResponse res, String url) throws IOException {
    res.sendRedirect(url); //+
  }
  void c(HttpServletRequest req, HttpServletResponse res) throws IOException {
    String url = req.getParameter("u");
    res.sendRedirect(url); //+
  }
}
"#,
        );
    }

    #[test]
    fn a_limited_context_runs_no_code() {
        let class = |context: &str, run: &str, mark: &str| {
            check(
                "java.spring.security.audit.spel-injection.spel-injection",
                &format!(
                    r#"
class A {{
  private final EvaluationContext context = {context};
  Object a(String text) {{
    Expression e = parser.parseExpression(text); //{mark}
    return e.getValue({run});
  }}
}}
"#
                ),
            );
        };
        let simple = "SimpleEvaluationContext.forReadOnlyDataBinding().build()";
        class(simple, "context, Boolean.class", "-");
        class(simple, "", "+");
        class("new StandardEvaluationContext()", "context", "+");
    }

    #[test]
    fn a_list_of_placeholders_is_no_input() {
        check(
            "java.spring.security.audit.spring-sqli.spring-sqli",
            r#"
class A {
  void a(List<String> ids) {
    String marks = ids.stream().map(id -> "?").collect(Collectors.joining(","));
    String sql = "SELECT a FROM t WHERE id IN (" + marks + ")";
    jdbc.query(sql, ids.toArray()); //-
  }
  void b(List<String> ids, String table) {
    String marks = String.join(",", Collections.nCopies(ids.size(), "?"));
    String sql = "SELECT a FROM " + table + " WHERE id IN (" + marks + ")";
    jdbc.query(sql, ids.toArray()); //+
  }
  void c(List<String> ids) {
    String marks = ids.stream().map(id -> id).collect(Collectors.joining(","));
    String sql = "SELECT a FROM t WHERE id IN (" + marks + ")";
    jdbc.query(sql, ids.toArray()); //+
  }
}
"#,
        );
    }

    #[test]
    fn a_path_checked_before_it_is_opened_stays_in_the_folder() {
        check(
            "java.lang.security.httpservlet-path-traversal.httpservlet-path-traversal",
            r#"
class A {
  void a(HttpServletRequest req, File dir) throws IOException {
    String name = req.getParameter("f"); //-
    File file = new File(dir, name); //-
    if (!file.toPath().normalize().startsWith(dir.toPath().normalize())) { throw new IOException("x"); } //-
    try (var in = new FileInputStream(file)) { read(in); } //-
  }
  void b(HttpServletRequest req, File dir) throws IOException {
    File file = new File(dir, req.getParameter("f")); //-
    var in = new FileInputStream(file); //+
    if (!file.toPath().normalize().startsWith(dir.toPath().normalize())) { throw new IOException("x"); }
  }
  void c(HttpServletRequest req, File dir) throws IOException {
    File file = new File(dir, req.getParameter("f")); //+
    if (!file.getCanonicalPath().startsWith(dir.getCanonicalPath())) { throw new IOException("x"); }
    var in = new FileInputStream(file); //+
  }
  void d(HttpServletRequest req, File dir) throws IOException {
    File file = new File(dir, req.getParameter("f")); //+
    if (!file.toPath().normalize().startsWith(dir.toPath().normalize())) { log("x"); }
    var in = new FileInputStream(file); //+
  }
  private void e(File file) throws IOException {
    var in = new FileInputStream(file); //-
  }
  void g(HttpServletRequest req) throws IOException {
    Module module = modules.find(req.getParameter("m"));
    String folder = req.getParameter("f"); //-
    File langs = new File(module.getPath(), "langs"); //-
    File other = new File(folder.trim(), "langs"); //+
  }
  private void f(String file) throws IOException {
    var in = new FileInputStream(file); //+
  }
}
"#,
        );
    }

    #[test]
    fn line_breaks_in_headers_and_session_values_are_notes() {
        let source = "class A {\n  void a() { res.setHeader(\"A\", t); } //-\n}\n";
        check("otto.verifier.java.http-response-splitting", source);
        let rule = "tainted-session-from-http-request.tainted-session-from-http-request";
        check(rule, source);
        check("otto.verifier.java.xss", &source.replace("//-", "//+"));
    }

    #[test]
    fn every_test_source_set_is_test_code() {
        let dir = tempfile::tempdir().unwrap();
        let mut src = Sources::new(dir.path());
        let mut noted = |path: &str| {
            let mut found = finding("otto.verifier.java.hardcoded-key", 1);
            found.path = path.into();
            note(&mut src, &found, 1).is_some()
        };
        assert!(noted("server/src/test-integration/java/a/A.java"));
        assert!(noted("src/androidTest/java/a/A.java"));
        assert!(noted("src/it/java/a/A.java"));
        assert!(!noted("server/src/main/java/test/A.java"));
        assert!(!noted("src/contest/java/a/A.java"));
    }

    #[test]
    fn a_client_that_names_no_version_uses_a_new_one() {
        let rule = "java.lang.security.audit.crypto.ssl.disallow-old-tls-versions1";
        check(
            rule,
            "class A {\n  Object f = new SSLConnectionSocketFactory(ctx, names); //-\n}\n",
        );
        check(
            rule,
            r#"
class A {
  String[] old = {"TLSv1", "TLSv1.2"};
  Object f = new SSLConnectionSocketFactory(ctx, old, null, names); //+
}
"#,
        );
    }

    #[test]
    fn a_session_value_the_server_made_is_a_note() {
        check(
            "otto.verifier.java.trust-boundary-session",
            r#"
class A {
  static void keep(HttpServletRequest request, String id, Map<String, String> context) {
    request.getSession().setAttribute("plugin:" + id, context); //-
  }
  void a(HttpServletRequest request) {
    String role = request.getParameter("role");
    request.getSession().setAttribute("role", role); //+
  }
  void b(@RequestParam String role, HttpSession session) {
    session.setAttribute("role", role); //+
  }
}
"#,
        );
    }

    #[test]
    fn a_condition_on_a_name_opens_no_file() {
        check(
            "java.spring.security.injection.tainted-file-path.tainted-file-path",
            r#"
class A {
  Result a(@RequestBody Rule rule) {
    if (isBlank(rule.getResource())) { //-
      return fail("no name");
    }
    if (new File(rule.getResource()).exists()) { //+
      return fail("exists");
    }
    return done();
  }
}
"#,
        );
    }

    #[test]
    fn a_resolved_path_in_a_check_is_known() {
        check(
            "java.lang.security.httpservlet-path-traversal.httpservlet-path-traversal",
            r#"
class A {
  void a(HttpServletRequest req, File dir) throws IOException {
    File file = new File(dir, req.getParameter("f")).getCanonicalFile(); //-
    if (!file.toPath().startsWith(dir.toPath())) { throw new IOException("x"); }
    var in = new FileInputStream(file); //-
  }
  void b(HttpServletRequest req, File dir) throws IOException {
    File file = new File(dir, req.getParameter("f")); //+
    if (!file.toPath().startsWith(dir.toPath())) { throw new IOException("x"); }
    var in = new FileInputStream(file); //+
  }
  void c(HttpServletRequest req, Path dir) throws IOException {
    Path file = dir.resolve(req.getPathInfo()); //-
    if (!(file.normalize().startsWith(dir))) { return; }
    var in = new FileInputStream(file.normalize().toFile()); //-
  }
}
"#,
        );
    }

    #[test]
    fn non_security_java_random_is_a_note_while_token_random_stays_active() {
        check(
            "java.lang.security.audit.crypto.weak-random.weak-random",
            r#"
class A {
  String returnRandomStringKey(HashMap<String, String> map) {
    List<String> keys = new ArrayList<>(map.keySet());
    return keys.get(new Random().nextInt(keys.size())); //-
  }
  double generateDecimalNumber(double min, double max) {
    double rand = new Random().nextDouble(); //-
    return min + rand * (max - min);
  }
  int issueToken() {
    int token = new Random().nextInt(); //+
    return token;
  }
  void doPost(HttpServletRequest req, HttpServletResponse resp) {
    int n = new Random().nextInt(); //+
    resp.addCookie(new Cookie("rememberMe", String.valueOf(n)));
  }
}
"#,
        );
    }
}
