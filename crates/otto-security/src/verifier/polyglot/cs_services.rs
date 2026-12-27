//! C#: input given to a service whose type says what it does, and secrets made with `Random`.
//!
//! The body of the service is in another file. Its type and the name of the value decide: an API
//! client that gets a server address from the request connects to it, and a file system service
//! that gets a path opens it.

use super::cs_log::{is_api_client_type, is_test_code, last_name};
use super::*;

/// Names of a setting that holds the address of a server.
const SERVER_NAMES: &[&str] = &[
    "fulluri",
    "fullurl",
    "baseuri",
    "baseurl",
    "baseaddress",
    "host",
    "hostname",
    "server",
    "serveruri",
    "serverurl",
    "serveraddress",
    "serverhostname",
    "endpoint",
    "endpointurl",
    "apiurl",
    "apiuri",
    "apibaseurl",
];

/// Calls that take the next value of a `Random`.
const RANDOM_CALLS: &[&str] = &["Next", "NextInt64", "NextBytes", "NextDouble", "GetItems"];

/// Whether the file can hold a finding of this module.
pub(super) fn mentions(source: &str) -> bool {
    let has = |words: &[&str]| words.iter().any(|w| source.contains(w));
    has(&["Random"])
        || (has(&["Controller", "PageModel", "[From"])
            && has(&["Api ", "ApiClient ", "RestClient "]))
        || (has(&["Controller"]) && has(&["IFileSystem ", "IDiskProvider "]))
}

/// Whether a function makes a call this module looks at.
pub(super) fn mentions_call(text: &str) -> bool {
    text.contains(".Next")
        || text.contains(".GetItems(")
        || (["[Http", "[From", "[Route", "public "]
            .iter()
            .any(|w| text.contains(w))
            && ["Api", "api", "Client", "client", "ileSystem", "iskProvider"]
                .iter()
                .any(|w| text.contains(w)))
}

/// The words of `GenerateSharingCode` or `reset_token`, in lower case.
fn words(name: &str) -> Vec<String> {
    let mut words = vec![String::new()];
    let mut before = ' ';
    for c in name.chars() {
        let starts = c.is_uppercase() && !before.is_uppercase();
        if (starts || !c.is_alphanumeric()) && words.last().is_some_and(|w| !w.is_empty()) {
            words.push(String::new());
        }
        if let Some(word) = words.last_mut().filter(|_| c.is_alphanumeric()) {
            word.extend(c.to_lowercase());
        }
        before = c;
    }
    words.retain(|w| !w.is_empty());
    words
}

/// `GenerateSharingCode`, `resetToken`, `otp`: who guesses the value gets in.
fn names_a_secret(name: &str) -> bool {
    let words = words(name);
    let has = |list: &[&str]| words.iter().any(|w| list.contains(&w.as_str()));
    // `tokenCount`, `TokenLifetime`, `cancellationToken`
    let about = has(&[
        "count",
        "index",
        "length",
        "type",
        "delay",
        "lifetime",
        "expiry",
        "expiration",
        "cancellation",
        "test",
        "fake",
        "dummy",
    ]);
    let secret = has(&[
        "token", "password", "passwd", "passcode", "secret", "otp", "salt", "apikey", "nonce",
        "csrf", "session", "crypto", "cipher", "hmac", "iv",
    ]);
    let code = has(&["code", "key", "pin"])
        && has(&[
            "share",
            "sharing",
            "invite",
            "invitation",
            "verify",
            "verification",
            "confirm",
            "confirmation",
            "reset",
            "access",
            "auth",
            "login",
            "security",
            "recovery",
            "activation",
            "api",
            "encryption",
        ]);
    !about && (secret || code)
}

impl<'a> PolyEvaluator<'a> {
    /// Checks one call. `args` are its evaluated arguments.
    pub(super) fn check_cs_service(
        &mut self,
        call: Node<'a>,
        object: Node<'a>,
        name: &str,
        args: &[AbstractValue],
    ) {
        // Checked or cleaned input, and the answer of another service, are left alone.
        if !args.contains(&AbstractValue::Tainted) {
            return;
        }
        let ty = self.cs_declared_type(last_name(self.text(object)));
        if is_api_client_type(&ty) {
            self.check_cs_posted_address(call, args);
        } else if matches!(ty.as_str(), "IFileSystem" | "IDiskProvider") {
            let first = args.first() == Some(&AbstractValue::Tainted);
            let touches = [
                "Read", "Write", "Open", "Delete", "Create", "Copy", "Move", "GetFile", "GetDir",
            ]
            .iter()
            .any(|w| name.starts_with(w));
            if first && touches && !name.contains("Name") {
                self.cs_report(
                    self.line_of(call),
                    "CWE-22",
                    "otto.verifier.csharp.path-traversal",
                    "A path from the request is given to a file system service unchecked.",
                );
            }
        }
    }

    /// `_api.GetProfiles(settings.ApiKey, settings.BaseUrl)` with `settings` from the request
    fn check_cs_posted_address(&mut self, call: Node<'a>, args: &[AbstractValue]) {
        let Some(list) = call.child_by_field_name("arguments") else {
            return;
        };
        let posted = list
            .named_children(&mut list.walk())
            .filter(|n| n.kind() == "argument")
            .zip(args)
            .any(|(arg, value)| {
                let last = arg.named_child_count().saturating_sub(1) as u32;
                let text = arg.named_child(last).map_or("", |n| self.text(n));
                let field = last_name(text).to_ascii_lowercase();
                *value == AbstractValue::Tainted
                    && text
                        .split(['.', '?', '!'])
                        .all(|p| p.is_empty() || is_plain_ident(p))
                    && text.contains('.')
                    && SERVER_NAMES.contains(&field.as_str())
            });
        if posted {
            self.cs_report(
                self.line_of(call),
                "CWE-918",
                "otto.verifier.csharp.ssrf",
                "The request chooses the server an API client connects to.",
            );
        }
    }

    /// `var token = new Random().Next()`, or any use inside `GenerateInviteCode()`
    pub(super) fn check_cs_randoms(&mut self, method: Node<'a>) {
        if method.kind() != "method_declaration"
            || !(self.fn_text.contains(".Next") || self.fn_text.contains(".GetItems("))
            || is_test_code(self.source)
        {
            return;
        }
        let mut stack = vec![method];
        while let Some(node) = stack.pop() {
            stack.extend(node.named_children(&mut node.walk()));
            if node.kind() != "invocation_expression" {
                continue;
            }
            let callee = node
                .child_by_field_name("function")
                .map_or("", |n| self.text(n));
            let Some((owner, name)) = callee.rsplit_once('.') else {
                continue;
            };
            let name = name.split('<').next().unwrap_or(name);
            if !RANDOM_CALLS.contains(&name)
                || !self.is_cs_random(owner.trim())
                || !self.cs_makes_a_secret(node, method)
            {
                continue;
            }
            // The generator is the weak part, so point at the line that makes it.
            let made = self.fn_text.find("new Random(").map(|at| {
                let above = self.fn_text[..at].matches('\n').count() as u64;
                self.line_of(method) + above
            });
            self.cs_report(
                made.unwrap_or_else(|| self.line_of(node)),
                "CWE-338",
                "otto.verifier.csharp.weak-random",
                "A secret value is made with System.Random, whose output can be guessed; use RandomNumberGenerator.",
            );
        }
    }

    /// `new Random()`, `Random.Shared`, or a variable or field that holds a `Random`
    fn is_cs_random(&self, owner: &str) -> bool {
        let name = last_name(owner);
        owner.starts_with("new Random(")
            || owner.starts_with("new System.Random(")
            || matches!(owner, "Random.Shared" | "System.Random.Shared")
            || self.fn_text.contains(&format!("var {name} = new Random("))
            || self.cs_declared_type(name) == "Random"
    }

    /// Whether the name of the method, or of the variable or field that gets the value of `call`,
    /// is that of a secret.
    fn cs_makes_a_secret(&self, call: Node<'a>, method: Node<'a>) -> bool {
        let mut at = Some(call);
        while let Some(node) = at {
            let target = match node.kind() {
                "variable_declarator" => node
                    .child_by_field_name("name")
                    .or_else(|| node.named_child(0)),
                "assignment_expression" => node.child_by_field_name("left"),
                "method_declaration" | "local_function_statement" => {
                    node.child_by_field_name("name")
                }
                _ => None,
            };
            if target.is_some_and(|n| names_a_secret(last_name(self.text(n)))) {
                return true;
            }
            at = node.parent().filter(|_| node.id() != method.id());
        }
        // Using System.Random inside a method that directly hashes or derives cryptographic material.
        [
            "ComputeHash(",
            "HashData(",
            "Rfc2898",
            "DeriveBytes",
            "CreateEncryptor(",
        ]
        .iter()
        .any(|c| self.fn_text.contains(c))
    }
}
