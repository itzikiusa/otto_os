//! A weakness that a JavaScript function shows by itself, whoever calls it: a check for safe
//! redirects that a backslash gets around, and a web address in a shell command.

use super::eval::SinkObservation;
use super::go_safety::words_of;
use super::polyglot::{is_function_node, PolyEvaluator};
use tree_sitter::Node;

/// Asks for a slash at the start. Written as after [`compact`].
const FIRST_SLASH: &[&str] = &[
    ".startsWith('/')",
    "[0]=='/'",
    "[0]!='/'",
    ".charAt(0)=='/'",
    ".charAt(0)!='/'",
    ".slice(0,1)=='/'",
    ".slice(0,1)!='/'",
    ".indexOf('/')==0",
    ".indexOf('/')!=0",
];
/// Asks for a second slash, which would start the name of another site.
const SECOND_SLASH: &[&str] = &[
    ".startsWith('//')",
    ".includes('//')",
    "[1]=='/'",
    "[1]!='/'",
    ".charAt(1)=='/'",
    ".charAt(1)!='/'",
    ".slice(1,2)=='/'",
    ".slice(1,2)!='/'",
    ".slice(0,2)=='//'",
    ".slice(0,2)!='//'",
    ".indexOf('//')==0",
    ".indexOf('//')!=0",
];
/// Patterns that ask for both and allow anything after that.
const SLASH_PATTERNS: &[&str] = &[r"/^\/(?!\/)/", r"/^\/[^\/]/", r"/^\/[^/]/"];
/// The function also looks at backslashes, or at the site the address leads to.
const FULL_CHECKS: &[&str] = &[
    r"\\",
    "%5c",
    "%5C",
    "x5c",
    "x5C",
    "newURL(",
    "URL.parse(",
    ".origin",
    ".host",
    "encodeURI",
];
/// Parts of a line that reads the answer of another server.
const ANSWERS: &[&str] = &["fetch(", ".json()", "axios", "got("];
/// A longer function does more than check an address.
const MAX_CHECK_BYTES: usize = 3000;

fn has_any(text: &str, parts: &[&str]) -> bool {
    parts.iter().any(|part| text.contains(part))
}

/// The code without spaces, with one kind of quote and one kind of comparison.
fn compact(code: &str) -> String {
    let code: String = code
        .chars()
        .filter(|c| !c.is_whitespace())
        .map(|c| if matches!(c, '"' | '`') { '\'' } else { c })
        .collect();
    code.replace("===", "==").replace("!==", "!=")
}

/// `isSafeRedirectUrl`, `sanitizeReturnTo`: the name of a check for addresses to go to next.
fn names_redirect_check(name: &str) -> bool {
    let words = words_of(name);
    let has = |known: &[&str]| words.iter().any(|word| known.contains(&word.as_str()));
    has(&[
        "is", "safe", "sanitize", "sanitise", "valid", "validate", "allowed", "check", "clean",
    ]) && has(&["redirect", "return", "returnto", "next", "callback"])
}

/// The first name in `answer?.link.href`. `None` for anything but a variable or its field.
fn variable_of(code: &str) -> Option<&str> {
    let plain = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$' | '.' | '?' | '!');
    let name = code.split(['.', '?', '!']).next()?;
    (code.chars().all(plain) && name.starts_with(|c: char| !c.is_numeric())).then_some(name)
}

fn names_variable(code: &str, name: &str) -> bool {
    code.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '$')))
        .any(|word| word == name)
}

impl<'a> PolyEvaluator<'a> {
    /// ``exec(`xdg-open "${url}"`)``: a shell runs `$( )` also inside double quotes, and an address
    /// may hold it. Also any part of a command that another server answered with.
    pub(super) fn check_js_shell_address(&mut self, call: Node<'a>, callee: &str) {
        const RULE: &str = "otto.verifier.js.address-in-shell-command";
        let method = callee.rsplit('.').next().unwrap_or(callee).trim();
        let imports = &self.file_ctx.imports;
        if !method.starts_with("exec")
            || method.contains("File")
            || !(imports.contains("child_process") || imports.contains("node:child_process"))
            || self
                .analysis
                .detected_sinks
                .iter()
                .any(|sink| sink.rule_id == RULE)
        {
            return;
        }
        let first = call
            .child_by_field_name("arguments")
            .and_then(|list| list.named_child(0));
        let Some(command) = first.filter(|command| command.kind() == "template_string") else {
            return;
        };
        let code = self.fn_text.to_ascii_lowercase();
        if has_any(&code, &["escape", "quote", "encodeuri"]) {
            return;
        }
        let text = self.text(command).trim_start_matches('`');
        let opens_browser = self.source.contains("xdg-open")
            || ["open ", "start "]
                .iter()
                .any(|name| text.starts_with(name));
        let mut cursor = command.walk();
        let parts: Vec<&'a str> = command
            .named_children(&mut cursor)
            .filter(|part| part.kind() == "template_substitution")
            .filter_map(|part| part.named_child(0))
            .map(|value| self.text(value))
            .collect();
        let unsafe_part = parts.iter().any(|part| {
            let Some(name) = variable_of(part) else {
                return false;
            };
            let is_address = words_of(part.rsplit('.').next().unwrap_or(part))
                .iter()
                .any(|word| matches!(word.as_str(), "url" | "uri" | "href" | "link"));
            match self.js_declaration(name) {
                Some(line) => has_any(line, ANSWERS),
                None => opens_browser && is_address && self.is_js_parameter(call, name),
            }
        });
        if unsafe_part {
            let line = self.line_of(call);
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe: "CWE-78",
                rule_id: RULE,
                message: "A shell runs this command, and $( ) or backquotes in the value run as commands of their own, also inside double quotes.",
            });
        }
    }

    /// The value on the line of this function that declares `name`.
    fn js_declaration(&self, name: &str) -> Option<&'a str> {
        self.fn_text.lines().find_map(|line| {
            let line = line.trim_start();
            let rest = ["const ", "let ", "var "]
                .iter()
                .find_map(|word| line.strip_prefix(word))?;
            let (pattern, value) = rest.split_once('=')?;
            names_variable(pattern, name).then_some(value)
        })
    }

    fn is_js_parameter(&self, node: Node<'a>, name: &str) -> bool {
        let mut at = node.parent();
        while let Some(outer) = at {
            let parameters = outer
                .child_by_field_name("parameters")
                .or_else(|| outer.child_by_field_name("parameter"));
            if is_function_node(outer.kind())
                && parameters.is_some_and(|list| names_variable(self.text(list), name))
            {
                return true;
            }
            at = outer.parent();
        }
        false
    }

    /// The name of a function, also of `const name = () => …`.
    fn js_function_name(&self, function: Node<'a>) -> &'a str {
        if !self.fn_name.is_empty() {
            return self.fn_name;
        }
        let Some(parent) = function.parent() else {
            return "";
        };
        let field = match parent.kind() {
            "variable_declarator" | "public_field_definition" => "name",
            "pair" => "key",
            "assignment_expression" => "left",
            _ => return "",
        };
        let name = parent
            .child_by_field_name(field)
            .map_or("", |name| self.text(name));
        name.rsplit('.').next().unwrap_or(name)
    }

    /// `to.startsWith('/') && !to.startsWith('//')` lets `/\other.site` pass, which a browser reads
    /// as `//other.site`.
    pub(super) fn check_js_redirect_rule(&mut self, function: Node<'a>) {
        if self.fn_text.len() > MAX_CHECK_BYTES
            || !names_redirect_check(self.js_function_name(function))
        {
            return;
        }
        let code = compact(self.fn_text);
        let by_pattern = has_any(&code, SLASH_PATTERNS);
        let asks_both = has_any(&code, FIRST_SLASH) && has_any(&code, SECOND_SLASH);
        // Another pattern may allow a few characters only.
        let patterns: usize = [".test(", ".match(", ".exec("]
            .iter()
            .map(|call| code.matches(call).count())
            .sum();
        // A function that redirects itself is judged by where its input goes.
        if !(by_pattern || asks_both)
            || code.contains(".redirect(")
            || patterns > usize::from(by_pattern)
            || has_any(&code, FULL_CHECKS)
        {
            return;
        }
        let row = self.fn_text.lines().position(|line| {
            let line = compact(line);
            has_any(&line, SECOND_SLASH) || has_any(&line, SLASH_PATTERNS)
        });
        let line = self.line_of(function) + row.unwrap_or(0) as u64;
        self.analysis.detected_sinks.push(SinkObservation {
            line,
            cwe: "CWE-601",
            rule_id: "otto.verifier.js.redirect-check-misses-backslash",
            message: "This check for safe redirects refuses // but not /\\, which browsers read the same way, so a link can still lead to another site.",
        });
    }
}

#[cfg(test)]
mod tests {
    use super::super::polyglot::{analyze_poly_source, PolyLang};
    use super::*;

    fn hits(cwe: &str, lines: &[&str]) -> Vec<u64> {
        let source = lines.join("\n");
        let mut found: Vec<u64> = analyze_poly_source(PolyLang::TypeScript, &source, None, false)
            .expect("parse")
            .iter()
            .flat_map(|(_, analysis)| &analysis.detected_sinks)
            .filter(|sink| sink.cwe == cwe)
            .map(|sink| sink.line)
            .collect();
        found.sort_unstable();
        found.dedup();
        found
    }

    #[test]
    fn a_web_address_in_a_shell_command() {
        let command = |setup: &str, command: &str| {
            let call = format!("  await execAsync({command});");
            hits(
                "CWE-78",
                &[
                    "import { exec } from 'child_process';",
                    "const execAsync = promisify(exec);",
                    "const opener = process.platform === 'darwin' ? 'open' : 'xdg-open';",
                    "export const openBrowser = async (url: string, link: { href: string }) => {",
                    setup,
                    call.as_str(),
                    "};",
                ],
            )
        };
        for open in ["`${opener} \"${url}\"`", "`open ${link.href}`"] {
            assert_eq!(command("", open), [6], "{open}");
        }
        assert_eq!(
            command(
                "  const { version } = await (await fetch(LATEST)).json();",
                "`npm install tool@${version}`"
            ),
            [6]
        );
        for (setup, closed) in [
            ("", "`open ${JSON.stringify(url)}`"),
            ("", "`open ${shellQuote(url)}`"),
            ("  const url = `http://localhost:${PORT}`;", "`open ${url}`"),
            (
                "  const version = '1.2.3';",
                "`npm install tool@${version}`",
            ),
            ("", "`git checkout ${branch}`"),
            ("", "'xdg-open http://localhost'"),
        ] {
            assert!(command(setup, closed).is_empty(), "{setup} {closed}");
        }
    }

    #[test]
    fn an_address_without_a_shell_is_fine() {
        let source = |call: &str| {
            hits(
                "CWE-78",
                &[
                    "const { exec, execFile } = require('child_process');",
                    "function openBrowser(url) {",
                    call,
                    "}",
                ],
            )
        };
        assert_eq!(source("  exec(`xdg-open '${url}'`);"), [3]);
        assert!(source("  execFile('xdg-open', [url]);").is_empty());
    }

    #[test]
    fn a_redirect_check_has_to_refuse_a_backslash() {
        for check in [
            "to.startsWith('/') && !to.startsWith('//')",
            "to[0] === \"/\" && to[1] !== \"/\"",
            "to.charAt(0) === '/' && to.charAt(1) !== '/'",
            "!(to.slice(0, 1) !== '/' || to.slice(1, 2) === '/')",
            r"/^\/(?!\/)/.test(to)",
            r"/^\/[^/]/.test(to)",
        ] {
            let answer = format!("  return {check};");
            let open = [
                "function isSafeRedirect(to: string) {",
                answer.as_str(),
                "}",
            ];
            assert_eq!(hits("CWE-601", &open), [2], "{check}");
            for more in [
                r" && !to.includes('\\')",
                " && new URL(to, base).origin === base",
                r" && /^[\w/-]+$/.test(to)",
            ] {
                let answer = format!("  return {check}{more};");
                let closed = [
                    "function isSafeRedirect(to: string) {",
                    answer.as_str(),
                    "}",
                ];
                assert!(hits("CWE-601", &closed).is_empty(), "{check}{more}");
            }
        }
        // Refusing backslashes in the pattern itself is enough.
        let closed = [
            "function isSafeRedirect(to: string) {",
            r"  return /^\/[^/\\]/.test(to);",
            "}",
        ];
        assert!(hits("CWE-601", &closed).is_empty());
    }

    #[test]
    fn a_redirect_check_over_several_lines() {
        let open = [
            "const sanitizeReturnTo = value => {",
            "  if (typeof value !== 'string' || !value.startsWith('/')) {",
            "    return '/';",
            "  }",
            "  if (value.startsWith('//')) {",
            "    return '/';",
            "  }",
            "  return value;",
            "};",
        ];
        assert_eq!(hits("CWE-601", &open), [5]);
        let mut closed = open;
        closed[4] = r"  if (value.startsWith('//') || value.startsWith('/\\')) {";
        assert!(hits("CWE-601", &closed).is_empty());
        // Neither a path of a file nor a check without the second slash.
        let mut file = open;
        file[0] = "const normalizeFolder = value => {";
        assert!(hits("CWE-601", &file).is_empty());
        // The flow of input decides about a handler that redirects itself.
        let handler = [
            "function safeRedirect(req, res) {",
            "  const to = req.query.to;",
            "  if (to.startsWith('/') && !to.startsWith('//')) res.redirect(to);",
            "}",
        ];
        assert!(hits("CWE-601", &handler).is_empty());
        assert!(names_redirect_check("isAllowedCallback"));
        assert!(!names_redirect_check("redirectToLogin"));
        assert!(!names_redirect_check("isSafePath"));
    }
}
