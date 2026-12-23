//! Places where one file does not show whether the code is weak. They are left to
//! `go_project`, which reads the rest of the project.

use super::super::go_project::Question;
use super::super::polyglot::{is_function_node, PolyEvaluator};
use super::super::polyglot_detectors::is_plain_ident;
use super::{is_secure_option, names_secure_flag};
use std::collections::HashSet;
use tree_sitter::Node;

/// Types of a parameter that holds the request.
const REQUESTS: [&str; 3] = ["http.Request", "gin.Context", "echo.Context"];
/// Assignments followed back from the text of a template.
const MAX_STEPS: usize = 4;

impl<'a> PolyEvaluator<'a> {
    fn ask(&mut self, line: u64, question: Question) {
        self.analysis.go_questions.push((line, question));
    }

    /// The Secure flag is `conf.Session.CookieSecure` or a parameter of that kind.
    pub(super) fn ask_about_flag(&mut self, function: Node<'a>, cookie: Node<'a>, value: &str) {
        let line = self.line_of(cookie);
        if is_secure_option(value) {
            self.ask(line, Question::Option(value.to_owned()));
        } else if is_plain_ident(value) && names_secure_flag(value) {
            let names = self.go_parameter_names(function);
            let index = names.iter().position(|name| *name == value);
            if let Some(index) = index.filter(|_| is_plain_ident(self.fn_name)) {
                let question = Question::Parameter {
                    function: self.fn_name.to_owned(),
                    index,
                    count: names.len(),
                };
                self.ask(line, question);
            }
        }
    }

    /// Gorilla's cookie store sends the session without HttpOnly unless told otherwise.
    pub(super) fn ask_about_cookie_store(&mut self, call: Node<'a>) {
        let callee = call
            .child_by_field_name("function")
            .map_or("", |f| self.text(f));
        if self.go_real_callee(callee) == "sessions.NewCookieStore"
            && self.source.contains("gorilla/sessions\"")
            && !self.source.contains("HttpOnly")
        {
            self.ask(self.line_of(call), Question::CookieStore);
        }
    }

    /// `template.New("login").Parse(page)` where a function of another file gets the request and its
    /// result ends up in `page`. The evaluator follows the request inside one file itself.
    pub(in crate::verifier) fn check_go_template_text(&mut self, function: Node<'a>) {
        if !self.fn_text.contains("template.") || !self.fn_text.contains(".Parse(") {
            return;
        }
        let requests = self.request_parameters(function);
        if requests.is_empty() {
            return;
        }
        let mut stack: Vec<Node<'a>> = function.child_by_field_name("body").into_iter().collect();
        while let Some(node) = stack.pop() {
            // Evaluated on its own.
            if is_function_node(node.kind()) {
                continue;
            }
            stack.extend(node.named_children(&mut node.walk()));
            let callee = node
                .child_by_field_name("function")
                .map_or("", |f| self.text(f));
            let is_parse = node.kind() == "call_expression"
                && callee.ends_with(".Parse")
                && (callee.contains("template.New(") || callee.contains("template.Must("));
            if !is_parse {
                continue;
            }
            let args = self.raw_arg_texts(node.child_by_field_name("arguments"));
            let Some(text) = args.first().copied() else {
                continue;
            };
            for helper in self.request_helpers(function, text, &requests) {
                self.ask(
                    self.line_of(node),
                    Question::TemplateText(helper.to_owned()),
                );
            }
        }
    }

    fn request_parameters(&self, function: Node<'a>) -> Vec<&'a str> {
        let mut names = Vec::new();
        let Some(list) = function.child_by_field_name("parameters") else {
            return names;
        };
        for group in list.named_children(&mut list.walk()) {
            let text = self.text(group);
            if REQUESTS.iter().any(|ty| text.ends_with(ty)) {
                names.extend(group.child_by_field_name("name").map(|n| self.text(n)));
            }
        }
        names
    }

    /// The functions of other files that get the request and whose result is part of `text`. None when
    /// some text on the way is escaped.
    fn request_helpers(
        &self,
        function: Node<'a>,
        text: &'a str,
        requests: &[&'a str],
    ) -> Vec<&'a str> {
        let mut helpers = Vec::new();
        let mut seen: HashSet<&'a str> = HashSet::new();
        let mut texts = vec![text];
        for _ in 0..MAX_STEPS {
            let mut before = Vec::new();
            for text in texts {
                if text.contains("scape") {
                    return Vec::new();
                }
                for (at, _) in text.match_indices('(') {
                    let is_name = |c: char| c.is_alphanumeric() || matches!(c, '_' | '.');
                    let callee = &text[text[..at].trim_end_matches(is_name).len()..at];
                    let first = text[at + 1..].split([',', ')']).next().unwrap_or("").trim();
                    if is_plain_ident(callee)
                        && requests.contains(&first)
                        && self.go_function_text(callee).is_empty()
                        && !helpers.contains(&callee)
                    {
                        helpers.push(callee);
                    }
                }
                for name in text.split(|c: char| !(c.is_alphanumeric() || c == '_')) {
                    if is_plain_ident(name) && seen.insert(name) {
                        before.extend(self.go_values(function, name));
                    }
                }
            }
            texts = before;
        }
        helpers
    }
}
