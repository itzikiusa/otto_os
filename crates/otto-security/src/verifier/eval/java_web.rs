//! Java web rules: Spring view names that redirect or forward, text returned as the HTTP response,
//! parameters a web framework fills from the request, and sinks matched by declared class.

use super::java_rules::{enclosing_method, find_called_method};
use super::*;
use crate::verifier::frameworks::java::{
    match_typed_constructor, match_typed_sink, HOLDER_CLASSES,
};
use crate::verifier::frameworks::{FrameworkSinkHit, SinkArgScope};
use crate::verifier::url_safety;

/// Where untrusted text was put behind `redirect:` or `forward:` in a view name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(crate) struct ViewName {
    line: u64,
    redirect: bool,
}

const HTTP_VERBS: &[&str] = &["GET", "POST", "PUT", "DELETE", "PATCH"];
const TEXT_TYPES: &[&str] = &[
    "String",
    "CharSequence",
    "StringBuilder",
    "StringBuffer",
    "Object",
];
/// String methods that keep the characters of the text they are called on.
const KEEPS_TEXT: &[&str] = &[
    "trim",
    "strip",
    "concat",
    "substring",
    "toString",
    "toLowerCase",
    "toUpperCase",
    "replace",
    "append",
];

/// The names of the annotations on a class or method.
fn annotations<'t>(node: Node<'t>, source: &'t str) -> Vec<(&'t str, &'t str)> {
    let text = |n: Node<'t>| n.utf8_text(source.as_bytes()).unwrap_or("");
    let Some(modifiers) = node
        .named_children(&mut node.walk())
        .find(|c| c.kind() == "modifiers")
    else {
        return Vec::new();
    };
    modifiers
        .named_children(&mut modifiers.walk())
        .filter(|a| a.kind().ends_with("annotation"))
        .filter_map(|a| {
            let name = text(a.child_by_field_name("name")?);
            Some((name.rsplit('.').next().unwrap_or(name), text(a)))
        })
        .collect()
}

fn is_handler(annotations: &[(&str, &str)]) -> bool {
    annotations
        .iter()
        .any(|(name, _)| name.ends_with("Mapping") || HTTP_VERBS.contains(name))
}

/// `[a-z]+` for `id` in `@Path("/a/{id: [a-z]+}/b")`.
fn template_pattern(mapping: &str, name: &str) -> Option<String> {
    let mut named = mapping
        .match_indices('{')
        .filter_map(|(at, _)| mapping[at + 1..].trim_start().strip_prefix(name))
        .map(str::trim_start)
        .filter(|rest| rest.starts_with([':', '}']));
    let pattern = named.next()?.strip_prefix(':')?;
    // Two routes may have two patterns.
    if named.next().is_some() {
        return None;
    }
    let mut depth = 0;
    let (end, _) = pattern.char_indices().find(|&(_, c)| {
        let is_end = c == '}' && depth == 0;
        depth += i32::from(c == '{') - i32::from(c == '}');
        is_end
    })?;
    Some(pattern[..end].trim().replace("\\\\", "\\"))
}

/// What text is safe for when it matches `logo|background` or `[a-z0-9]+`.
fn allowed_by(pattern: &str) -> u32 {
    let is_word = |word: &str| {
        !word.is_empty()
            && word
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
    };
    let words = pattern
        .strip_prefix('(')
        .and_then(|p| p.strip_suffix(')'))
        .unwrap_or(pattern);
    if words.split('|').all(is_word) {
        return url_safety::FULLY_CHECKED;
    }
    url_safety::charset_mask(pattern, true)
}

/// Whether browsers may render this content type as a page. `None` when no type is named.
fn renders(types: &str) -> Option<bool> {
    let types = types.to_ascii_uppercase();
    if ["HTML", "SVG", "*/*", "ALL_VALUE", "WILDCARD"]
        .iter()
        .any(|t| types.contains(t))
    {
        return Some(true);
    }
    let named = [
        "MEDIATYPE",
        "APPLICATION/",
        "TEXT/",
        "IMAGE/",
        "TYPE(",
        "HEADER(",
        "HEADERS(",
        "VARIANT(",
        "PRODUCES",
    ];
    named.iter().any(|t| types.contains(t)).then_some(false)
}

impl<'a> MethodEvaluator<'a> {
    fn children(&self, node: Node<'a>) -> Vec<Node<'a>> {
        node.named_children(&mut node.walk()).collect()
    }

    pub(super) fn report(
        &mut self,
        line: u64,
        cwe: &'static str,
        rule_id: &'static str,
        message: &'static str,
    ) {
        let known = self
            .analysis
            .detected_sinks
            .iter()
            .any(|s| s.line == line && s.cwe == cwe);
        if !known {
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe,
                rule_id,
                message,
            });
        }
    }

    /// `String url` without an annotation on a Spring or JAX-RS handler: a request parameter, or
    /// the request body.
    pub(super) fn is_bound_parameter(&self, method: Node<'a>, param: Node<'a>, ty: &str) -> bool {
        self.depth == 0
            && matches!(ty, "String" | "CharSequence" | "URI" | "URL")
            && !self.text(param).contains('@')
            && is_handler(&annotations(method, self.source))
    }

    /// The value of a request parameter. `@Path("{id: [a-z0-9]+}")` only lets matching text through.
    pub(super) fn bound_input(&self, method: Node<'a>, param: Node<'a>) -> AbstractValue {
        match self.path_pattern(method, param).map(|p| allowed_by(&p)) {
            Some(mask) if mask != 0 => AbstractValue::Tainted.with_sanitized(mask),
            _ => AbstractValue::Tainted,
        }
    }

    /// The pattern the route has for a `@PathParam` or `@PathVariable`.
    fn path_pattern(&self, method: Node<'a>, param: Node<'a>) -> Option<String> {
        let (_, rest) = ["@PathParam", "@PathVariable"]
            .iter()
            .find_map(|a| self.text(param).split_once(*a))?;
        let named = rest
            .trim_start()
            .starts_with('(')
            .then(|| rest.split('"').nth(1))
            .flatten();
        let name = match named {
            Some(name) => name,
            None => self.text(param.child_by_field_name("name")?),
        };
        let class = method.parent().and_then(|body| body.parent());
        [Some(method), class]
            .into_iter()
            .flatten()
            .flat_map(|node| annotations(node, self.source))
            .filter(|(kind, _)| *kind == "Path" || kind.ends_with("Mapping"))
            .find_map(|(_, text)| template_pattern(text, name))
    }

    /// Untrusted text behind `redirect:` or `forward:` at the start of the view name `expr`.
    pub(super) fn view_names(&mut self, expr: Node<'a>, env: &Env) -> Vec<ViewName> {
        if !self.source.contains("\"redirect:") && !self.source.contains("\"forward:") {
            return Vec::new();
        }
        match expr.kind() {
            "parenthesized_expression" | "expression_statement" | "yield_statement" => expr
                .named_child(0)
                .map_or_else(Vec::new, |e| self.view_names(e, env)),
            "ternary_expression" => ["consequence", "alternative"]
                .into_iter()
                .filter_map(|f| expr.child_by_field_name(f))
                .collect::<Vec<_>>()
                .into_iter()
                .flat_map(|e| self.view_names(e, env))
                .collect(),
            "switch_expression" => {
                let Some(body) = expr.child_by_field_name("body") else {
                    return Vec::new();
                };
                let mut found = Vec::new();
                for rule in self.children(body) {
                    let Some(value) = self.children(rule).pop() else {
                        continue;
                    };
                    let values = if value.kind() == "block" {
                        self.children(value)
                            .into_iter()
                            .filter(|s| s.kind() == "yield_statement")
                            .collect()
                    } else {
                        vec![value]
                    };
                    for value in values {
                        found.extend(self.view_names(value, env));
                    }
                }
                found
            }
            "identifier" => env
                .view_names
                .get(self.text(expr))
                .cloned()
                .unwrap_or_default(),
            "binary_expression" => self.joined_view_name(expr, env),
            "method_invocation" => self.called_view_name(expr, env),
            _ => Vec::new(),
        }
    }

    /// `"redirect:" + a + b`
    fn joined_view_name(&mut self, expr: Node<'a>, env: &Env) -> Vec<ViewName> {
        let mut parts = Vec::new();
        let mut left = expr;
        while left.kind() == "binary_expression" {
            if left.child_by_field_name("operator").map(|o| self.text(o)) != Some("+") {
                return Vec::new();
            }
            let (Some(l), Some(r)) = (
                left.child_by_field_name("left"),
                left.child_by_field_name("right"),
            ) else {
                return Vec::new();
            };
            parts.push(r);
            left = l;
        }
        parts.push(left);
        parts.reverse();
        let mut scratch = env.clone();
        let mut prefix = String::new();
        let mut target: Option<(bool, AbstractValue)> = None;
        for part in parts {
            let value = self.eval_expr(part, &mut scratch);
            if let Some((_, text)) = &mut target {
                *text = eval_binary("+", text, &value);
                continue;
            }
            if let Some(text) = value.as_const_str() {
                prefix.push_str(&text);
                continue;
            }
            if prefix.is_empty() {
                return self.view_names(part, env);
            }
            let Some((redirect, start)) = split_view(&prefix) else {
                return Vec::new();
            };
            let start = AbstractValue::ConstStr(start.to_owned());
            target = Some((redirect, eval_binary("+", &start, &value)));
        }
        target
            .and_then(|(redirect, text)| self.view_at(expr, redirect, &text))
            .into_iter()
            .collect()
    }

    fn view_at(&self, node: Node<'a>, redirect: bool, target: &AbstractValue) -> Option<ViewName> {
        let open = if redirect {
            target.is_tainted_for(CWE_MASK_REDIRECT)
        } else {
            target.is_tainted_for(CWE_MASK_PATH) && !url_safety::is_inside_query(target)
        };
        open.then(|| ViewName {
            line: self.line_of(node),
            redirect,
        })
    }

    /// `String.format("redirect:%s", x)`, or a helper of this file that builds the view name.
    fn called_view_name(&mut self, call: Node<'a>, env: &Env) -> Vec<ViewName> {
        let name = call
            .child_by_field_name("name")
            .map_or("", |n| self.text(n));
        let object = call.child_by_field_name("object").map(|o| self.text(o));
        let arg_list = call.child_by_field_name("arguments");
        let mut scratch = env.clone();
        let args = self.eval_arg_list(arg_list, &mut scratch);
        if name == "format" && object == Some("String") {
            let Some(AbstractValue::ConstStr(format)) = args.first() else {
                return Vec::new();
            };
            let Some((redirect, start)) = split_view(format) else {
                return Vec::new();
            };
            let start = AbstractValue::ConstStr(start.to_owned());
            let target = url_safety::eval_format(&start, &args[1..]);
            return self.view_at(call, redirect, &target).into_iter().collect();
        }
        if !matches!(object, None | Some("this" | "super")) || self.depth >= MAX_CALL_DEPTH {
            return Vec::new();
        }
        let Some(target) = find_called_method(
            call,
            self.file_tree.root_node(),
            self.source,
            name,
            &args,
            &[],
        ) else {
            return Vec::new();
        };
        let mut callee_env = Env::default();
        bind_callee_params(
            target,
            self.source,
            &args,
            arg_list,
            self.source,
            env,
            &mut callee_env,
        );
        let (analysis, _, _) = self
            .same_file(self.depth + 1)
            .analyze_method(target, callee_env);
        let line = self.line_of(call);
        analysis
            .returned_views
            .iter()
            .map(|v| ViewName { line, ..*v })
            .collect()
    }

    /// `this.x = untrusted`: later reads of `this.x` and, unless a local hides it, `x`.
    pub(super) fn note_field(&self, left: Node<'a>, value: &AbstractValue, env: &mut Env) {
        if left.kind() != "field_access"
            || left.child_by_field_name("object").map(|o| self.text(o)) != Some("this")
        {
            return;
        }
        let Some(name) = left.child_by_field_name("field").map(|f| self.text(f)) else {
            return;
        };
        let full = format!("this.{name}");
        if !value.is_any_tainted() && !env.vars.contains_key(&full) {
            return;
        }
        let value = if value.is_any_tainted() {
            value.clone()
        } else {
            AbstractValue::Unknown
        };
        let is_local = enclosing_method(left).is_some_and(|method| {
            let mut stack = vec![method];
            while let Some(cur) = stack.pop() {
                if matches!(
                    cur.kind(),
                    "variable_declarator" | "formal_parameter" | "spread_parameter"
                ) && cur.child_by_field_name("name").map(|n| self.text(n)) == Some(name)
                {
                    return true;
                }
                stack.extend(cur.named_children(&mut cur.walk()));
            }
            false
        });
        if !is_local {
            env.vars.insert(name.to_owned(), value.clone());
        }
        env.vars.insert(full, value);
    }

    /// The name of an entry in an archive (Zip Slip). Trusted when this file checks paths.
    pub(super) fn archive_entry_name(
        &self,
        class: Option<&str>,
        method: &str,
        object: Option<Node<'a>>,
    ) -> Option<AbstractValue> {
        let is_entry = matches!(
            class,
            Some(
                "ZipEntry"
                    | "JarEntry"
                    | "TarEntry"
                    | "ArchiveEntry"
                    | "ZipArchiveEntry"
                    | "TarArchiveEntry"
                    | "SevenZArchiveEntry"
            )
        );
        if method != "getName" || !is_entry {
            return None;
        }
        let checks = [
            "getCanonical",
            "toRealPath",
            "normalize",
            "\"..",
            "'.'",
            "FilenameUtils",
        ];
        if checks.iter().any(|check| self.source.contains(check)) {
            return None;
        }
        // An entry this code made itself.
        let made_here = object
            .filter(|o| o.kind() == "identifier")
            .and_then(|o| self.nearest_value(o))
            .is_some_and(|v| v.kind() == "object_creation_expression");
        (!made_here).then_some(AbstractValue::Tainted)
    }

    /// Checks a returned value: a Spring view name, or the text of the response.
    pub(super) fn check_returned(&mut self, expr: Node<'a>, value: &AbstractValue, env: &Env) {
        let views = self.view_names(expr, env);
        if self.depth > 0 {
            self.analysis.returned_views.extend(views);
            return;
        }
        let Some(method) = enclosing_method(expr) else {
            return;
        };
        let on_method = annotations(method, self.source);
        if !is_handler(&on_method) {
            return;
        }
        // Spring adds a returned string to the model and picks the view from the request path.
        if on_method.iter().any(|(n, _)| *n == "ModelAttribute") {
            return;
        }
        let on_class = method
            .parent()
            .and_then(|body| body.parent())
            .map_or_else(Vec::new, |class| annotations(class, self.source));
        let has = |name: &str| on_method.iter().chain(&on_class).any(|(n, _)| *n == name);
        let jax_rs = on_method.iter().any(|(n, _)| HTTP_VERBS.contains(n));
        let returns = method
            .child_by_field_name("type")
            .map_or("", |t| self.text(t));
        let is_body = jax_rs || has("ResponseBody") || has("RestController");
        if returns == "String" && !is_body {
            self.report_views(&views);
            if self.is_request_text(expr, env) {
                self.report_view_choice(self.line_of(expr));
            }
            return;
        }
        let declared = [&on_method, &on_class].into_iter().find_map(|list| {
            list.iter()
                .find(|(n, text)| {
                    *n == "Produces" || (n.ends_with("Mapping") && text.contains("produces"))
                })
                .map(|(n, text)| match text.split_once("produces") {
                    Some((_, types)) if *n != "Produces" => renders(&format!("PRODUCES{types}")),
                    _ => renders(text),
                })
        });
        let mut parts = ResponseParts::default();
        match returns {
            "String" => parts.bodies.push(expr),
            "ResponseEntity<String>"
            | "HttpEntity<String>"
            | "ResponseEntity<?>"
            | "ResponseEntity" => self.response_parts(expr, 0, &mut parts),
            "Response" if jax_rs => self.response_parts(expr, 0, &mut parts),
            _ => return,
        }
        if renders(&parts.settings).or(declared.flatten()) == Some(false) {
            return;
        }
        // In JAX-RS / Quarkus RESTEasy Reactive, a plain `String` endpoint with no `@Produces`
        // annotation defaults to `text/plain` unless it builds HTML markup.
        if jax_rs && returns == "String" && declared.is_none() && !self.text(expr).contains('<') {
            return;
        }
        let mut scratch = env.clone();
        let direct = returns == "String";
        for body in parts.bodies {
            let tainted = if direct {
                value.is_tainted_for(CWE_MASK_XSS)
            } else {
                self.eval_expr(body, &mut scratch)
                    .is_tainted_for(CWE_MASK_XSS)
            };
            if tainted && self.carries_input(body, env, 0) {
                self.report(
                    self.line_of(expr),
                    "CWE-79",
                    "otto.verifier.java.response-body-xss",
                    "Untrusted text is returned as a response that browsers can render as HTML.",
                );
            }
        }
    }

    pub(super) fn report_views(&mut self, views: &[ViewName]) {
        for view in views {
            if view.redirect {
                self.report(
                    view.line,
                    "CWE-601",
                    "otto.verifier.java.spring-view-redirect",
                    "Untrusted URL reaches a Spring redirect: view name.",
                );
            } else {
                self.report(
                    view.line,
                    "CWE-22",
                    "otto.verifier.java.spring-view-forward",
                    "Untrusted path reaches a Spring forward: view name, which can open internal pages.",
                );
            }
        }
    }

    fn report_view_choice(&mut self, line: u64) {
        self.report(
            line,
            "CWE-22",
            "otto.verifier.java.spring-view-name",
            "The request chooses the whole Spring view name, including forward: and redirect:.",
        );
    }

    /// `new ModelAndView(name, …)` and `setViewName(name)`.
    pub(super) fn check_view_argument(&mut self, arg_list: Option<Node<'a>>, env: &Env) {
        let Some(name) = arg_list.and_then(|al| al.named_child(0)) else {
            return;
        };
        let dropped = arg_list
            .and_then(|al| al.parent())
            .filter(|n| n.kind() == "object_creation_expression")
            .and_then(|n| n.parent())
            .is_some_and(|p| p.kind() == "expression_statement");
        if dropped {
            return;
        }
        let views = self.view_names(name, env);
        self.report_views(&views);
        if self.is_request_text(name, env) {
            self.report_view_choice(self.line_of(name));
        }
    }

    /// A handler parameter holding request text that nothing was added to.
    fn is_request_text(&self, node: Node<'a>, env: &Env) -> bool {
        let name = self.text(node);
        let Some(method) = enclosing_method(node).filter(|_| node.kind() == "identifier") else {
            return false;
        };
        let is_param = method
            .child_by_field_name("parameters")
            .is_some_and(|params| {
                self.children(params)
                    .iter()
                    .any(|p| p.child_by_field_name("name").map(|n| self.text(n)) == Some(name))
            });
        is_param
            && env.get_var(name) == AbstractValue::Tainted
            && env.var_types.get(name).map(String::as_str) == Some("String")
            && is_handler(&annotations(method, self.source))
            && !super::java_rules::is_reassigned(self.text(method), name)
    }

    /// `view` is handed on after `call`, not only configured further.
    pub(super) fn is_used_after(&self, call: Node<'a>, view: &str) -> bool {
        let Some(method) = enclosing_method(call) else {
            return false;
        };
        let rest = &self.source[call.end_byte()..method.end_byte()];
        let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
        rest.match_indices(view).any(|(at, _)| {
            let after = &rest[at + view.len()..];
            !rest[..at].ends_with(word) && !after.starts_with(word) && !after.starts_with('.')
        })
    }

    /// The bodies and content types set in `Response.ok(x).type(t).build()` and
    /// `ResponseEntity.ok().contentType(t).body(x)`.
    fn response_parts(&self, expr: Node<'a>, depth: u8, out: &mut ResponseParts<'a>) {
        if depth > 12 {
            return;
        }
        let arg_list = expr.child_by_field_name("arguments");
        let args = arg_list.map_or_else(Vec::new, |al| self.children(al));
        match expr.kind() {
            "identifier" => {
                if let Some(value) = self.nearest_value(expr) {
                    self.response_parts(value, depth + 1, out);
                }
            }
            "object_creation_expression" => {
                out.bodies.extend(args.first());
                for arg in args.iter().skip(1) {
                    self.note_setting(*arg, out);
                }
            }
            "method_invocation" => {
                let name = expr
                    .child_by_field_name("name")
                    .map_or("", |n| self.text(n));
                let is_body = matches!(name, "ok" | "entity" | "body" | "of" | "ofNullable");
                if is_body {
                    out.bodies.extend(args.first());
                } else {
                    out.settings.push_str(name);
                    out.settings.push('(');
                }
                for arg in args.iter().skip(usize::from(is_body)) {
                    self.note_setting(*arg, out);
                }
                if let Some(object) = expr.child_by_field_name("object") {
                    self.response_parts(object, depth + 1, out);
                }
            }
            _ => {}
        }
    }

    /// A content type argument, or a headers object and the calls made on it.
    fn note_setting(&self, arg: Node<'a>, out: &mut ResponseParts<'a>) {
        let text = self.text(arg);
        out.settings.push_str(text);
        out.settings.push('\n');
        if arg.kind() != "identifier" {
            return;
        }
        let call = format!("{text}.");
        if let Some(method) = enclosing_method(arg) {
            for line in self.text(method).lines().filter(|l| l.contains(&call)) {
                out.settings.push_str(line);
                out.settings.push('\n');
            }
        }
    }

    /// The value last given to a local variable by a statement before `usage` in the same or an
    /// enclosing block.
    pub(super) fn nearest_value(&self, usage: Node<'a>) -> Option<Node<'a>> {
        let name = self.text(usage);
        let mut cur = usage;
        while cur.kind() != "method_declaration" {
            let mut before = cur.prev_named_sibling();
            while let Some(statement) = before {
                match statement.kind() {
                    "local_variable_declaration" => {
                        let found = self.children(statement).into_iter().find(|d| {
                            d.child_by_field_name("name").map(|n| self.text(n)) == Some(name)
                        });
                        if let Some(declared) = found {
                            return declared.child_by_field_name("value");
                        }
                    }
                    "expression_statement" => {
                        let assigned = statement.named_child(0).filter(|a| {
                            a.kind() == "assignment_expression"
                                && a.child_by_field_name("left").map(|l| self.text(l)) == Some(name)
                        });
                        if let Some(assigned) = assigned {
                            return assigned.child_by_field_name("right");
                        }
                    }
                    _ => {}
                }
                before = statement.prev_named_sibling();
            }
            cur = cur.parent()?;
        }
        None
    }

    /// The text of `expr` contains request text as it came in. A lookup keyed by request text
    /// (`service.find(id)`) does not.
    fn carries_input(&self, expr: Node<'a>, env: &Env, depth: u8) -> bool {
        if depth > 12 {
            return false;
        }
        let any = |nodes: Vec<Node<'a>>| {
            nodes
                .into_iter()
                .any(|n| self.carries_input(n, env, depth + 1))
        };
        match expr.kind() {
            "parenthesized_expression" | "binary_expression" => any(self.children(expr)),
            "cast_expression" => any(expr.child_by_field_name("value").into_iter().collect()),
            "ternary_expression" => any(self.children(expr).split_off(1)),
            "identifier" => {
                let name = self.text(expr);
                if !env.get_var(name).is_tainted_for(CWE_MASK_XSS) {
                    return false;
                }
                match self.nearest_value(expr) {
                    Some(value) => any(vec![value]),
                    None => env
                        .var_types
                        .get(name)
                        .is_some_and(|t| TEXT_TYPES.contains(&t.as_str())),
                }
            }
            "object_creation_expression" => {
                let ty = expr
                    .child_by_field_name("type")
                    .map_or("", |t| self.text(t));
                TEXT_TYPES.contains(&ty)
                    && any(expr
                        .child_by_field_name("arguments")
                        .map_or_else(Vec::new, |al| self.children(al)))
            }
            "method_invocation" => {
                let name = expr
                    .child_by_field_name("name")
                    .map_or("", |n| self.text(n));
                let args = expr
                    .child_by_field_name("arguments")
                    .map_or_else(Vec::new, |al| self.children(al));
                let Some(object) = expr.child_by_field_name("object") else {
                    return false;
                };
                let object_text = self.text(object);
                let class = self.resolve_receiver_class(object, env);
                // Database rows (`ResultSet.getString(...)`) are stored query results, not
                // reflected HTTP request parameters.
                if class.as_deref() == Some("ResultSet") {
                    return false;
                }
                if crate::verifier::frameworks::java::is_external_source_call(
                    class.as_deref(),
                    object_text,
                    name,
                ) {
                    return true;
                }
                match (object_text, name) {
                    ("String", "format" | "valueOf" | "join")
                    | ("Optional", "of" | "ofNullable")
                    | ("URLDecoder", "decode") => any(args),
                    _ => KEEPS_TEXT.contains(&name) && (any(vec![object]) || any(args)),
                }
            }
            _ => false,
        }
    }

    /// Reports sinks known by the class of their receiver. True when nothing else needs checking.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn check_typed_call(
        &mut self,
        line: u64,
        object: &str,
        class: Option<&str>,
        method: &str,
        recv_val: &AbstractValue,
        arg_list: Option<Node<'a>>,
        args: &[AbstractValue],
        env: &Env,
    ) -> bool {
        let nodes = arg_list.map_or_else(Vec::new, |al| self.children(al));
        let texts: Vec<&str> = nodes.iter().map(|n| self.text(*n)).collect();
        if method == "setViewName" {
            self.check_view_argument(arg_list, env);
            return true;
        }
        if matches!(method, "setHeader" | "addHeader")
            && matches!(args.first(), Some(AbstractValue::ConstStr(h)) if h.eq_ignore_ascii_case("location"))
            && args
                .get(1)
                .is_some_and(|v| v.is_tainted_for(CWE_MASK_REDIRECT))
        {
            self.report(
                line,
                "CWE-601",
                "otto.verifier.java.location-header-redirect",
                "Untrusted URL is sent in the Location header.",
            );
        }
        // Helpers that open the URL they are given.
        let opens_url = matches!(
            (class, method),
            (Some("IOUtils"), "toString" | "toByteArray" | "copy")
                | (Some("ImageIO"), "read")
                | (Some("FileUtils"), "copyURLToFile")
                | (Some("ObjectMapper"), "readValue" | "readTree")
                | (Some("Resources"), "toString" | "toByteArray")
        );
        if opens_url
            && args
                .first()
                .is_some_and(|v| v.is_tainted_for(CWE_MASK_SSRF))
        {
            let is_url = texts[0].starts_with("new URL(")
                || env.var_types.get(texts[0]).map(String::as_str) == Some("URL");
            if is_url {
                self.report(
                    line,
                    "CWE-918",
                    "otto.verifier.java.url-helper-ssrf",
                    "Untrusted URL is opened by the server.",
                );
            }
        }
        if method == "startsWith" && args.len() == 1 {
            self.check_folder_prefix(line, nodes[0], args);
        }
        // `xpath.evaluate(path, new InputSource(x))` parses x with a default parser.
        if method == "evaluate" && self.source.contains("javax.xml.xpath") {
            let source = texts.iter().position(|t| t.starts_with("new InputSource("));
            if source.is_some_and(|i| args[i].is_tainted_for(CWE_MASK_XXE)) {
                self.report(
                    line,
                    "CWE-611",
                    "otto.verifier.java.xpath-xxe",
                    "Untrusted XML is parsed by an XPath call that resolves external entities.",
                );
            }
        }
        let class = class.unwrap_or("");
        match (class, method) {
            ("RedirectView", "setUrl") => {
                let used = arg_list
                    .and_then(|al| al.parent())
                    .is_some_and(|call| self.is_used_after(call, object));
                if used
                    && args
                        .first()
                        .is_some_and(|v| v.is_tainted_for(CWE_MASK_REDIRECT))
                {
                    self.report(
                        line,
                        "CWE-601",
                        "otto.verifier.java.spring-redirect-view",
                        "Untrusted URL reaches a Spring RedirectView.",
                    );
                }
                return true;
            }
            ("SchemaFactory", "newSchema") | ("Validator", "validate") => {
                if class == "Validator" && !self.source.contains("javax.xml.validation") {
                    return false;
                }
                let tree = texts.first().is_some_and(|t| t.contains("DOMSource"));
                let safe = tree || self.xxe_factories.is_safe_transformer(object, true);
                self.check_xml_input(line, safe, args);
                return true;
            }
            ("XMLReader" | "Digester", "parse") => {
                let safe = self.xxe_factories.is_safe(object);
                self.check_xml_input(line, safe, args);
                return true;
            }
            _ => {}
        }
        let to_host = method == "execute"
            && args.len() > 1
            && texts
                .first()
                .and_then(|t| env.var_types.get(*t))
                .is_some_and(|t| t == "HttpHost");
        let hit = if to_host {
            Some(FrameworkSinkHit {
                cwe: "CWE-918",
                mask: 0,
                rule_id: "otto.verifier.java.http-request-ssrf",
                message: "Untrusted host reaches an outbound HTTP request.",
                scope: SinkArgScope::Index(0),
            })
        } else {
            match_typed_sink(self.source, class, method, object, &texts)
        };
        let Some(hit) = hit else {
            return false;
        };
        if hit.cwe == "CWE-74" && self.is_local_name(&hit, &nodes, env) {
            return true;
        }
        let args = if hit.cwe == "CWE-90" {
            &args[..search_args(&texts)]
        } else {
            args
        };
        self.record_framework_sink_hit(line, hit, Some(recv_val), arg_list, args, env);
        class != "XsltCompiler"
    }

    /// The arguments of a `Files` method that name a path, not the data written or read.
    pub(super) fn path_args(
        &self,
        method: &str,
        arg_list: Option<Node<'a>>,
        args: &[AbstractValue],
        env: &Env,
    ) -> Vec<AbstractValue> {
        let is_stream = arg_list.and_then(|al| al.named_child(0)).is_some_and(|n| {
            let text = self.text(n);
            env.var_types
                .get(text)
                .is_some_and(|t| t.ends_with("Stream"))
                || text.contains("Stream(")
                || text.contains("InputStream)")
        });
        let count = match method {
            "copy" | "move" | "createLink" | "createSymbolicLink" => 2,
            // `createTempFile(prefix, suffix)` rejects separators.
            "createTempFile" if args.len() < 3 => 0,
            "createTempDirectory" if args.len() < 2 => 0,
            _ => 1,
        };
        args.iter()
            .take(count)
            .skip(usize::from(is_stream))
            .cloned()
            .collect()
    }

    fn check_xml_input(&mut self, line: u64, safe: bool, args: &[AbstractValue]) {
        let source = match args.first() {
            Some(source) if !safe => source.clone(),
            _ => AbstractValue::Sanitized(CWE_MASK_XXE),
        };
        self.record_sink_args(line, CWE_MASK_XXE, std::slice::from_ref(&source));
        if source.is_tainted_for(CWE_MASK_XXE) {
            self.report(
                line,
                "CWE-611",
                "otto.verifier.java.xml-input-xxe",
                "Untrusted XML reaches a parser that resolves external entities.",
            );
        }
    }

    /// `lookup("java:comp/env/" + x)` stays in the local name space: a name is only a URL when its
    /// scheme comes first.
    fn is_local_name(&self, hit: &FrameworkSinkHit, nodes: &[Node<'a>], env: &Env) -> bool {
        let SinkArgScope::Index(i) = hit.scope else {
            return false;
        };
        nodes
            .get(i)
            .and_then(|n| self.leading_const_str_prefix(*n, env, 0))
            .is_some_and(|(prefix, _)| {
                let scheme = prefix.split('/').next().unwrap_or("");
                prefix.starts_with("java:") || (prefix.contains('/') && !scheme.contains(':'))
            })
    }

    pub(super) fn check_typed_constructor(
        &mut self,
        line: u64,
        class: &str,
        arg_list: Option<Node<'a>>,
        args: &[AbstractValue],
        env: &Env,
    ) -> bool {
        if class == "ModelAndView" {
            self.check_view_argument(arg_list, env);
            return true;
        }
        // `new UrlResource(path.toUri())` opens a file.
        let of_file = arg_list
            .and_then(|al| al.named_child(0))
            .is_some_and(|n| self.text(n).ends_with(".toUri()"));
        if class == "UrlResource" && of_file {
            self.record_sink_args(line, CWE_MASK_PATH, args);
            if args[0].is_tainted_for(CWE_MASK_PATH) {
                self.report(
                    line,
                    "CWE-22",
                    "otto.verifier.java.file-helper-path",
                    "Tainted path is opened as a Spring resource.",
                );
            }
            return true;
        }
        let Some(hit) = match_typed_constructor(self.source, class, args) else {
            return false;
        };
        self.record_framework_sink_hit(line, hit, None, arg_list, args, env);
        true
    }

    /// `env.put(Context.PROVIDER_URL, x)`: the server JNDI loads objects from.
    pub(super) fn check_jndi_environment(
        &mut self,
        line: u64,
        method: &str,
        arg_list: Option<Node<'a>>,
        args: &[AbstractValue],
    ) {
        if self.depth > 0 || !matches!(method, "put" | "setProperty") {
            return;
        }
        let [_, url] = args else {
            return;
        };
        let key = arg_list
            .and_then(|al| al.named_child(0))
            .map_or("", |n| self.text(n));
        let is_url = key.ends_with("Context.PROVIDER_URL") || key == "\"java.naming.provider.url\"";
        if is_url && url.is_any_tainted() {
            self.report(
                line,
                "CWE-74",
                "otto.verifier.java.jndi-provider-url",
                "Untrusted URL selects the server JNDI loads objects from.",
            );
        }
    }

    /// Reading into a buffer, and setters on objects that carry their settings to a later call.
    pub(super) fn note_filled_arguments(
        &mut self,
        object: Node<'a>,
        class: Option<&str>,
        method: &str,
        arg_list: Option<Node<'a>>,
        args: &[AbstractValue],
        env: &mut Env,
    ) {
        if matches!(method, "read" | "readFully" | "readNBytes") && !args.is_empty() {
            let buffer = arg_list
                .and_then(|al| al.named_child(0))
                .filter(|b| b.kind() == "identifier");
            if let Some(buffer) = buffer {
                if self.eval_expr(object, env).is_any_tainted() {
                    let name = self.text(buffer).to_owned();
                    env.lists
                        .insert(name.clone(), ListState::Opaque(AbstractValue::Tainted));
                    env.vars.insert(name, AbstractValue::Tainted);
                }
            }
        }
        let is_holder = class.is_some_and(|c| HOLDER_CLASSES.contains(&c));
        let is_setter = method.starts_with("set") || method.starts_with("add");
        if is_holder && is_setter && object.kind() == "identifier" {
            // `addSource(name, code)`: only the last argument is code.
            if args
                .last()
                .is_some_and(|v| v.is_tainted_for(CWE_MASK_LDAPI))
            {
                env.vars
                    .insert(self.text(object).to_owned(), AbstractValue::Tainted);
            }
        }
    }

    /// `dir.getCanonicalPath()` as text, directly or through a variable that is set once.
    fn is_canonical_text(&self, node: Node<'a>) -> bool {
        let text = self.text(node);
        if node.kind() == "method_invocation" {
            return node.child_by_field_name("name").map(|n| self.text(n))
                == Some("getCanonicalPath");
        }
        if node.kind() == "parenthesized_expression" {
            return node
                .named_child(0)
                .is_some_and(|inner| self.is_canonical_text(inner));
        }
        node.kind() == "identifier"
            && enclosing_method(node).is_some_and(|m| {
                let assigned = self
                    .text(m)
                    .split(text)
                    .skip(1)
                    .filter(|rest| {
                        let rest = rest.trim_start();
                        rest.starts_with("+=") || (rest.starts_with('=') && !rest.starts_with("=="))
                    })
                    .count();
                assigned == 1
            })
            && self
                .nearest_value(node)
                .is_some_and(|v| v.kind() == "method_invocation" && self.is_canonical_text(v))
    }

    /// `child.getCanonicalPath().startsWith(dir.getCanonicalPath())` also accepts `/srv/up-other`
    /// for the folder `/srv/up`.
    fn check_folder_prefix(&mut self, line: u64, folder: Node<'a>, args: &[AbstractValue]) {
        let Some(call) = folder.parent().and_then(|al| al.parent()) else {
            return;
        };
        let Some(path) = call.child_by_field_name("object") else {
            return;
        };
        if !self.is_canonical_text(path) {
            return;
        }
        let negated = {
            let mut up = call.parent();
            while up.is_some_and(|p| p.kind() == "parenthesized_expression") {
                up = up.and_then(|p| p.parent());
            }
            up.is_some_and(|p| p.kind() == "unary_expression" && self.text(p).starts_with('!'))
        };
        let open = match args.first() {
            Some(AbstractValue::ConstStr(dir)) => {
                negated && dir.len() > 1 && !dir.ends_with(['/', '\\'])
            }
            _ => self.is_canonical_text(folder),
        };
        if open {
            self.report(
                line,
                "CWE-22",
                "otto.verifier.java.partial-path-traversal",
                "The folder check has no trailing separator, so a sibling folder with the same prefix passes.",
            );
        }
    }
}

#[derive(Default)]
struct ResponseParts<'a> {
    bodies: Vec<Node<'a>>,
    settings: String,
}

/// The target of a `redirect:` or `forward:` view name, and whether it redirects.
fn split_view(text: &str) -> Option<(bool, &str)> {
    if let Some(target) = text.strip_prefix("redirect:") {
        return Some((true, target));
    }
    text.strip_prefix("forward:").map(|target| (false, target))
}

/// How many arguments of an LDAP search are the base, options and filter. The rest are names of
/// attributes to return.
pub(super) fn search_args(texts: &[&str]) -> usize {
    match texts.iter().position(|t| matches!(*t, "true" | "false")) {
        Some(types_only) => (types_only + 2).min(texts.len()),
        None if texts.len() > 3 => 3,
        None => texts.len(),
    }
}
