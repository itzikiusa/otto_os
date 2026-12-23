//! Weaknesses of a Go server that no single input shows: a server that waits forever for slow
//! clients, a password or secret compared letter by letter, a password kept as an MD5 or SHA-1
//! hash, an account that every installation starts with, and a certificate nobody checks.

use super::super::polyglot::{is_function_node, PolyEvaluator};
use super::super::polyglot_detectors::is_plain_ident;
use super::super::url_safety::is_validator_name;
use super::{is_password_text, is_text_literal, names_password, words_of};
use tree_sitter::Node;

const SERVER: &str = "http.Server{";
const LIMITS: [&str; 2] = ["ReadHeaderTimeout", "ReadTimeout"];

/// `IsSameSite`, `isCurrentSiteURL`: the name of a check for addresses of this site.
pub(super) fn names_own_site(method: &str) -> bool {
    let words = words_of(method);
    let has = |known: &[&str]| words.iter().any(|word| known.contains(&word.as_str()));
    words
        .first()
        .is_some_and(|word| matches!(word.as_str(), "is" | "has"))
        && has(&["same", "current", "own", "local", "internal", "relative"])
        && has(&[
            "site", "origin", "host", "url", "path", "redirect", "domain",
        ])
        && !has(&["not", "non"])
}

/// `redirectTarget`, `getReturnUrl`: a function that makes or checks an address.
pub(super) fn names_address(method: &str) -> bool {
    let known = [
        "url", "uri", "redirect", "return", "target", "callback", "link", "next",
    ];
    words_of(method)
        .iter()
        .any(|word| known.contains(&word.as_str()))
}

/// `IsValidReturnURL(to, host)`, `isTargetAllowed(app, to)`.
pub(super) fn names_address_check(method: &str) -> bool {
    is_validator_name(method) && names_address(method)
}

/// `return sites.CheckLogin(site, target) == nil`: the function passes the question on.
pub(super) fn asks_another_check(function: &str) -> bool {
    let body = function.split_once('\n').map_or("", |(_, body)| body);
    body.match_indices('(').any(|(at, _)| {
        let before = &body[..at];
        let is_name = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.');
        let callee = &before[before.trim_end_matches(is_name).len()..];
        callee.split_once('.').is_some_and(|(owner, method)| {
            let words = words_of(method);
            let asks = ["check", "valid", "validate", "verify", "allowed"];
            owner != "strings" && words.iter().any(|word| asks.contains(&word.as_str()))
        })
    })
}

/// `if !slices.Contains(hosts, u.Host) { return "", false }`. Whether there is a host at all says
/// nothing.
pub(super) fn compares_host(function: &str) -> bool {
    function.lines().any(|line| {
        let line = line.trim_start();
        let rest = line
            .replace(".Host == \"\"", "")
            .replace(".Host != \"\"", "");
        let decides = line.starts_with("if ") || line.starts_with("return ");
        decides && (rest.contains(".Host") || rest.contains("\"//\""))
    })
}

/// `GetByUUID`, `FindUserById`: the argument only finds something that was stored before.
pub(super) fn finds_record(method: &str) -> bool {
    let verbs = ["Get", "Find", "Load", "Lookup", "Fetch"];
    verbs.iter().any(|verb| method.starts_with(verb))
        && method
            .match_indices("By")
            .any(|(at, by)| method[at + by.len()..].starts_with(|c: char| c.is_ascii_uppercase()))
}

/// The value is `password`, or a call that turns only a password into something.
fn given_password(expr: &str) -> bool {
    let inner = expr
        .strip_suffix(')')
        .and_then(|call| call.split_once('('))
        .filter(|(callee, _)| callee.split('.').all(is_plain_ident))
        .map_or(expr, |(_, inner)| inner);
    let words = words_of(inner);
    let other = ["old", "new", "confirm", "retype", "repeat", "again"];
    is_plain_ident(inner)
        && (inner == "pass" || names_password(inner))
        && !words.iter().any(|word| other.contains(&word.as_str()))
}

/// The last name of `key.AccessSecret`, `c.GetAPIKey()` or `token` when it holds a secret that a
/// client has to know. Tokens that only mark a piece of work are none.
fn secret_name(expr: &str) -> Option<&str> {
    let path = expr.strip_suffix("()").unwrap_or(expr);
    if !path.split('.').all(is_plain_ident) {
        return None;
    }
    let last = path.rsplit('.').next()?;
    // `APIKey` is one word.
    let words = words_of(last);
    let (end, before) = words.split_last()?;
    let is_secret = match end.as_str() {
        "secret" | "token" | "signature" | "hmac" | "apikey" => true,
        "key" => before
            .last()
            .is_some_and(|word| matches!(word.as_str(), "api" | "access" | "secret" | "getapi")),
        _ => false,
    };
    let is_other = before.iter().any(|word| {
        matches!(
            word.as_str(),
            "old"
                | "new"
                | "previous"
                | "prev"
                | "last"
                | "current"
                | "cached"
                | "expected"
                | "other"
                | "next"
                | "page"
                | "continue"
                | "masked"
                | "redacted"
                | "empty"
                | "refresh"
                | "claim"
                | "lease"
                | "reservation"
                | "fence"
        ) || word.contains("csrf")
            || word.contains("xsrf")
    });
    (is_secret && !is_other).then_some(last)
}

/// The block turns someone away.
fn refuses(block: &str) -> bool {
    let block = block.to_ascii_lowercase();
    [
        "invalid",
        "incorrect",
        "unauthori",
        "forbidden",
        "denied",
        "mismatch",
        "not match",
        "wrong",
        "(401",
        "(403",
    ]
    .iter()
    .any(|word| block.contains(word))
}

impl<'a> PolyEvaluator<'a> {
    /// The same walk for all checks of this file. Functions inside are looked at on their own.
    pub(super) fn check_go_server_code(&mut self, function: Node<'a>) {
        let text = self.fn_text;
        let has_password = text.contains("assw") || text.contains("wd");
        let has_account = text.contains("Pass") || text.contains("Pwd");
        let has_secret = ["Secret", "Token", "Key", "ignature", "secret", "token"]
            .iter()
            .any(|word| text.contains(word))
            && text.contains("!=");
        // The check may be done in another way, such as against a pinned certificate.
        let skips_check = text.contains("InsecureSkipVerify = true")
            && !text.contains("VerifyConnection")
            && !text.contains("VerifyPeerCertificate")
            && self.source.contains("\"crypto/tls\"");
        let package = self.source.lines().find_map(|l| l.strip_prefix("package "));
        // `package mailtest` is a stand-in for a real server.
        let is_test = package
            .is_some_and(|name| name.trim_end().ends_with("test") || name.starts_with("test"));
        let has_any = has_password || has_account || has_secret || skips_check;
        if is_test || (!has_any && !text.contains(SERVER)) {
            return;
        }
        let mut stack: Vec<Node<'a>> = function.child_by_field_name("body").into_iter().collect();
        while let Some(node) = stack.pop() {
            if is_function_node(node.kind()) {
                continue;
            }
            match node.kind() {
                "composite_literal" => {
                    self.check_server_limits(node);
                    if has_account {
                        self.check_default_account(node);
                    }
                }
                "binary_expression" if has_password || has_secret => {
                    self.check_plain_comparison(node);
                    self.check_secret_comparison(node);
                }
                "call_expression" if has_password => self.check_password_hash(node),
                "assignment_statement" if skips_check => self.check_certificate_switch(node),
                _ => {}
            }
            stack.extend(node.named_children(&mut node.walk()));
        }
    }

    /// `config.InsecureSkipVerify = true`
    fn check_certificate_switch(&mut self, assignment: Node<'a>) {
        let side = |name: &str| {
            let node = assignment.child_by_field_name(name);
            node.map_or("", |n| self.text(n))
        };
        if side("left").ends_with(".InsecureSkipVerify") && side("right") == "true" {
            self.report_secret(
                self.line_of(assignment),
                "CWE-295",
                "otto.verifier.go.insecure-tls",
                "The certificate of the server is not checked, so someone in between can read and change the traffic.",
            );
        }
    }

    /// `http.Server{Addr: addr, Handler: h}` waits as long as a client likes. One finding a file
    /// is enough.
    fn check_server_limits(&mut self, literal: Node<'a>) {
        let ty = literal
            .child_by_field_name("type")
            .map_or("", |ty| self.text(ty));
        let limited = |text: &str| LIMITS.iter().any(|limit| text.contains(limit));
        let set_later = LIMITS
            .iter()
            .any(|limit| self.source.contains(&format!(".{limit} = ")));
        if ty != "http.Server" || limited(self.text(literal)) || set_later {
            return;
        }
        let before = self.source.get(..literal.start_byte()).unwrap_or("");
        let is_first = before
            .split(SERVER)
            .skip(1)
            .all(|server| limited(server.split('}').next().unwrap_or("")));
        if is_first {
            self.report_secret(
                self.line_of(literal),
                "CWE-400",
                "otto.verifier.go.server-without-timeout",
                "The server sets no ReadHeaderTimeout, so slow clients can hold all its connections open.",
            );
        }
    }

    /// `if user.Password != password`: the time it takes tells how much of a guess is right, and
    /// the stored password is readable.
    fn check_plain_comparison(&mut self, node: Node<'a>) {
        let side = |name: &str| node.child_by_field_name(name).map_or("", |n| self.text(n));
        if !matches!(side("operator"), "==" | "!=") {
            return;
        }
        let (left, right) = (side("left"), side("right"));
        let is_stored = |expr: &str| expr.contains('.') && names_password(expr);
        let stored = match (is_stored(left), is_stored(right)) {
            (true, false) if given_password(right) => left,
            (false, true) if given_password(left) => right,
            _ => return,
        };
        // `if u.Password != password { u.Password = password }` looks for a change.
        let changes = self.fn_text.contains(&format!("{stored} = "));
        let form = words_of(stored.split('.').next().unwrap_or(""));
        let is_form = form
            .iter()
            .any(|word| matches!(word.as_str(), "form" | "req" | "request" | "input"));
        if !changes && !is_form {
            self.report_secret(
                self.line_of(node),
                "CWE-208",
                "otto.verifier.go.password-comparison",
                "A password is compared with == instead of a password hash check that takes the same time for every guess.",
            );
        }
    }

    /// `if key.Secret != secret { return errInvalidSecret }`: the time it takes tells how much of a
    /// guess is right.
    fn check_secret_comparison(&mut self, node: Node<'a>) {
        let side = |name: &str| node.child_by_field_name(name).map_or("", |n| self.text(n));
        let (left, right) = (side("left"), side("right"));
        if side("operator") != "!=" {
            return;
        }
        let (Some(first), Some(second)) = (secret_name(left), secret_name(right)) else {
            return;
        };
        // `c.Secret != other.Secret` compares two records.
        if first == second && left.contains('.') && right.contains('.') {
            return;
        }
        // Next to `&&` the check only runs in some cases, such as for a second, optional secret.
        let mut condition = node;
        while let Some(around) = condition.parent() {
            let is_or = around
                .child_by_field_name("operator")
                .is_some_and(|operator| self.text(operator) == "||");
            if around.kind() != "parenthesized_expression" && !is_or {
                break;
            }
            condition = around;
        }
        let refusal = condition
            .parent()
            .filter(|parent| parent.kind() == "if_statement")
            .filter(|parent| parent.child_by_field_name("condition") == Some(condition))
            .and_then(|parent| parent.child_by_field_name("consequence"))
            .map_or("", |block| self.text(block));
        if refusal.contains("return") && refuses(refusal) {
            self.report_secret(
                self.line_of(node),
                "CWE-208",
                "otto.verifier.go.secret-comparison",
                "A secret is compared with != instead of a check that takes the same time for every guess, such as subtle.ConstantTimeCompare.",
            );
        }
    }

    /// `User{Name: "admin", Password: "admin"}`: an account that is the same everywhere.
    fn check_default_account(&mut self, literal: Node<'a>) {
        let ty = literal
            .child_by_field_name("type")
            .map_or("", |ty| self.text(ty));
        let ty = ty.rsplit('.').next().unwrap_or(ty);
        let is_account = is_plain_ident(ty)
            && words_of(ty).iter().any(|word| {
                matches!(
                    word.as_str(),
                    "user" | "account" | "admin" | "administrator" | "member" | "operator"
                )
            });
        let for_developers = words_of(self.fn_name).iter().any(|word| {
            matches!(
                word.as_str(),
                "dev" | "develop" | "development" | "debug" | "fixture" | "fixtures"
            )
        });
        let Some(body) = literal
            .child_by_field_name("body")
            .filter(|_| is_account && !for_developers)
        else {
            return;
        };
        let (mut has_name, mut password) = (false, None);
        for entry in body.named_children(&mut body.walk()) {
            let (Some(field), Some(value)) = (entry.named_child(0), entry.named_child(1)) else {
                continue;
            };
            let text = self.text(value);
            match self.text(field) {
                "Username" | "UserName" | "Name" | "Login" | "Email" | "User" => {
                    has_name = is_text_literal(text) && text.len() > 2;
                }
                "Password" | "Passwd" | "Pass" | "Pwd" if is_password_text(text) => {
                    password = Some(entry);
                }
                _ => {}
            }
        }
        if let Some(entry) = password.filter(|_| has_name) {
            self.report_secret(
                self.line_of(entry),
                "CWE-798",
                "otto.verifier.go.default-account",
                "Every installation gets this account with the same password, which anyone can read in the source.",
            );
        }
    }

    /// `utils.MD5(password)`, alone or with a fixed text or salt.
    fn check_password_hash(&mut self, call: Node<'a>) {
        let callee = call
            .child_by_field_name("function")
            .map_or("", |f| self.text(f));
        let (package, method) = callee.rsplit_once('.').unwrap_or(("", callee));
        let method = method.to_ascii_lowercase();
        // The calls of the packages themselves are reported by a rule.
        if matches!(package, "md5" | "sha1") || !(method.contains("md5") || method.contains("sha1"))
        {
            return;
        }
        let args = self.raw_arg_texts(call.child_by_field_name("arguments"));
        let &[value] = args.as_slice() else {
            return;
        };
        let value = value
            .strip_prefix("[]byte(")
            .and_then(|v| v.strip_suffix(')'))
            .unwrap_or(value);
        let parts: Vec<&str> = value.split('+').map(str::trim).collect();
        let is_extra =
            |part: &&str| is_text_literal(part) || part.to_ascii_lowercase().contains("salt");
        let passwords = parts.iter().filter(|part| names_password(part)).count();
        let extras = parts.iter().filter(|part| is_extra(part)).count();
        if passwords == 1 && passwords + extras == parts.len() {
            self.report_secret(
                self.line_of(call),
                "CWE-328",
                "otto.verifier.go.weak-hash",
                "MD5 and SHA-1 are so fast that a password can be found from its hash.",
            );
        }
    }
}
