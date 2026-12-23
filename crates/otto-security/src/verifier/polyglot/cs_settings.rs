//! C#: protections a program switches off itself, and passwords in connection strings.
//!
//! No input is followed here, so each check asks for the whole shape: the certificate check is off
//! for every connection and not behind a setting, and the open cross-site rule sends cookies too.

use super::cs_log::{is_placeholder, is_test_code, last_name};
use super::*;

const CERTIFICATE_CHECKS: &[&str] = &[
    "ServerCertificateValidationCallback",
    "ServerCertificateCustomValidationCallback",
    "RemoteCertificateValidationCallback",
];

/// Words of a condition that lets the person who runs the program decide.
const CHOICE_WORDS: &[&str] = &[
    "ignore",
    "disable",
    "accept",
    "allow",
    "skip",
    "insecure",
    "bypass",
    "verify",
    "validat",
    "trust",
    "selfsigned",
    "self_signed",
    "development",
    "debug",
    "loopback",
    "localhost",
];

/// Whether a function or file can hold a finding of this module.
pub(super) fn mentions(text: &str) -> bool {
    [
        "IgnoreAntiforgeryToken",
        "CertificateValidationCallback",
        "CertificateCustomValidationCallback",
        "SetIsOriginAllowed",
        "Password=",
        "password=",
        "Pwd=",
        "pwd=",
        "PWD=",
    ]
    .iter()
    .any(|w| text.contains(w))
}

/// The password in `Server=db;Database=shop;User=sa;Password=secret`. The whole text has to be such
/// a list, so a help text that shows one does not count.
pub(super) fn connection_password(text: &str) -> Option<&str> {
    let mut password = None;
    let mut database = false;
    let mut account = false;
    for entry in text.split(';').filter(|e| !e.trim().is_empty()) {
        let (key, value) = entry.split_once('=')?;
        let key = key.trim().to_ascii_lowercase();
        if key.is_empty() || !key.chars().all(|c| c.is_ascii_alphabetic() || c == ' ') {
            return None;
        }
        match key.as_str() {
            "password" | "pwd" => password = Some(value.trim()),
            "database" | "initial catalog" | "data source" | "server" | "host" => database = true,
            "user" | "uid" | "user id" | "userid" | "username" | "user name" => account = true,
            _ => {}
        }
    }
    let password = password.filter(|p| !p.is_empty() && database && account)?;
    let lower = password.to_ascii_lowercase();
    let made_up = is_placeholder(password)
        || password.contains(['{', '}', '<', '>'])
        || (lower.starts_with("my") && (lower.contains("pass") || lower.contains("pwd")))
        || matches!(lower.as_str(), "password" | "pwd" | "pass" | "changeme");
    (!made_up).then_some(password)
}

/// `(..) => true`, `delegate { return true; }`, also inside `new SomeCallback(..)`.
fn always_agrees(text: &str) -> bool {
    let compact: String = text.chars().filter(|c| !c.is_whitespace()).collect();
    let compact = compact.trim_end_matches(')');
    let block = compact.ends_with("{returntrue;}")
        && compact.matches("return").count() == 1
        && (compact.contains("=>{returntrue;}") || compact.contains("delegate"));
    compact.ends_with("=>true") || block
}

/// The method, constructor, field or statement of a program without classes around `function`. None
/// for a callback inside a method, which is read with the method.
pub(super) fn outer_member(function: Node<'_>) -> Option<Node<'_>> {
    let mut member = function;
    while let Some(parent) = member.parent() {
        if matches!(parent.kind(), "declaration_list" | "compilation_unit") {
            break;
        }
        if is_function_node(parent.kind()) {
            return None;
        }
        member = parent;
    }
    Some(member)
}

impl<'a> PolyEvaluator<'a> {
    /// Checks a method, or whatever else holds a callback, once with everything inside it.
    pub(super) fn check_cs_settings(&mut self, function: Node<'a>) {
        let Some(function) = outer_member(function).filter(|_| !is_test_code(self.source)) else {
            return;
        };
        self.check_cs_named_connections();
        if !mentions(self.text(function)) {
            return;
        }
        self.check_cs_antiforgery(function);
        let mut stack = vec![function];
        while let Some(node) = stack.pop() {
            stack.extend(node.named_children(&mut node.walk()));
            match node.kind() {
                "assignment_expression" => self.check_cs_certificates(node, function),
                "invocation_expression" => self.check_cs_origins(node, function),
                "string_literal" | "verbatim_string_literal" => {
                    // `@"..."` keeps its backslashes.
                    let raw = self.text(node);
                    let text = match raw.strip_prefix("@\"") {
                        Some(rest) => rest.trim_end_matches('"').to_owned(),
                        None => parse_poly_string(raw).unwrap_or_default(),
                    };
                    if connection_password(&text).is_some() {
                        self.report_cs_connection(self.line_of(node));
                    }
                }
                _ => {}
            }
        }
    }

    fn report_cs_connection(&mut self, line: u64) {
        self.cs_report(
            line,
            "CWE-798",
            "otto.verifier.csharp.hardcoded-connection-password",
            "A connection string in the source code holds the password of a database account.",
        );
    }

    /// `const string Shop = "Server=..;Password=..";` of the class.
    fn check_cs_named_connections(&mut self) {
        let file = self.file_ctx;
        for (name, text) in file.cs.fixed_texts() {
            if connection_password(text).is_none() {
                continue;
            }
            let declared = self
                .source
                .lines()
                .position(|l| l.contains(&format!(" {name} =")) && l.contains('"'));
            if let Some(at) = declared {
                self.report_cs_connection(at as u64 + 1);
            }
        }
    }

    /// `[HttpPost, IgnoreAntiforgeryToken]` on an action that works with the login of the visitor.
    fn check_cs_antiforgery(&mut self, method: Node<'a>) {
        if method.kind() != "method_declaration" {
            return;
        }
        let lists: Vec<Node<'a>> = method
            .children(&mut method.walk())
            .filter(|n| n.kind() == "attribute_list")
            .collect();
        let Some(off) = lists
            .iter()
            .find(|n| self.text(**n).contains("IgnoreAntiforgeryToken"))
        else {
            return;
        };
        let line = self.line_of(*off);
        let attributes: String = lists.iter().map(|n| self.text(*n)).collect();
        let class = method.parent().and_then(|list| {
            let class = list.parent()?;
            self.source.get(class.start_byte()..list.start_byte())
        });
        let class = class.unwrap_or("");
        let has = |text: &str, words: &[&str]| words.iter().any(|w| text.contains(w));
        let changes = has(
            &attributes,
            &["HttpPost", "HttpPut", "HttpDelete", "HttpPatch"],
        );
        // Called by other programs or by anybody: no browser login to misuse.
        let open = ["AllowAnonymous", "Cors", "AuthenticationSchemes"];
        let machine = has(&attributes, &open)
            || has(class, &["ApiController]", "AuthenticationSchemes", "Cors"])
            || has(
                self.fn_text,
                &[
                    "OpenId",
                    "Signature",
                    "ApiKey",
                    "apiKey",
                    "Decrypt",
                    "Webhook",
                    "webhook",
                    "Bearer",
                    "\"Authorization\"",
                ],
            );
        let login = has(&attributes, &["Authorize", "Permission", "Admin"])
            || has(class, &["Authorize", "Permission", "Admin"])
            || has(
                self.fn_text,
                &[
                    "CurrentUser",
                    "CurrentCustomer",
                    "CurrentMember",
                    "CurrentAccount",
                    "User.Identity",
                    "GetUserId(",
                    "GetUserAsync(",
                ],
            );
        if changes && login && !machine {
            self.cs_report(
                line,
                "CWE-352",
                "otto.verifier.csharp.antiforgery-disabled",
                "The check against cross-site requests is switched off for an action of a signed-in user.",
            );
        }
    }

    /// Whether a condition around `node`, or one that leaves `function` before it, asks whether to
    /// be this open.
    fn is_cs_opt_in(&self, node: Node<'a>, function: Node<'a>) -> bool {
        let asks = |test: Option<Node<'a>>| {
            let test = test.map_or("", |n| self.text(n)).to_ascii_lowercase();
            CHOICE_WORDS.iter().any(|w| test.contains(w))
        };
        let mut at = node;
        while let Some(parent) = at.parent().filter(|_| at.id() != function.id()) {
            let choice = match parent.kind() {
                "if_statement" | "conditional_expression" => {
                    asks(parent.child_by_field_name("condition"))
                }
                "preproc_if" => {
                    let text = self.text(parent).trim_start_matches(['#', ' ']);
                    text.starts_with("if DEBUG")
                }
                _ => false,
            };
            if choice {
                return true;
            }
            // `if (!options.IgnoreCertificate) return handler;`
            let left = parent.kind() == "block"
                && parent
                    .named_children(&mut parent.walk())
                    .take_while(|n| n.end_byte() <= at.start_byte())
                    .filter(|n| n.kind() == "if_statement")
                    .any(|n| {
                        let then = n.child_by_field_name("consequence");
                        then.is_some_and(|t| self.text(t).contains("return"))
                            && asks(n.child_by_field_name("condition"))
                    });
            if left {
                return true;
            }
            at = parent;
        }
        false
    }

    /// `handler.ServerCertificateCustomValidationCallback = (_, _, _, _) => true`
    fn check_cs_certificates(&mut self, node: Node<'a>, function: Node<'a>) {
        let (Some(left), Some(right)) = (
            node.child_by_field_name("left"),
            node.child_by_field_name("right"),
        ) else {
            return;
        };
        if !CERTIFICATE_CHECKS.contains(&last_name(self.text(left)))
            || right.kind() == "conditional_expression"
        {
            return;
        }
        let value = self.text(right).trim();
        let off =
            value.ends_with("DangerousAcceptAnyServerCertificateValidator") || always_agrees(value);
        if off && !self.is_cs_opt_in(node, function) {
            self.cs_report(
                self.line_of(node),
                "CWE-295",
                "otto.verifier.csharp.certificate-check-disabled",
                "Every TLS certificate is accepted, so anybody on the way can read and change the traffic.",
            );
        }
    }

    /// `policy.SetIsOriginAllowed(_ => true).AllowCredentials()`
    fn check_cs_origins(&mut self, node: Node<'a>, function: Node<'a>) {
        let Some(callee) = node.child_by_field_name("function") else {
            return;
        };
        let Some(name) = callee.child_by_field_name("name") else {
            return;
        };
        let given = node.child_by_field_name("arguments");
        if self.text(name) != "SetIsOriginAllowed"
            || !given.is_some_and(|n| always_agrees(self.text(n)))
        {
            return;
        }
        // The rule may be built in several calls on one object, all in one statement.
        let mut whole = node;
        while let Some(parent) = whole.parent().filter(|_| whole.id() != function.id()) {
            whole = parent;
            if whole.kind() == "expression_statement" {
                break;
            }
        }
        if self.text(whole).contains("AllowCredentials()") && !self.is_cs_opt_in(node, function) {
            self.cs_report(
                self.line_of(name),
                "CWE-942",
                "otto.verifier.csharp.cors-any-origin",
                "Any website may send requests with the cookies of the visitor and read the answers.",
            );
        }
    }
}
