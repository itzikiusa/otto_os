//! JavaScript facts from the rest of the file: what a module is called here, messages from other
//! windows, SQL in option objects, and filters that leave the attack behind.

use super::eval::{AbstractValue, Env, SinkObservation, CWE_MASK_CODE, CWE_MASK_SQLI};
use super::polyglot::PolyEvaluator;
use super::polyglot_detectors::is_plain_ident;
use super::url_safety::regex_literal;
use std::borrow::Cow;
use std::collections::HashMap;
use tree_sitter::Node;

/// The name the sink catalog uses for a package.
fn known_module(spec: &str) -> Option<&'static str> {
    Some(match spec.strip_prefix("node:").unwrap_or(spec) {
        "child_process" | "@actions/exec" => "child_process",
        "fs" | "fs/promises" | "fs-extra" | "graceful-fs" | "original-fs" | "mz/fs" => "fs",
        "cross-spawn" | "cross-spawn-async" | "foreground-child" => "crossSpawn",
        "exec" | "exec-async" => "child_process.exec",
        "execa" => "execa",
        "rimraf" => "rimraf",
        "mkdirp" | "make-dir" => "mkdirp",
        "ws" => "WebSocket",
        "escape-html" => "escapeHtml",
        "vm" => "vm",
        "classnames" | "classnames/dedupe" | "classnames/bind" | "clsx" => "clsx",
        "moment" | "dayjs" | "luxon" | "dateformat" | "date-fns" | "date-fns/esm"
        | "date-fns/fp" => "moment",
        "query-string" | "querystringify" | "querystring" | "qs" => "querystring",
        "ansi-to-html" => "ansiToHtml",
        "pify" | "thenify" | "thenify-all" => "promisify",
        other if other.contains("promisify") => "promisify",
        _ => return None,
    })
}

/// Text up to the parenthesis that closes the one `text` starts after, and the text behind it.
fn split_call(text: &str) -> Option<(&str, &str)> {
    let mut depth = 0usize;
    for (at, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => return Some((&text[..at], &text[at + 1..])),
            ')' => depth -= 1,
            _ => {}
        }
    }
    None
}

/// `run` for `const run = promisify(cp.exec)` becomes `child_process.exec`.
fn resolve(text: &str, aliases: &HashMap<String, String>, depth: u8) -> Option<String> {
    if depth > 4 {
        return None;
    }
    let text = text.trim();
    if let Some(rest) = text.strip_prefix("require(") {
        let (spec, rest) = split_call(rest)?;
        let spec = spec.trim().trim_matches(['"', '\'', '`']);
        if let Some(name) = known_module(spec) {
            return finish(&format!("{name}{rest}"), aliases, depth);
        }
        // `require('bluebird').promisify(…)`
        return finish(rest.strip_prefix('.')?, aliases, depth);
    }
    let end = text
        .find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '$')))
        .unwrap_or(text.len());
    match aliases.get(&text[..end]) {
        Some(real) => finish(&format!("{real}{}", &text[end..]), aliases, depth),
        None => finish(text, aliases, depth),
    }
}

fn finish(text: &str, aliases: &HashMap<String, String>, depth: u8) -> Option<String> {
    let promisified = ["promisify(", "promisifyAll(", "withCallback("]
        .iter()
        .find_map(|name| {
            let (before, rest) = text.split_once(name)?;
            before
                .trim_end_matches('.')
                .split('.')
                .all(|part| part.is_empty() || is_plain_ident(part))
                .then_some(rest)
        });
    match promisified {
        Some(rest) => {
            let (inner, rest) = split_call(rest)?;
            // `promisify(cp.exec.bind(cp), options)`
            let inner = inner.split([',']).next().unwrap_or(inner);
            let inner = inner.split(".bind(").next().unwrap_or(inner);
            Some(format!("{}{rest}", resolve(inner, aliases, depth + 1)?))
        }
        None => Some(text.to_owned()),
    }
}

/// Variables bound to a known package or to one of its functions. A name the file binds to two
/// different things is left out.
pub(super) fn module_aliases(source: &str, root: Node<'_>) -> HashMap<String, String> {
    let text = |n: Node<'_>| source.get(n.byte_range()).unwrap_or("").trim();
    let mut bound: Vec<(&str, &str)> = Vec::new();
    let mut found: HashMap<String, String> = HashMap::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        match node.kind() {
            "variable_declarator" => {
                let field = |name| node.child_by_field_name(name).map(text);
                if let (Some(name), Some(value)) = (field("name"), field("value")) {
                    let relevant = value.contains("require(") || value.contains("romisify");
                    if is_plain_ident(name) && value.len() < 200 && relevant {
                        bound.push((name, value));
                    }
                }
            }
            "import_statement" => {
                let module = node
                    .child_by_field_name("source")
                    .and_then(|s| known_module(text(s).trim_matches(['"', '\''])));
                let clause = node
                    .named_child(0)
                    .filter(|clause| clause.kind() == "import_clause");
                if let (Some(module), Some(clause)) = (module, clause) {
                    for part in clause.named_children(&mut clause.walk()) {
                        let name = match part.kind() {
                            "namespace_import" => part.named_child(0).map_or("", text),
                            "identifier" => text(part),
                            _ => continue,
                        };
                        found.insert(name.to_owned(), module.to_owned());
                    }
                }
            }
            _ => {}
        }
        let children: Vec<Node<'_>> = node.named_children(&mut node.walk()).collect();
        stack.extend(children.into_iter().rev());
    }
    let mut unclear = Vec::new();
    for (name, value) in bound {
        let real = resolve(value, &found, 0).filter(|r| r.split('.').all(is_plain_ident));
        match (real, found.get(name)) {
            (Some(real), None) => {
                found.insert(name.to_owned(), real);
            }
            (Some(real), Some(known)) if real == *known => {}
            (None, None) => {}
            _ => unclear.push(name),
        }
    }
    for name in unclear {
        found.remove(name);
    }
    found
}

/// Packages whose option objects carry SQL text.
fn runs_sql(module: &str) -> bool {
    module.contains("aws-sdk")
        || module.contains("mysql")
        || module.contains("mariadb")
        || module.contains("sqlite")
        || matches!(module, "pg" | "pg-promise" | "postgres" | "mssql")
}

/// What a single `replace` misses: the CWE and why.
fn weak_filter(
    pattern: &str,
    with: &str,
    function: &str,
    every: bool,
) -> Option<(&'static str, &'static str)> {
    let with = with.trim();
    let inner = with.get(1..with.len().checked_sub(1)?)?;
    if !with.starts_with(['"', '\'', '`']) {
        return None;
    }
    let regex = regex_literal(pattern);
    // `replaceAll` replaces every match, also of a plain string.
    let global = every
        || pattern
            .rsplit('/')
            .next()
            .is_some_and(|flags| regex.is_some() && flags.contains('g'));
    let text = pattern.trim();
    let body = regex.unwrap_or_else(|| text.get(1..text.len().saturating_sub(1)).unwrap_or(""));
    if let Some(body) = regex.filter(|_| inner.is_empty()) {
        let tag = body.trim_start_matches(['.', '*', '+']);
        if tag.starts_with("<script") || tag.starts_with("<(script") {
            // Plain-text converters that strip all remaining HTML tags afterwards, or SFC source
            // parsers stripping `<script>`/`<style>` blocks from `.svelte`/`.vue` templates, are
            // not HTML sanitizers trying to preserve safe markup.
            let strips_all_tags = function.contains("replace(/<\\/?[")
                || function.contains("replace(/<[^>]+>/g")
                || function.contains("replace(/<[^>]*>/g");
            let parses_sfc_source =
                function.contains(".endsWith('.svelte')") || function.contains(".endsWith('.vue')");
            if !strips_all_tags && !parses_sfc_source {
                return Some((
                    "CWE-79",
                    "Script tags are removed in one pass, so nested ones come back together.",
                ));
            }
        }
        if body.contains(r"on\w+") && body.contains('=') {
            return Some((
                "CWE-79",
                "Event handlers are removed by a pattern that does not match every spelling.",
            ));
        }
        if matches!(body, r"\.\.\/" | r"\/\.\." | r"(\/)?\.\.\/" | r"\.\.[\/\\]") {
            return Some((
                "CWE-22",
                "Parent steps are removed in one pass, so `....//` becomes `../`.",
            ));
        }
    }
    let once = |text: &str| function.matches(&format!("replace({text}")).count() == 1;
    if inner.is_empty() && !global && body == "'" && once(pattern.trim()) {
        return Some((
            "CWE-116",
            "Only the first quote is removed; use a regular expression with the g flag.",
        ));
    }
    let quotes = matches!(
        body,
        "'" | "\"" | "['\"]" | "[\"']" | "(['\"])" | "([\"'])" | "('|\")" | r"\'" | "\\\""
    );
    // `'\\''` starts with a real backslash, `'\'\''` is only two quotes.
    let escapes_quote = quotes && inner.starts_with(r"\\");
    let keeps_backslash = ![
        r"replace(/\\",
        r"replace(/[\\",
        r"replaceAll('\\",
        r#"replaceAll("\\"#,
        r"replace('\\",
        r#"replace("\\"#,
        "JSON.stringify",
    ]
    .iter()
    .any(|handled| function.contains(handled));
    if escapes_quote && global && keeps_backslash {
        return Some((
            "CWE-116",
            "Quotes are escaped but backslashes are not, so `\\'` ends the string.",
        ));
    }
    let escapes_first = !global
        && (escapes_quote || (matches!(body, "<" | ">" | "'" | "\"") && inner.starts_with('&')));
    escapes_first.then_some((
        "CWE-116",
        "Only the first match is escaped; use a regular expression with the g flag.",
    ))
}

impl<'a> PolyEvaluator<'a> {
    pub(super) fn js_real_callee<'t>(&self, callee: &'t str) -> Cow<'t, str> {
        let aliases = &self.file_ctx.js_modules;
        let maybe = callee.starts_with("require(")
            || callee.contains("romisify")
            || aliases.keys().any(|name| callee.starts_with(name.as_str()));
        match maybe.then(|| resolve(callee, aliases, 0)).flatten() {
            Some(real) => Cow::Owned(real),
            None => Cow::Borrowed(callee),
        }
    }

    fn js_sink(
        &mut self,
        node: Node<'a>,
        cwe: &'static str,
        rule: &'static str,
        why: &'static str,
    ) {
        let line = self.line_of(node);
        self.analysis.detected_sinks.push(SinkObservation {
            line,
            cwe,
            rule_id: rule,
            message: why,
        });
    }

    /// `{ sql: 'SELECT …' + x }` for a database package.
    pub(super) fn check_js_query_option(&mut self, pair: Node<'a>, value: &AbstractValue) {
        let key = pair.child_by_field_name("key").map_or("", |k| self.text(k));
        let key = key.trim_matches(['"', '\'']);
        let call = pair
            .parent()
            .and_then(|object| object.parent())
            .and_then(|args| args.parent())
            .filter(|call| call.kind() == "call_expression");
        let callee = call
            .and_then(|call| call.child_by_field_name("function"))
            .map_or("", |f| self.text(f));
        let first = call
            .and_then(|call| call.child_by_field_name("arguments")?.named_child(0))
            .map_or("", |a| self.text(a).trim_matches(['"', '\'', '`']));
        let url = pair
            .child_by_field_name("value")
            .map_or("", |v| self.text(v));
        if let Some(hit) = super::frameworks::js_ts::jquery_url_sink(callee, first, key) {
            if !stays_on_page(url) {
                let line = self.line_of(pair);
                self.record_poly_framework_hit(line, hit, None, std::slice::from_ref(value), true);
            }
            return;
        }
        let method = callee.rsplit('.').next().unwrap_or("");
        if self.check_js_option(pair, method, key, value) {
            return;
        }
        let runs_text = matches!(
            method,
            "query" | "any" | "one" | "none" | "many" | "manyOrNone" | "oneOrNone" | "result"
        );
        if key == "filter"
            && method == "search"
            && self.file_ctx.imports.iter().any(|m| m.contains("ldap"))
            && value.is_tainted_for(super::eval::CWE_MASK_LDAPI)
        {
            self.js_sink(
                pair,
                "CWE-90",
                "otto.verifier.js.ldap-injection",
                "Tainted LDAP filter.",
            );
            return;
        }
        let sql_key = matches!(
            key,
            "sql" | "sqlStatements" | "QueryString" | "QueryStatement" | "Statement" | "Expression"
        ) || (key == "text" && runs_text);
        if sql_key
            && value.is_tainted_for(CWE_MASK_SQLI)
            && self.file_ctx.imports.iter().any(|m| runs_sql(m))
        {
            self.js_sink(
                pair,
                "CWE-89",
                "otto.verifier.js.sql-injection",
                "Tainted SQL text in a query options object.",
            );
        }
    }

    /// `window[name](…)` with a tainted name calls any global function, `eval` included.
    pub(super) fn check_js_dynamic_call(&mut self, callee: Node<'a>, env: &mut Env) {
        if callee.kind() != "subscript_expression" {
            return;
        }
        let object = callee.child_by_field_name("object");
        let global = object
            .is_some_and(|o| matches!(self.text(o), "window" | "globalThis" | "global" | "self"));
        let Some(index) = callee.child_by_field_name("index").filter(|_| global) else {
            return;
        };
        // A fixed part in the name limits what can be called.
        if matches!(index.kind(), "binary_expression" | "template_string") {
            return;
        }
        if self.eval_expr(index, env).is_tainted_for(CWE_MASK_CODE) {
            self.js_sink(
                callee,
                "CWE-94",
                "otto.verifier.js.code-injection",
                "Tainted name selects the global function to call.",
            );
        }
    }

    pub(super) fn check_js_filter(&mut self, callee: Node<'a>, raw: &[&str]) {
        let [pattern, with] = raw else { return };
        let every = self.text(callee).ends_with("replaceAll");
        if self.in_loop() {
            return;
        }
        let before = callee
            .child_by_field_name("object")
            .map_or("", |o| self.text(o));
        let decodes = ["/&lt;/", "/&gt;/", "/&quot;/", "/&apos;/", "/&#39;/"]
            .iter()
            .any(|entity| pattern.starts_with(entity));
        if decodes && before.contains("replace(/&amp;/") {
            let at = callee.child_by_field_name("property").unwrap_or(callee);
            self.js_sink(
                at,
                "CWE-116",
                "otto.verifier.js.incomplete-filter",
                "`&amp;` is decoded first, so `&amp;lt;` is decoded twice; decode it last.",
            );
            return;
        }
        // `const LT = /</g;`, set once in the file.
        let set = format!(" {pattern} = ");
        let known = is_plain_ident(pattern)
            .then(|| self.source.split(set.as_str()))
            .and_then(|mut parts| parts.nth(1).filter(|_| parts.next().is_none()))
            .and_then(|value| value.split([';', '\n']).next())
            .map(|value| value.split(", ").next().unwrap_or(value).trim());
        let pattern = known.filter(|p| p.starts_with('/')).unwrap_or(pattern);
        let entity = ["'&", "\"&", "`&"].iter().any(|e| before.contains(e)) && before.contains(';');
        if pattern == "/&/g" && with.contains("&amp;") && before.contains("replace(") && entity {
            let at = callee.child_by_field_name("property").unwrap_or(callee);
            self.js_sink(
                at,
                "CWE-116",
                "otto.verifier.js.incomplete-filter",
                "`&` is escaped after other characters, so their entities are escaped twice.",
            );
            return;
        }
        if let Some((cwe, why)) = weak_filter(pattern, with, self.fn_text, every) {
            let at = callee.child_by_field_name("property").unwrap_or(callee);
            self.js_sink(at, cwe, "otto.verifier.js.incomplete-filter", why);
        }
    }

    /// `window.addEventListener('message', e => …)`: any page can send `e.data` unless the
    /// listener looks at the origin.
    pub(super) fn seed_js_message(&self, listener: Node<'a>, env: &mut Env) {
        let Some(parent) = listener.parent() else {
            return;
        };
        let registered = match parent.kind() {
            "arguments" => parent.parent().is_some_and(|call| {
                let callee = call
                    .child_by_field_name("function")
                    .map_or("", |n| self.text(n));
                let event = parent.named_child(0).map_or("", |n| self.text(n));
                matches!(
                    callee,
                    "addEventListener"
                        | "window.addEventListener"
                        | "this.addEventListener"
                        | "self.addEventListener"
                ) && event.trim_matches(['"', '\'']) == "message"
            }),
            "assignment_expression" => parent
                .child_by_field_name("left")
                .is_some_and(|left| self.text(left) == "window.onmessage"),
            _ => false,
        };
        if !registered || self.text(listener).contains("origin") {
            return;
        }
        let event = listener.child_by_field_name("parameter").or_else(|| {
            let first = listener.child_by_field_name("parameters")?.named_child(0)?;
            Some(first.child_by_field_name("pattern").unwrap_or(first))
        });
        let Some(event) = event.map(|n| self.text(n)) else {
            return;
        };
        let data = match is_plain_ident(event) {
            true => format!("{event}.data"),
            false if event.replace(' ', "") == "{data}" => "data".to_owned(),
            false => return,
        };
        env.vars.insert(data, AbstractValue::Tainted);
    }

    /// The tag `element` was last created with before `at`: `el = document.createElement('a')`.
    pub(super) fn js_created_tag(&self, element: &str, at: Node<'_>) -> Option<&'a str> {
        if !is_plain_ident(element) {
            return None;
        }
        let start = self.source.find(self.fn_text)?;
        let text = self.source.get(start..at.start_byte())?;
        let tags = text
            .match_indices("document.createElement(")
            .filter_map(|(at, call)| {
                let name = text[..at].trim_end().strip_suffix('=')?.trim_end();
                let own = name.strip_suffix(element)?;
                let whole = !own.ends_with(|c: char| c.is_alphanumeric() || c == '_');
                let tag = split_call(&text[at + call.len()..])?.0;
                whole.then_some(tag.trim().trim_matches(['"', '\'', '`']))
            });
        tags.last()
    }

    /// Options that name a file, a host, HTML or code. True when `key` is one of them.
    fn check_js_option(
        &mut self,
        pair: Node<'a>,
        method: &str,
        key: &str,
        value: &AbstractValue,
    ) -> bool {
        use super::eval::{CWE_MASK_PATH, CWE_MASK_XSS};
        let starts_program = matches!(
            method,
            "exec" | "execSync" | "execFile" | "execFileSync" | "spawn" | "spawnSync" | "execa"
        );
        let (mask, cwe, rule, why) = match (method, key) {
            ("pdf" | "screenshot", "path")
            | ("sendFile" | "sendfile" | "download", "root")
            | ("execa" | "$", "inputFile")
            | ("readPackage" | "readPackageSync" | "readPackageAsync", "cwd") => (
                CWE_MASK_PATH,
                "CWE-22",
                "otto.verifier.js.path-traversal",
                "Tainted path in an options object.",
            ),
            (_, "cwd") if starts_program => (
                CWE_MASK_PATH,
                "CWE-22",
                "otto.verifier.js.path-traversal",
                "A program is started in a tainted folder.",
            ),
            ("axios" | "request" | "got", "url" | "uri" | "baseURL") => (
                super::eval::CWE_MASK_SSRF,
                "CWE-918",
                "otto.verifier.js.ssrf",
                "Tainted URL in the options of an HTTP request.",
            ),
            ("sendMail", "html") => (
                CWE_MASK_XSS,
                "CWE-79",
                "otto.verifier.js.xss",
                "Tainted HTML in an email.",
            ),
            (_, "$where") => (
                CWE_MASK_CODE,
                "CWE-94",
                "otto.verifier.js.code-injection",
                "Tainted JavaScript in a MongoDB $where filter.",
            ),
            _ => return false,
        };
        let text = pair
            .child_by_field_name("value")
            .map_or("", |v| self.text(v));
        let fixed = cwe == "CWE-918" && super::frameworks::js_ts::is_fixed_host_url_expr(text);
        if value.is_tainted_for(mask) && !fixed {
            self.js_sink(pair, cwe, rule, why);
        }
        true
    }

    /// The text of the outermost function around `node`.
    fn js_scope(&self, node: Node<'a>) -> &'a str {
        let mut scope = None;
        let mut next = Some(node);
        while let Some(node) = next {
            if super::polyglot::is_function_node(node.kind()) {
                scope = Some(node);
            }
            next = node.parent();
        }
        scope.map_or(self.source, |s| self.text(s))
    }

    /// `node` can be an object that the client sent: `req.body.name` holds `{"$ne": 1}` when the
    /// client sends JSON. A value that is tested or turned into text holds none.
    fn js_client_object(&self, node: Node<'a>, scope: &str, depth: u8) -> bool {
        if depth > 4 {
            return false;
        }
        match node.kind() {
            "object" => node
                .named_children(&mut node.walk())
                .any(|part| match part.kind() {
                    "pair" => {
                        let key = part.child_by_field_name("key").map_or("", |k| self.text(k));
                        let value = part.child_by_field_name("value");
                        let key = key.trim_matches(['"', '\'']);
                        // `$in`, `$gt` and the like compare with a plain value.
                        let nests = !key.starts_with('$')
                            || matches!(key, "$and" | "$or" | "$nor" | "$not" | "$elemMatch");
                        nests && value.is_some_and(|v| self.js_client_object(v, scope, depth + 1))
                    }
                    "shorthand_property_identifier" => names_client_object(self.text(part), scope),
                    _ => false,
                }),
            "array" => node
                .named_children(&mut node.walk())
                .any(|part| self.js_client_object(part, scope, depth + 1)),
            "identifier" => names_client_object(self.text(node), scope),
            "member_expression" | "call_expression" | "subscript_expression" => {
                is_client_object(self.text(node))
            }
            _ => false,
        }
    }

    /// `User.findOne({ email: req.body.email })` and `res.render('page', req.body)`.
    pub(super) fn check_js_client_object(&mut self, node: Node<'a>, callee: &str, method: &str) {
        let args = node.child_by_field_name("arguments");
        let arg = |i| args.and_then(|a| a.named_child(i));
        if method == "render" && matches!(callee, "res.render" | "response.render") {
            let Some(locals) = arg(1).filter(|a| a.kind() != "object") else {
                return;
            };
            // A single property set from the request can't add options.
            let property = format!("{}.", self.text(locals));
            let scope: Vec<&str> = self
                .js_scope(node)
                .lines()
                .filter(|line| !line.trim_start().starts_with(&property))
                .collect();
            if self.js_client_object(locals, &scope.join("\n"), 0) {
                self.js_sink(
                    node,
                    "CWE-73",
                    "otto.verifier.js.template-options",
                    "The client can set template engine options, such as the layout file.",
                );
            }
            return;
        }
        let filter = match method {
            "find" | "findOne" | "findOneAndDelete" | "findOneAndRemove" | "findOneAndUpdate"
            | "findOneAndReplace" | "count" | "countDocuments" | "deleteOne" | "deleteMany"
            | "updateOne" | "updateMany" | "update" | "replaceOne" | "remove" | "exists"
            | "where" => arg(0),
            "distinct" => arg(1),
            _ => return,
        };
        let Some(filter) = filter else { return };
        let model = callee.starts_with(char::is_uppercase);
        let mongo = self.file_ctx.imports.iter().any(|m| {
            m.contains("mongo") || m == "marsdb" || m == "monk" || (model && m.contains("model"))
        });
        // Sequelize, TypeORM and Prisma put the filter in `where`.
        let other_orm = self.text(filter).trim_start_matches(['{', ' ', '\n', '\t']);
        let guarded = ["mongo-sanitize", "mongoSanitize", "sanitizeFilter"]
            .iter()
            .any(|known| self.source.contains(known));
        if !mongo || guarded || other_orm.starts_with("where") {
            return;
        }
        if self.js_client_object(filter, self.js_scope(node), 0) {
            self.js_sink(
                node,
                "CWE-943",
                "otto.verifier.js.nosql-injection",
                "The client can send an object with MongoDB operators as a filter value.",
            );
        }
    }

    /// `$(x)` builds elements when `x` starts with `<`, else it only searches.
    pub(super) fn check_js_jquery(&mut self, node: Node<'a>, callee: &str, args: &[AbstractValue]) {
        let builds = matches!(callee, "$" | "jQuery" | "angular.element");
        let [value] = args else { return };
        if !builds
            || !value.is_tainted_for(super::eval::CWE_MASK_XSS)
            || (callee != "angular.element" && self.file_ctx.imports.contains("cheerio"))
        {
            return;
        }
        let arg = node
            .child_by_field_name("arguments")
            .and_then(|a| a.named_child(0));
        if arg.is_some_and(|a| self.can_start_a_tag(a, 0)) {
            self.js_sink(
                node,
                "CWE-79",
                "otto.verifier.js.xss",
                "Tainted text passed to $() is built as HTML when it starts with <.",
            );
        }
    }

    fn can_start_a_tag(&self, node: Node<'a>, depth: u8) -> bool {
        if depth > 6 {
            return false;
        }
        let text = self.text(node);
        let constant = |t: &str| {
            t.trim_matches(['"', '\'', '`'])
                .trim_start()
                .starts_with('<')
        };
        let field = |n: Node<'a>, name| n.child_by_field_name(name);
        match node.kind() {
            "string" | "string_fragment" => constant(text),
            "parenthesized_expression" => node
                .named_child(0)
                .is_some_and(|n| self.can_start_a_tag(n, depth + 1)),
            "template_string" | "template_substitution" => node
                .named_child(0)
                .is_some_and(|n| self.can_start_a_tag(n, depth + 1)),
            "binary_expression" => {
                field(node, "left").is_some_and(|n| self.can_start_a_tag(n, depth + 1))
            }
            "identifier" => {
                let scope = self.js_scope(node);
                ![" = ", "="].iter().any(|eq| {
                    scope
                        .match_indices(&format!("{text}{eq}"))
                        .filter_map(|(at, m)| scope[at + m.len()..].split([';', '\n']).next())
                        .any(|value| is_page_url(value) || value.starts_with(['"', '\'', '`']))
                })
            }
            "call_expression" => {
                let callee = field(node, "function");
                let method = callee.and_then(|c| field(c, "property"));
                let object = callee.and_then(|c| field(c, "object"));
                let first = field(node, "arguments").and_then(|a| a.named_child(0));
                let first = first.map_or("", |a| self.text(a));
                // These keep the first character.
                let keeps = match method.map_or("", |m| self.text(m)) {
                    "replace" => first.starts_with(['"', '\'']) && !first.contains(['#', '?', '<']),
                    "substring" | "substr" | "slice" => first == "0",
                    "trim" | "toString" | "toLowerCase" => true,
                    _ => false,
                };
                !keeps || object.is_some_and(|o| self.can_start_a_tag(o, depth + 1))
            }
            _ => !is_page_url(text),
        }
    }

    /// Next.js: `router.push(url)` leaves the site for an absolute URL.
    pub(super) fn check_js_router(&mut self, node: Node<'a>, callee: &str, args: &[AbstractValue]) {
        let next = |m: &String| m == "next/router" || m == "next/navigation";
        let Some((router, "push" | "replace")) = callee.rsplit_once('.') else {
            return;
        };
        let known = is_plain_ident(router) && router.to_ascii_lowercase().ends_with("router");
        let to = node
            .child_by_field_name("arguments")
            .and_then(|a| a.named_child(0));
        let same_page = to.is_some_and(|to| self.keeps_route(to));
        let to = to.map_or("", |a| self.text(a));
        if known
            && !same_page
            && !stays_on_page(to)
            && args
                .first()
                .is_some_and(|a| a.is_tainted_for(super::eval::CWE_MASK_REDIRECT))
            && self.file_ctx.imports.iter().any(next)
        {
            self.js_sink(
                node,
                "CWE-79",
                "otto.verifier.js.active-url",
                "Tainted URL is opened by the Next.js router.",
            );
        }
    }

    /// `router.push({ query: { … } })`: without a pathname the route stays as it is.
    fn keeps_route(&self, to: Node<'a>) -> bool {
        to.kind() == "object"
            && to.named_children(&mut to.walk()).all(|part| {
                let key = part
                    .child_by_field_name("key")
                    .map_or("", |key| self.text(key).trim_matches(['"', '\'']));
                let fixed = part
                    .child_by_field_name("value")
                    .is_some_and(|value| value.kind() == "string");
                match key {
                    "pathname" => fixed,
                    "query" | "hash" => true,
                    _ => part.kind() == "comment" || self.text(part) == "query",
                }
            })
    }

    /// `input.items.forEach(item => …)`, `req.json().then(body => …)`: the callback gets input.
    pub(super) fn seed_js_items(&mut self, function: Node<'a>, env: &Env, inner: &mut Env) {
        let args = function.parent().filter(|p| p.kind() == "arguments");
        let callee = args
            .and_then(|a| a.parent())
            .and_then(|c| c.child_by_field_name("function"))
            .filter(|c| c.kind() == "member_expression");
        let Some(callee) = callee else { return };
        let method = callee
            .child_by_field_name("property")
            .map_or("", |m| self.text(m));
        let each = matches!(
            method,
            "forEach" | "map" | "filter" | "some" | "every" | "find" | "flatMap" | "then"
        );
        let first = args.and_then(|a| a.named_child(0));
        let Some(object) = callee
            .child_by_field_name("object")
            .filter(|_| each && first == Some(function))
        else {
            return;
        };
        let param = function.child_by_field_name("parameter").or_else(|| {
            let first = function.child_by_field_name("parameters")?.named_child(0)?;
            Some(first.child_by_field_name("pattern").unwrap_or(first))
        });
        let Some(param) = param.map(|p| self.text(p)).filter(|p| is_plain_ident(p)) else {
            return;
        };
        // `ids.filter(Boolean).map(…)` still goes over the items of `ids`.
        let mut list = object;
        for _ in 0..4 {
            let kept = list
                .child_by_field_name("function")
                .filter(|f| {
                    let name = f
                        .child_by_field_name("property")
                        .map_or("", |m| self.text(m));
                    matches!(name, "filter" | "slice" | "sort" | "reverse")
                })
                .and_then(|f| f.child_by_field_name("object"));
            match kept {
                Some(inside) => list = inside,
                None => break,
            }
        }
        let known = matches!(list.kind(), "identifier" | "member_expression" | "array")
            || (method == "then" && list.kind() == "call_expression");
        // The server picks most fields of an uploaded file; `is_js_foreign_name` knows the others.
        let uploads = self.text(list).ends_with(".files");
        if known && !uploads && self.eval_expr(list, &mut env.clone()).is_unprotected() {
            inner.vars.insert(param.to_owned(), AbstractValue::Tainted);
        }
    }

    /// React Native: `<WebView source={{ html, uri }}>`.
    fn check_js_web_view(&mut self, node: Node<'a>, name: &str, env: &mut Env) {
        let Some(value) = node.named_child(1).and_then(|v| v.named_child(0)) else {
            return;
        };
        let mut parts = vec![(name.to_owned(), value)];
        if name == "source" && value.kind() == "object" {
            parts.clear();
            for pair in value.named_children(&mut value.walk()) {
                let key = pair.child_by_field_name("key").map_or("", |k| self.text(k));
                if let Some(value) = pair.child_by_field_name("value") {
                    parts.push((key.to_owned(), value));
                }
            }
        }
        for (part, value) in parts {
            let (mask, cwe, rule, why) = match part.as_str() {
                "html" => (
                    super::eval::CWE_MASK_XSS,
                    "CWE-79",
                    "otto.verifier.js.xss",
                    "Tainted HTML is shown in a WebView.",
                ),
                "uri" | "url" => (
                    super::eval::CWE_MASK_REDIRECT,
                    "CWE-79",
                    "otto.verifier.js.active-url",
                    "Tainted URL is opened in a WebView.",
                ),
                "injectedJavaScript" | "injectedJavaScriptBeforeContentLoaded" => (
                    CWE_MASK_CODE,
                    "CWE-94",
                    "otto.verifier.js.code-injection",
                    "Tainted JavaScript runs in a WebView.",
                ),
                _ => continue,
            };
            if self.eval_expr(value, env).is_tainted_for(mask) {
                self.js_sink(node, cwe, rule, why);
            }
        }
    }

    /// The text of `new Response(body, { headers })` with the type set on `headers`.
    pub(super) fn with_header_type<'t>(&self, call: &'t str) -> Cow<'t, str> {
        let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$');
        let whole = |&(at, key): &(usize, &str)| {
            !call[..at].ends_with(word) && !call[at + key.len()..].starts_with(word)
        };
        let Some((at, _)) = call.match_indices("headers").filter(whole).last() else {
            return Cow::Borrowed(call);
        };
        let after = call[at + "headers".len()..].trim_start();
        let name = match after.strip_prefix(':') {
            Some(value) => value.trim_start().split(|c| !word(c)).next().unwrap_or(""),
            None => "headers",
        };
        let html = self.fn_text.split(';').any(|statement| {
            let statement = statement.trim();
            let sets = [".set(", ".append("]
                .iter()
                .any(|set| statement.starts_with(&format!("{name}{set}")))
                || statement.contains(&format!("{name} = new Headers("));
            sets && statement.contains("text/html")
                && statement.to_ascii_lowercase().contains("content-type")
        });
        match !name.is_empty() && html {
            true => Cow::Owned(format!("{call} /* text/html */")),
            false => Cow::Borrowed(call),
        }
    }

    /// `<a href={url}>`
    pub(super) fn check_js_url_attribute(&mut self, node: Node<'a>, name: &str, env: &mut Env) {
        let tag = node.parent().and_then(|p| p.child_by_field_name("name"));
        let tag = tag.map_or("", |t| self.text(t));
        if tag == "WebView" {
            self.check_js_web_view(node, name, env);
            return;
        }
        let Some(hit) = super::frameworks::js_ts::jsx_url_sink(tag, name) else {
            return;
        };
        let value = node.named_child(1).and_then(|v| v.named_child(0));
        if let Some(value) = value.filter(|v| !stays_on_page(self.text(*v))) {
            let v = self.eval_expr(value, env);
            let line = self.line_of(node);
            self.record_poly_framework_hit(line, hit, None, std::slice::from_ref(&v), true);
        }
    }

    /// The template of execa's or zx's `$` starts with an expression, which then picks the program.
    pub(super) fn check_js_shell_template(
        &mut self,
        callee: &str,
        template: Node<'a>,
        env: &mut Env,
    ) {
        let runs = self.file_ctx.imports.contains("execa") || self.file_ctx.imports.contains("zx");
        let named = callee == "$" || callee.starts_with("$(") || callee == "$.sync";
        let first = template
            .named_child(0)
            .filter(|n| n.kind() == "template_substitution")
            .filter(|n| n.start_byte() == template.start_byte() + 1);
        let Some(program) = first
            .and_then(|n| n.named_child(0))
            .filter(|_| runs && named)
        else {
            return;
        };
        if self
            .eval_expr(program, env)
            .is_tainted_for(super::eval::CWE_MASK_CMDI)
        {
            self.js_sink(
                template,
                "CWE-78",
                "otto.verifier.js.command-injection",
                "Tainted value is the program that a shell template runs.",
            );
        }
    }

    /// SAP HANA drivers: `conn.exec(sql)`, `conn.prepare(sql)`.
    pub(super) fn check_js_hana(
        &mut self,
        node: Node<'a>,
        callee: &str,
        args: &[AbstractValue],
        raw: &[&str],
    ) {
        let hana = |m: &String| m == "hdb" || m.starts_with("@sap/hana") || m == "@sap/hdbext";
        let Some((receiver, "exec" | "execute" | "execQuery" | "prepare")) =
            callee.rsplit_once('.')
        else {
            return;
        };
        let statement = receiver.to_ascii_lowercase().contains("stmt")
            || receiver.to_ascii_lowercase().contains("statement");
        let text = raw.first().is_some_and(|a| !a.starts_with(['[', '{', '/']));
        if text
            && !statement
            && !receiver.ends_with('/')
            && args
                .first()
                .is_some_and(|a| a.is_tainted_for(CWE_MASK_SQLI))
            && self.file_ctx.imports.iter().any(hana)
        {
            self.js_sink(
                node,
                "CWE-89",
                "otto.verifier.js.sql-injection",
                "Tainted SQL reaches a SAP HANA client.",
            );
        }
    }

    /// The call with `options` replaced by the object it names, when nothing else touches it.
    pub(super) fn with_option_text<'t>(&self, call: &'t str, raw: &[&str]) -> Cow<'t, str> {
        let Some(name) = raw.last().filter(|a| raw.len() > 1 && is_plain_ident(a)) else {
            return Cow::Borrowed(call);
        };
        let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$');
        let uses: Vec<usize> = self
            .fn_text
            .match_indices(name)
            .map(|(at, _)| at)
            .filter(|at| {
                !self.fn_text[..*at].ends_with(word)
                    && !self.fn_text[at + name.len()..].starts_with(word)
            })
            .collect();
        let touched = uses.iter().any(|at| {
            let after = self.fn_text[at + name.len()..].trim_start();
            after.starts_with(['.', '['])
                || (after.starts_with('=') && !after.starts_with("===")) && at != &uses[0]
        });
        let object = uses.first().and_then(|at| {
            let after = self.fn_text[at + name.len()..].trim_start();
            let value = after.strip_prefix('=')?.trim_start();
            let end = value.starts_with('{').then(|| value.find('}'))??;
            let object = &value[..=end];
            let declared = self.fn_text[..*at].trim_end();
            let declared = ["const", "let", "var"]
                .iter()
                .any(|k| declared.ends_with(k));
            (declared && !object[1..].contains(['{', '(']) && !object.contains("..."))
                .then_some(object)
        });
        match (touched, object, call.rfind(name)) {
            (false, Some(object), Some(at)) => Cow::Owned(format!(
                "{}{object}{}",
                &call[..at],
                &call[at + name.len()..]
            )),
            _ => Cow::Borrowed(call),
        }
    }

    /// `server.registerTool('tail', { inputSchema: … }, async ({ file }) => …)`: a model fills in
    /// the arguments of an MCP tool, often from text somebody else wrote.
    fn seed_js_tool(&mut self, function: Node<'a>, args: Node<'a>, callee: &str, env: &mut Env) {
        let described = args.named_children(&mut args.walk()).any(|a| {
            a.kind() == "object"
                && a.named_children(&mut a.walk()).any(|p| {
                    p.child_by_field_name("key")
                        .is_some_and(|k| self.text(k) == "inputSchema")
                })
        });
        if !described || !callee.to_ascii_lowercase().contains("tool") {
            return;
        }
        let Some(input) = function
            .child_by_field_name("parameters")
            .and_then(|list| list.named_child(0))
        else {
            return;
        };
        let mut names = std::collections::HashSet::new();
        self.collect_pattern_ident_names(input, &mut names);
        for name in names {
            env.vars.insert(name, AbstractValue::Tainted);
        }
        self.tool_input = true;
    }

    /// A Sails action, `module.exports = { inputs: { name: … }, fn: async function (inputs) … }`:
    /// the framework fills `inputs` from the request.
    fn seed_js_action(&self, function: Node<'a>, env: &mut Env) {
        let member = match function.kind() {
            "method_definition" => Some(function),
            _ => function.parent().filter(|p| p.kind() == "pair"),
        };
        let Some(object) = member
            .and_then(|m| m.parent())
            .filter(|o| o.kind() == "object")
        else {
            return;
        };
        let key = |n: Node<'a>| {
            n.child_by_field_name("key")
                .or_else(|| n.child_by_field_name("name"))
                .map_or("", |k| self.text(k))
        };
        let exported = object.parent().is_some_and(|p| {
            p.kind() == "assignment_expression"
                && p.child_by_field_name("left")
                    .is_some_and(|l| self.text(l) == "module.exports")
        });
        let declares_inputs = object
            .named_children(&mut object.walk())
            .any(|n| n.kind() == "pair" && key(n) == "inputs");
        if !exported || !declares_inputs || member.map(key) != Some("fn") {
            return;
        }
        let first = function
            .child_by_field_name("parameters")
            .and_then(|list| list.named_child(0))
            .map_or("", |p| self.text(p));
        if is_plain_ident(first) {
            env.vars.insert(first.to_owned(), AbstractValue::Tainted);
        }
    }

    /// `archive.on('entry', (entry) => …)`: names inside an archive are chosen by whoever made it.
    /// `busboy.on('file', (field, file, name) => …)` and `form.parse(req, (err, fields) => …)`
    /// hand over what the client sent.
    pub(super) fn seed_js_callback(&mut self, function: Node<'a>, env: &mut Env) {
        self.seed_js_action(function, env);
        let Some(args) = function.parent().filter(|p| p.kind() == "arguments") else {
            return;
        };
        let callee = args
            .parent()
            .and_then(|c| c.child_by_field_name("function"));
        let callee = callee.map_or("", |c| self.text(c));
        self.seed_js_tool(function, args, callee, env);
        let Some((_, method)) = callee.rsplit_once('.') else {
            return;
        };
        let first = args.named_child(0).map_or("", |a| self.text(a));
        let first = first.trim_matches(['"', '\'', '`']);
        let mut params: Vec<&str> = Vec::new();
        if let Some(only) = function.child_by_field_name("parameter") {
            params.push(self.text(only));
        } else if let Some(list) = function.child_by_field_name("parameters") {
            for p in list.named_children(&mut list.walk()) {
                params.push(self.text(p.child_by_field_name("pattern").unwrap_or(p)));
            }
        }
        // `({ query }, res) => …`
        let request = function
            .child_by_field_name("parameters")
            .and_then(|list| list.named_child(0))
            .map(|p| p.child_by_field_name("pattern").unwrap_or(p))
            .filter(|p| p.kind() == "object_pattern");
        if let (Some(request), Some(&("res" | "response"))) = (request, params.get(1)) {
            for part in request.named_children(&mut request.walk()) {
                let (key, name) = match part.kind() {
                    "pair_pattern" => (
                        part.child_by_field_name("key"),
                        part.child_by_field_name("value"),
                    ),
                    _ => (Some(part), Some(part)),
                };
                let (key, name) = (key.map(|k| self.text(k)), name.map(|n| self.text(n)));
                if let (Some("query" | "body" | "params" | "headers" | "cookies"), Some(name)) =
                    (key, name.filter(|n| is_plain_ident(n)))
                {
                    env.vars.insert(name.to_owned(), AbstractValue::Tainted);
                }
            }
        }
        let mut taint = |name: Option<&&str>| {
            if let Some(name) = name.filter(|n| is_plain_ident(n)) {
                env.vars.insert((*name).to_owned(), AbstractValue::Tainted);
            }
        };
        let imports = &self.file_ctx.imports;
        match (method, first) {
            ("parse", "req" | "request") if params.len() == 3 => taint(params.get(1)),
            ("on", "field" | "file") if imports.contains("busboy") => {
                taint(params.first());
                taint(params.get(if first == "field" { 1 } else { 2 }));
            }
            // `route.get('/users/:name', (context, name) => …)`
            (_, path) if path.contains("/:") && imports.contains("koa-route") => {
                params.iter().skip(1).for_each(|name| taint(Some(name)));
            }
            ("on", "entry") if imports.iter().any(|m| reads_archives(m)) => {
                let Some(entry) = params.first().filter(|n| is_plain_ident(n)) else {
                    return;
                };
                let names: Vec<String> = ["path", "fileName", "name", "linkname"]
                    .iter()
                    .map(|field| format!("{entry}.{field}"))
                    .collect();
                if !is_name_checked(self.text(function), &names) {
                    for name in names {
                        env.vars.insert(name, AbstractValue::Tainted);
                    }
                }
            }
            _ => {}
        }
    }

    /// `file.originalname` (multer) and `entry.entryName` (adm-zip) hold a name chosen elsewhere.
    pub(super) fn is_js_foreign_name(&self, member: &str) -> bool {
        let imports = &self.file_ctx.imports;
        // Anyone who can open an issue or a pull request writes these.
        let workflow = member.contains("context.payload.")
            && ["title", "body", "ref", "label", "message", "email"]
                .iter()
                .any(|field| member.rsplit('.').next() == Some(field))
            && imports.contains("@actions/github");
        workflow
            || (member.ends_with(".originalname") && imports.contains("multer"))
            // `form.on('part', part => …)`
            || (member == "part.filename"
                && (imports.contains("multiparty") || imports.contains("dicer")))
            || (member.ends_with(".entryName")
                && imports.contains("adm-zip")
                && !is_name_checked(self.fn_text, &[member.to_owned()]))
    }
}

/// `x.replace(/&/g, '&amp;').replace(/</g, '&lt;')…`: every character that can leave HTML text
/// or a quoted attribute is replaced.
pub(super) fn escapes_html(
    call: Node<'_>,
    source: &str,
    patterns: &HashMap<String, String>,
) -> bool {
    let text = |n: Node<'_>| source.get(n.byte_range()).unwrap_or("").trim();
    let mut escaped = [false; 3];
    let mut next = Some(call);
    while let Some(call) = next.filter(|c| c.kind() == "call_expression") {
        let Some(callee) = call.child_by_field_name("function") else {
            break;
        };
        let method = callee.child_by_field_name("property");
        if method.map_or("", |m| text(m)) != "replace" {
            break;
        }
        let args = call.child_by_field_name("arguments");
        let arg = |i| args.and_then(|a| a.named_child(i));
        let (Some(pattern), Some(with)) = (arg(0), arg(1)) else {
            break;
        };
        let known = patterns.get(text(pattern));
        let literal = text(pattern);
        let global =
            literal.starts_with('/') && literal.rsplit('/').next().is_some_and(|f| f.contains('g'));
        // A later step must not bring a character back.
        let entity = html_replacement(with, source);
        if entity.is_none() {
            return false;
        }
        if let (Some(body), true, None) = (regex_literal(literal), global, known) {
            let class = body.strip_prefix('[').and_then(|b| b.strip_suffix(']'));
            let class = class.filter(|c| !c.starts_with('^'));
            for (seen, c) in escaped.iter_mut().zip(['<', '"', '\'']) {
                *seen |= class.map_or(body.trim_start_matches('\\').eq(&c.to_string()), |set| {
                    set.contains(c)
                });
            }
        }
        next = callee.child_by_field_name("object");
    }
    // Without `'` it is still enough for a file that puts no value between such quotes.
    let between = ["='${", "='\" +"].iter().any(|q| source.contains(*q));
    escaped[0] && escaped[1] && (escaped[2] || !between)
}

/// The replacement is an entity, plain text, `c => MAP[c]` with a map of entities, or a
/// `c => \`&#${code};\`` that writes the number of the character.
fn html_replacement(with: Node<'_>, source: &str) -> Option<()> {
    let harmless = |text: &str| {
        let entity = text.starts_with('&') && text.ends_with(';') && text.len() > 3;
        let plain = text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ' '));
        entity && !text[1..].contains(['&', '<', '"', '\'', '$']) || plain
    };
    let text = source.get(with.byte_range())?.trim();
    if with.kind() == "string" {
        return harmless(text.get(1..text.len() - 1)?).then_some(());
    }
    let (param, body) = text.split_once("=>")?;
    if body.trim().starts_with("`&#${") && body.trim().ends_with("};`") {
        return Some(());
    }
    let param = param.trim().trim_matches(['(', ')']).trim();
    let map = body.trim().strip_suffix(&format!("[{param}]"))?;
    if !is_plain_ident(map) || !is_plain_ident(param) {
        return None;
    }
    let at = source.find(&format!("const {map} = {{"))?;
    let object = &source[at..];
    let object = &object[object.find('{')? + 1..object.find('}')?];
    object
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .all(|entry| {
            let value = entry.rsplit(": ").next().unwrap_or("").trim();
            value.len() > 2 && harmless(&value[1..value.len() - 1])
        })
        .then_some(())
}

pub(super) fn is_shell_quoter(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    name.contains("shell") && (name.contains("quote") || name.contains("escape"))
}

/// A function that only returns escaped HTML or fixed text, by name.
pub(super) fn html_escaper(
    node: Node<'_>,
    source: &str,
    patterns: &HashMap<String, String>,
) -> Option<String> {
    let text = |n: Node<'_>| source.get(n.byte_range()).unwrap_or("").trim();
    let function = match node.kind() {
        "variable_declarator" => node.child_by_field_name("value")?,
        _ => node,
    };
    let body = function.child_by_field_name("body")?;
    let name = text(node.child_by_field_name("name")?);
    if body.kind() != "statement_block" {
        return escapes_html(body, source, patterns).then(|| name.to_owned());
    }
    let mut escaped = false;
    let mut stack = vec![body];
    while let Some(next) = stack.pop() {
        if next.kind() == "return_statement" {
            let value = next.named_child(0)?;
            let safe = escapes_html(value, source, patterns);
            if !safe && !is_constant(value) {
                return None;
            }
            escaped |= safe;
        } else if !super::polyglot::is_function_node(next.kind()) {
            stack.extend(next.named_children(&mut next.walk()));
        }
    }
    escaped.then(|| name.to_owned())
}

/// A file system package. A name imported from any other one only looks like a file function.
pub(super) fn touches_files(spec: &str) -> bool {
    spec.contains("fs") || matches!(known_module(spec), Some("mkdirp" | "rimraf"))
}

/// The names `import { a, b as c } from '…'` binds.
pub(super) fn imported_names(
    source: &str,
    import: Node<'_>,
    names: &mut std::collections::HashSet<String>,
) {
    let mut stack = vec![import];
    while let Some(node) = stack.pop() {
        if node.kind() == "import_specifier" {
            let bound = node
                .child_by_field_name("alias")
                .or_else(|| node.child_by_field_name("name"));
            names.extend(
                bound
                    .and_then(|n| source.get(n.byte_range()))
                    .map(str::to_owned),
            );
        } else {
            stack.extend(node.named_children(&mut node.walk()));
        }
    }
}

/// `location.hash` and `location.search` start with `#` or `?`, so as a URL they stay here.
fn stays_on_page(url: &str) -> bool {
    url.ends_with("location.hash") || url.ends_with("location.search")
}

/// `https://${req.hostname}${req.url}`: the site itself, as an `http` to `https` redirect uses it.
/// A page of another site can't choose the `Host` header that the browser sends.
pub(super) fn is_own_address(text: &str) -> bool {
    let plain: String = text
        .chars()
        .filter(|c| !matches!(c, '`' | '\'' | '"' | '$' | '{' | '}' | '+') && !c.is_whitespace())
        .collect();
    let after = |text: &str, starts: &[&str]| {
        starts
            .iter()
            .find_map(|start| text.strip_prefix(start).map(str::to_owned))
    };
    if is_encoded_name(&plain) {
        return true;
    }
    let schemes = ["https://", "http://", "req.protocol://", "ctx.protocol://"];
    let host = after(&plain, &schemes);
    let hosts = [
        "req.hostname",
        "req.headers.host",
        "req.get(host)",
        "req.header(host)",
        "ctx.hostname",
        "ctx.host",
        "ctx.headers.host",
        "ctx.request.host",
    ];
    let paths = [
        "",
        "req.url",
        "req.originalUrl",
        "ctx.url",
        "ctx.path",
        "ctx.originalUrl",
    ];
    host.map(|host| {
        host.strip_prefix("www.")
            .map_or(host.clone(), str::to_owned)
    })
    .and_then(|host| after(&host, &hosts))
    .is_some_and(|rest| rest.starts_with('/') || paths.contains(&rest.as_str()))
}

/// `encodeURIComponent(name) + url.search`: encoded text holds no `:` or `/`, so it names a page
/// next to this one. `text` comes without quotes and `+`.
fn is_encoded_name(text: &str) -> bool {
    let Some(inside) = text.strip_prefix("encodeURIComponent(") else {
        return false;
    };
    let Some(rest) = after_arguments(inside) else {
        return false;
    };
    // `url.search` and `new URL(…).search` are empty or start with `?`.
    let url = rest.strip_suffix(".search").unwrap_or("");
    let built = url.strip_prefix("newURL(").and_then(after_arguments);
    rest.starts_with(['?', '#']) || is_plain_ident(url) || built == Some("")
}

/// The text behind the `)` that closes the arguments `text` starts with.
fn after_arguments(text: &str) -> Option<&str> {
    let mut depth = 1i32;
    let end = text.find(|c: char| {
        depth += i32::from(c == '(') - i32::from(c == ')');
        depth == 0
    })?;
    text.get(end + 1..)
}

/// `${location.href}p/${x}`: text added to the address of this page stays on this site.
pub(super) fn starts_with_page_url(template: &str) -> bool {
    ["window.", "document.", "self.", ""].iter().any(|owner| {
        template
            .strip_prefix("`${")
            .and_then(|t| t.strip_prefix(owner))
            .is_some_and(|t| t.starts_with("location.href}") || t.starts_with("location.origin}/"))
    })
}

/// The page's own address or a part of it that starts with `#` or `?`.
fn is_page_url(text: &str) -> bool {
    let text = text.trim();
    stays_on_page(text) || text.ends_with("location") || text.ends_with("location.href")
}

/// `req.body`, `req.query.name`, `JSON.parse(req.body.x)`, with a default or not.
fn is_client_object(text: &str) -> bool {
    let text = text.trim().trim_end_matches(';');
    if let Some(parsed) = text.strip_prefix("JSON.parse(") {
        return parsed.starts_with("req.") || parsed.starts_with("ctx.");
    }
    const ROOTS: &[&str] = &[
        "req.body",
        "req.query",
        "request.body",
        "request.query",
        "ctx.query",
        "ctx.request.body",
        "ctx.request.query",
    ];
    let Some(rest) = ROOTS.iter().find_map(|root| text.strip_prefix(root)) else {
        return false;
    };
    let end = rest
        .find(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '.' | '?')))
        .unwrap_or(rest.len());
    let after = rest[end..].trim_start();
    (rest.is_empty() || rest.starts_with(['.', '?', ' ', ',', ')', ';']))
        && (after.is_empty() || after.starts_with("||") || after.starts_with([',', ';']))
}

/// `name` is bound to such an object in `scope`, or has one as a property, and nothing in
/// `scope` tests it.
fn names_client_object(name: &str, scope: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$');
    let mentions = |text: &str| {
        text.match_indices(name).any(|(at, _)| {
            !text[..at].ends_with(word) && !text[at + name.len()..].starts_with(word)
        })
    };
    let tested = scope.match_indices(&format!("({name}")).any(|(at, _)| {
        let callee = scope[..at].rsplit(|c| !word(c)).next().unwrap_or("");
        callee == "test"
            || callee
                .strip_prefix("is")
                .is_some_and(|rest| rest.starts_with(char::is_uppercase))
    });
    // Only text has these, for an object the call throws.
    let text = ["trim()", "toLowerCase()", "toUpperCase()"]
        .iter()
        .any(|call| scope.contains(&format!("{name} = {name}.{call}")));
    let made_text = text || scope.contains(&format!("{name} = String({name})"));
    if tested || made_text || scope.contains(&format!("typeof {name}")) {
        return false;
    }
    scope.lines().any(|line| {
        let Some((left, right)) = line.split_once(" = ") else {
            return false;
        };
        let left = left.trim();
        let bound = left.strip_suffix(name).is_some_and(|l| !l.ends_with(word))
            || left.starts_with(&format!("{name}."))
            || (left.ends_with('}') && mentions(left));
        bound && is_client_object(right)
    })
}

fn reads_archives(module: &str) -> bool {
    matches!(
        module,
        "unzip" | "unzipper" | "unzip-stream" | "yauzl" | "tar-stream" | "tar" | "node-stream-zip"
    )
}

/// An `if` compares one of `names`, or a value made from it, or hands it to a check of its own.
/// Without knowing the check, the name counts as neither input nor safe. Asking whether an entry
/// is a folder checks nothing.
fn is_name_checked(body: &str, names: &[String]) -> bool {
    let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$');
    let mentions = |text: &str, known: &[String]| {
        known.iter().any(|k| {
            text.match_indices(k.as_str()).any(|(at, _)| {
                !text[..at].ends_with(word) && !text[at + k.len()..].starts_with(word)
            })
        })
    };
    let mut known = names.to_vec();
    for line in body.lines().map(str::trim) {
        let condition = line.find("if (").or_else(|| line.find("if("));
        if let Some(condition) = condition.map(|at| &line[at..]) {
            let folder = condition.contains(r"/\/$/") || condition.contains("endsWith('/')");
            if mentions(condition, &known) && condition.matches('(').count() > 1 && !folder {
                return true;
            }
        }
        if let Some((left, right)) = line.split_once("= ") {
            if mentions(right, &known) {
                let left = left.trim_end();
                known.extend(
                    left.rsplit(|c| !word(c))
                        .next()
                        .filter(|n| !n.is_empty())
                        .map(str::to_owned),
                );
            }
        }
    }
    false
}

/// Parts of a token that say how to check it or how long it lasts, and nothing about its owner.
fn is_token_fact(part: &str) -> bool {
    matches!(
        part.trim(),
        "exp" | "iat" | "nbf" | "iss" | "aud" | "header" | "alg" | "kid"
    )
}

/// `call` decodes a token that the server got from the provider itself, or one that `function` only
/// reads for such parts, as to refresh it in time or to find the key that checks it.
pub(super) fn reads_only_token_facts(function: &str, call: &str) -> bool {
    if call
        .split_once("decode(")
        .is_some_and(|(_, arg)| is_held_token(arg))
    {
        return true;
    }
    // `function` can be a whole file with the same call in it twice. Both texts are parts of the
    // source, so where they start tells which one this is.
    let at = (call.as_ptr() as usize).wrapping_sub(function.as_ptr() as usize);
    if function
        .get(at..)
        .is_some_and(|rest| rest.starts_with(call))
    {
        return decodes_token_facts(rest_of_block(function, at), at);
    }
    let mut calls = function.match_indices(call).peekable();
    calls.peek().is_some()
        && calls.all(|(at, _)| decodes_token_facts(rest_of_block(function, at), at))
}

/// `tokenset.id_token`, `user.refreshToken`: the answer of the provider or a stored account.
fn is_held_token(arg: &str) -> bool {
    let end = |c: char| !(c.is_alphanumeric() || matches!(c, '_' | '$' | '.' | '?'));
    let path = arg.split(end).next().unwrap_or("");
    let mut names: Vec<&str> = path.split('.').map(|n| n.trim_end_matches('?')).collect();
    let last = names.pop().unwrap_or("").to_ascii_lowercase();
    let sent = ["body", "query", "params", "headers", "cookies"];
    let owners = ["tokenset", "tokenresponse", "user", "account", "session"];
    last.ends_with("token")
        && !names.iter().any(|n| sent.contains(n))
        && names
            .iter()
            .any(|n| owners.contains(&n.to_ascii_lowercase().as_str()))
}

/// `text` up to the end of the block that holds the line of `at`.
fn rest_of_block(text: &str, at: usize) -> &str {
    let indent = |line: &str| line.len() - line.trim_start().len();
    let start = text[..at].rfind('\n').map_or(0, |n| n + 1);
    let depth = indent(&text[start..]);
    let mut end = start;
    for line in text[start..].split_inclusive('\n') {
        if !line.trim().is_empty() && indent(line) < depth {
            break;
        }
        end += line.len();
    }
    &text[..end]
}

fn decodes_token_facts(function: &str, at: usize) -> bool {
    let line = function[..at].rsplit(['\n', ';']).next().unwrap_or("");
    let Some((target, "")) = line.rsplit_once('=').map(|(l, r)| (l, r.trim())) else {
        return false;
    };
    let target = ["const ", "let ", "var "]
        .iter()
        .find_map(|word| target.trim_start().strip_prefix(word))
        .unwrap_or(target)
        .trim();
    if let Some(parts) = target.strip_prefix('{') {
        let parts = parts.split('}').next().unwrap_or("");
        return parts
            .split(',')
            .all(|part| is_token_fact(part.split(':').next().unwrap_or("")));
    }
    let name = target.split(':').next().unwrap_or("").trim();
    let word = |c: char| c.is_alphanumeric() || matches!(c, '_' | '$');
    let mut uses = 0;
    for (at, _) in function[at..].match_indices(name).map(|(n, t)| (n + at, t)) {
        let (before, after) = (&function[..at], &function[at + name.len()..]);
        if before.ends_with(word) || before.ends_with('.') || after.starts_with(word) {
            continue;
        }
        // `(token as JwtPayload).exp`
        let after = match after
            .strip_prefix(" as ")
            .and_then(|cast| cast.split_once(')'))
        {
            Some((_, rest)) if before.ends_with('(') => rest,
            _ => after,
        };
        let member = after
            .strip_prefix("?.")
            .or_else(|| after.strip_prefix('.'))
            .map(|rest| rest.split(|c| !word(c)).next().unwrap_or(""));
        let after = after.trim_start();
        let tested = ["&&", "||", "==", "!="]
            .iter()
            .any(|op| after.starts_with(op))
            || before.ends_with('!')
            || before.trim_end().ends_with("typeof")
            || (before.trim_end().ends_with("if (") && after.starts_with(')'));
        if !member.map_or(tested, is_token_fact) {
            return false;
        }
        uses += 1;
    }
    is_plain_ident(name) && uses > 0
}

/// `req.file.path`: where the server stored an upload, under a name that it chose.
pub(super) fn is_upload_location(text: &str) -> bool {
    let Some((owner, part)) = text.rsplit_once('.') else {
        return false;
    };
    let mut names = owner.split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '$')));
    let request = matches!(names.next(), Some("req" | "request" | "ctx"));
    let mut stored = false;
    for name in names {
        match name {
            "body" | "query" | "params" | "headers" | "cookies" => return false,
            "file" | "files" => stored = true,
            _ => {}
        }
    }
    request && stored && matches!(part, "path" | "filepath" | "tempFilePath")
}

/// `file.filepath` in a function that goes through the uploads of a request, and reads no file from
/// its body.
pub(super) fn is_stored_upload(member: Node<'_>, source: &str) -> bool {
    let text = source.get(member.byte_range()).unwrap_or("");
    let stored = text.rsplit_once('.').is_some_and(|(owner, part)| {
        let owner = owner.to_ascii_lowercase();
        let named = ["file", "upload", "attachment"];
        is_plain_ident(&owner)
            && named.iter().any(|word| owner.contains(*word))
            && matches!(part, "path" | "filepath" | "tempFilePath")
    });
    if !stored {
        return false;
    }
    // The outermost function: code at the top of a file is evaluated with the whole file.
    let function = std::iter::successors(member.parent(), |node| node.parent())
        .filter(|node| super::polyglot::is_function_node(node.kind()))
        .last()
        .and_then(|node| source.get(node.byte_range()))
        .unwrap_or("");
    let sent = [".body", ".query", ".params", ".headers"];
    let from_client = |line: &str| {
        line.to_ascii_lowercase().contains("file") && sent.iter().any(|part| line.contains(*part))
    };
    (function.contains(".files") || function.contains("getFiles("))
        && !function.lines().any(from_client)
}

/// Text, numbers, and arrays or objects of them.
pub(super) fn is_constant(node: Node<'_>) -> bool {
    match node.kind() {
        "string" | "number" | "true" | "false" | "null" | "undefined" => true,
        "template_string" | "array" => node
            .named_children(&mut node.walk())
            .all(|part| is_constant(part) || part.kind() == "string_fragment"),
        "object" => node.named_children(&mut node.walk()).all(|part| {
            part.kind() == "pair"
                && part
                    .child_by_field_name("key")
                    .is_some_and(|k| k.kind() != "computed_property_name")
                && part.child_by_field_name("value").is_some_and(is_constant)
        }),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::super::polyglot::{analyze_poly_source, PolyLang};
    use super::*;

    /// Lines with a finding of this rule, for a file with these lines.
    fn hits(rule: &str, lines: &[&str]) -> Vec<u64> {
        let source = lines.join("\n");
        let mut found: Vec<u64> = analyze_poly_source(PolyLang::TypeScript, &source, None, false)
            .expect("parse")
            .iter()
            .flat_map(|(_, analysis)| &analysis.detected_sinks)
            .filter(|sink| sink.rule_id.ends_with(rule))
            .map(|sink| sink.line)
            .collect();
        found.sort_unstable();
        found.dedup();
        found
    }

    #[test]
    fn escaping_the_backslash_first_makes_a_filter_complete() {
        let file = [
            "function quote(text) {",
            "  return text.replaceAll(\"\\\\\", \"\\\\\\\\\").replaceAll(\"'\", \"\\\\'\");",
            "}",
            "function half(text) {",
            "  return text.replaceAll(\"'\", \"\\\\'\");",
            "}",
        ];
        assert_eq!(hits("incomplete-filter", &file), [5]);
    }

    #[test]
    fn a_route_object_without_a_free_path_stays_on_the_page() {
        let page = [
            "import { useRouter } from 'next/router';",
            "export function Page() {",
            "  const router = useRouter();",
            "  const tab = window.location.hash.slice(1);",
            "  router.push({ query: { ...router.query, tab } });",
            "  router.push({ pathname: '/list', query: { tab } });",
            "  router.push({ pathname: tab, query: {} });",
            "  router.push(tab);",
            "}",
        ];
        assert_eq!(hits("active-url", &page), [7, 8]);
    }

    #[test]
    fn one_property_from_the_request_sets_no_template_options() {
        let app = [
            "app.get('/x', async (req, res) => {",
            "  const data = await topics.load(req.params.id);",
            "  data.page = req.query.page;",
            "  data.query = req.query;",
            "  res.render('topic', data);",
            "  const all = req.query;",
            "  res.render('topic', all);",
            "});",
        ];
        assert_eq!(hits("template-options", &app), [7]);
    }

    #[test]
    fn a_token_read_for_its_expiry_needs_no_check() {
        let file = |lines: &[&str]| {
            let mut all = vec!["import jwt from 'jsonwebtoken';", "function read(token) {"];
            all.extend(lines);
            all.push("}");
            hits("jwt-unverified-decode", &all)
        };
        for good in [
            &[
                "  const decoded = jwt.decode(token);",
                "  if (decoded && typeof decoded === 'object') return decoded.exp;",
            ][..],
            &[
                "  const token2 = jwt.decode(token, { complete: true });",
                "  if (!token2) throw new Error('no token');",
                "  return token2?.header;",
            ],
            &[
                "  const { exp, iat: from } = jwt.decode(token);",
                "  return exp - from;",
            ],
            &[
                "  const header = jwt.decode(token, { complete: false });",
                "  if (header && typeof header !== 'string') {",
                "    return (header as JwtPayload).exp;",
                "  }",
            ],
            &["  return jwt.decode(tokenset.id_token);"],
            &["  return jwt.decode(req.user.ssoToken).sub;"],
        ] {
            assert!(file(good).is_empty(), "{good:?}");
        }
        for open in [
            &["  const user = jwt.decode(token);", "  return user.email;"][..],
            &[
                "  const user = jwt.decode(token);",
                "  return load(user.exp, user);",
            ],
            &[
                "  const { exp, sub } = jwt.decode(token);",
                "  return load(sub);",
            ],
            &["  return jwt.decode(token);"],
            &["  return jwt.decode(req.body.user.token);"],
            &[
                "  const header = jwt.decode(token);",
                "  return (header as JwtPayload).sub;",
            ],
        ] {
            assert_eq!(file(open), [3], "{open:?}");
        }
    }

    #[test]
    fn each_decoded_token_is_judged_by_its_own_function() {
        let file = [
            "const jwt = require('jsonwebtoken');",
            "const expired = (token) => {",
            "  const decoded = jwt.decode(token);",
            "  return !decoded || decoded.exp < now();",
            "};",
            "const owner = (token) => {",
            "  const decoded = jwt.decode(token);",
            "  return decoded.sub;",
            "};",
        ];
        assert_eq!(hits("jwt-unverified-decode", &file), [7]);
        let whole = file.join("\n");
        assert!(!reads_only_token_facts(&whole, "jwt.decode(token)"));
        let first = file[..5].join("\n") + "\nconst decoded = other();\nuse(decoded);";
        assert!(reads_only_token_facts(&first, "jwt.decode(token)"));
    }

    #[test]
    fn a_stored_upload_is_not_a_path_from_the_client() {
        let app = [
            "import fs from 'node:fs';",
            "const getFiles = (ctx) => ctx.request.files;",
            "async function clean(ctx) {",
            "  const files = getFiles(ctx);",
            "  if (Array.isArray(files)) {",
            "    await Promise.all(files.map((file) => fs.unlinkSync(file.filepath)));",
            "  }",
            "}",
            "app.post('/x', (req, res) => {",
            "  const { files } = req.body;",
            "  fs.unlinkSync(files.filepath);",
            "});",
        ];
        assert_eq!(hits("path-traversal", &app), [11]);
    }

    #[test]
    fn an_escaper_that_writes_character_codes() {
        let app = |shown: &str| {
            let lines = [
                "const esc = (v) => v.replace(/[&\"<>]/g, (c) => `&#${c.charCodeAt(0)};`);",
                "app.get('/x', (req, res) => {",
                shown,
                "  res.send('<p>' + req.query.a);",
                "});",
            ];
            hits("xss", &lines)
        };
        assert_eq!(app("  res.send(`<p title=\"${esc(req.query.a)}\">`);"), [4]);
        // Nothing escapes the quote that ends this attribute.
        assert_eq!(
            app("  res.send(`<p title='${esc(req.query.a)}'>`);"),
            [3, 4]
        );
    }

    #[test]
    fn a_page_without_scripts_can_show_any_html() {
        let app = [
            "app.get('/x', (req, res) => {",
            "  res.setHeader('Content-Security-Policy', 'sandbox');",
            "  res.send('<b>' + req.query.text);",
            "});",
            "app.get('/y', (req, res) => {",
            "  res.send('<b>' + req.query.text);",
            "});",
        ];
        assert_eq!(hits("xss", &app), [6]);
    }

    #[test]
    fn an_encoded_name_is_a_page_next_to_this_one() {
        assert!(is_own_address("encodeURIComponent(name) + url.search"));
        assert!(is_own_address(
            "encodeURIComponent(name) + new URL(req.url, 'http://a.b').search"
        ));
        assert!(is_own_address("`${encodeURIComponent(f(name))}?a=${b}`"));
        for open in [
            "encodeURIComponent(name) + rest",
            "encodeURIComponent(name) + new URL(a).host + b().search",
            "encodeURIComponent(name)",
            "decodeURIComponent(name) + url.search",
        ] {
            assert!(!is_own_address(open), "{open}");
        }
    }

    #[test]
    fn the_host_of_this_request_with_www_is_this_site() {
        assert!(is_own_address(
            "`https://www.${ctx.headers.host}${ctx.url}`"
        ));
        assert!(is_own_address("'https://' + req.headers.host + req.url"));
        assert!(!is_own_address("`https://www.${ctx.query.host}${ctx.url}`"));
        assert!(!is_own_address("`https://${ctx.host}${ctx.query.next}`"));
    }

    #[test]
    fn text_is_no_filter_with_operators() {
        let app = [
            "import mongoose from 'mongoose';",
            "app.post('/x', async (req, res) => {",
            "  let name = req.body.name;",
            "  name = name.trim();",
            "  await User.findOne({ name });",
            "  const email = req.body.email;",
            "  await User.findOne({ email });",
            "});",
        ];
        assert_eq!(hits("nosql-injection", &app), [7]);
    }

    #[test]
    fn the_server_chooses_where_it_stores_an_upload() {
        let app = [
            "app.post('/x', (req, res) => {",
            "  fs.readFileSync(req.file.path);",
            "  fs.readFileSync(req.files.image?.filepath);",
            "  fs.readFileSync(req.body.file.path);",
            "  fs.readFileSync(req.query.path);",
            "});",
        ];
        assert_eq!(hits("path-traversal", &app), [4, 5]);
    }

    #[test]
    fn keys_that_were_checked_reach_no_prototype() {
        let file = [
            "export function copy(target, source) {",
            "  for (const key of Object.keys(source)) {",
            "    if ((/^pf_/.test(key) || /\\d+$/.test(key)) && !(key in target)) {",
            "      target[key] = copy(target[key], source[key]);",
            "    }",
            "  }",
            "}",
            "export function pick(target, source) {",
            "  for (const key of Object.keys(source)) {",
            "    if (!FIELDS.includes(key)) continue;",
            "    target[key] = pick(target[key], source[key]);",
            "  }",
            "}",
            "export function own(source) {",
            "  for (const key of Object.keys(source)) {",
            "    source[key] = own(source[key]);",
            "  }",
            "}",
            "export function merge(target, source) {",
            "  for (const key of Object.keys(source)) {",
            "    if (/^\\w+$/.test(key)) {",
            "      target[key] = merge(target[key], source[key]);",
            "    }",
            "  }",
            "}",
        ];
        assert_eq!(hits("prototype-pollution", &file), [22]);
    }
}
