//! What a web response holds, and which values the client does not choose.

use super::super::frameworks::literal_text;
use super::*;

/// Marks a guess that came from a lookup, such as a row of a table. Only used for Python.
const RECORD: u32 = 1 << 27;
/// Columns that usually hold text somebody typed in.
const TEXT_FIELDS: &[&str] = &[
    "name",
    "title",
    "text",
    "description",
    "comment",
    "comments",
    "label",
    "content",
    "body",
    "message",
    "email",
];

/// A content type that browsers do not show as a page.
pub(crate) fn is_plain_content_type(value: &str) -> bool {
    super::super::response_type::is_plain_type(value)
}

/// Is `target` the content type of the response in `name`, as in `name.mimetype`?
pub(crate) fn is_type_of(target: &str, name: &str) -> bool {
    let Some(part) = target.trim().strip_prefix(name) else {
        return false;
    };
    let part = part.to_ascii_lowercase().replace('\'', "\"");
    matches!(
        part.as_str(),
        ".mimetype" | ".content_type" | ".headers[\"content-type\"]" | "[\"content-type\"]"
    )
}

/// `db.get_user(id)`: the client chooses which row it gets, not what is in it.
fn is_lookup(method: &str) -> bool {
    const GIVEN: &[&str] = &[
        "path", "file", "filename", "url", "uri", "param", "arg", "form", "input", "query",
        "header", "cookie", "body", "json", "data", "payload", "request", "upload", "value",
        "field", "text", "string", "name",
    ];
    let method = method.to_ascii_lowercase();
    let method = method.trim_start_matches('_');
    if matches!(
        method,
        "first"
            | "one"
            | "one_or_none"
            | "one_or_404"
            | "first_or_404"
            | "get_or_404"
            | "get_object_or_404"
    ) {
        return true;
    }
    // `resolve_file_document` finds a document.
    let method = method.replace("_file_document", "_document");
    let given = method
        .split('_')
        .any(|w| GIVEN.contains(&w.strip_suffix('s').unwrap_or(w)));
    !given
        && ["get_", "find_", "load_", "fetch_", "lookup_", "resolve_"]
            .iter()
            .any(|start| method.starts_with(start))
}

/// Names of request attributes that may hold what the client sent: `json_body`, `accept_header`.
fn names_input(attr: &str) -> bool {
    const INPUT: &[&str] = &[
        "json", "data", "body", "param", "payload", "input", "arg", "query", "text", "post", "get",
        "put", "patch", "delete", "header", "content", "encoding", "cookie", "meta", "file",
        "form", "stream", "raw", "url", "uri", "path", "host", "referer", "referrer", "agent",
        "field", "value", "variable", "message", "accept", "language",
    ];
    attr.chars().any(char::is_uppercase)
        || attr
            .to_ascii_lowercase()
            .split('_')
            .any(|w| INPUT.contains(&w.strip_suffix('s').unwrap_or(w)))
}

/// Marks what the call of `method` returned when it looks like a row of a table.
pub(super) fn mark_record(method: &str, value: AbstractValue) -> AbstractValue {
    if is_guess(&value) && is_lookup(method) {
        value.with_sanitized(RECORD)
    } else if is_guess(&value) && (makes_safe_path(method) || makes_file(method)) {
        value.with_sanitized(CWE_MASK_PATH)
    } else {
        value
    }
}

/// `_store_images(files)`, `export_report(ids)`: gives back what it has just written, so the client
/// did not choose which file that is. `create_file_path(name)` only puts a path together.
fn makes_file(method: &str) -> bool {
    let method = method.to_ascii_lowercase();
    let mut words = method.trim_start_matches('_').split('_');
    let makes = matches!(
        words.next(),
        Some(
            "save"
                | "store"
                | "write"
                | "extract"
                | "download"
                | "export"
                | "render"
                | "generate"
                | "create"
        )
    );
    makes
        && method.contains('_')
        && !words.any(|w| {
            [
                "path",
                "name",
                "filename",
                "url",
                "uri",
                "dir",
                "directory",
                "folder",
                "key",
            ]
            .contains(&w.strip_suffix('s').unwrap_or(w))
        })
}

/// `resolve_allowed_path(root, name)`, `get_safe_path(name)`: a path that was checked on the way.
fn makes_safe_path(method: &str) -> bool {
    let method = method.to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|w| method.contains(w));
    has(&["path"])
        && has(&["allowed", "safe", "secure", "validated", "checked"])
        && !has(&["unsafe", "insecure", "unchecked"])
}

/// `row.is_visible_to(request)`: asks something and changes nothing in the row.
pub(super) fn only_asks(method: &str) -> bool {
    [
        "is_", "has_", "can_", "may_", "allow", "check_", "get_", "verify_",
    ]
    .iter()
    .any(|start| method.starts_with(start))
}

pub(super) fn is_record(value: &AbstractValue) -> bool {
    is_guess(value) && matches!(value, AbstractValue::Sanitized(m) if m & RECORD != 0)
}

/// The path given to `send_file` when it is only the result of a function nobody read. That is as
/// often a file made just now as a path.
pub(super) fn unread_file<'v>(
    method: &str,
    pos: &'v [AbstractValue],
    kw: &'v HashMap<String, AbstractValue>,
) -> Option<&'v AbstractValue> {
    if !matches!(method, "send_file" | "FileResponse") {
        return None;
    }
    pos.first()
        .or_else(|| {
            ["path_or_file", "filename_or_fp", "path"]
                .iter()
                .find_map(|k| kw.get(*k))
        })
        .filter(|v| is_guess(v))
}

/// `x.upper()`: `x`
pub(super) fn without_case_call(text: &str) -> Option<&str> {
    [".upper()", ".lower()", ".casefold()"]
        .iter()
        .find_map(|end| text.trim().strip_suffix(end))
}

/// The name a chain such as `q.filter(a).limit(9)` starts with.
fn start_of(mut node: Node<'_>) -> Option<Node<'_>> {
    for _ in 0..32 {
        node = match node.kind() {
            "identifier" => return Some(node),
            "call" => node.child_by_field_name("function")?,
            "attribute" => node.child_by_field_name("object")?,
            _ => return None,
        };
    }
    None
}

/// What the names of one function are given.
#[derive(Default)]
struct Given<'t> {
    values: HashMap<&'t str, Vec<Node<'t>>>,
    /// What the loop variables run over.
    loops: HashMap<&'t str, Vec<Node<'t>>>,
}

impl<'a> PyEvaluator<'a> {
    /// Markup does no harm in what is sent as plain text.
    pub(super) fn note_plain_response(
        &self,
        call: Node<'a>,
        method: &str,
        pos: &mut [AbstractValue],
        kw: &mut HashMap<String, AbstractValue>,
    ) {
        if self.becomes_plain_response(call, method) {
            for value in pos.iter_mut().chain(kw.values_mut()) {
                *value = value.with_sanitized(CWE_MASK_XSS);
            }
        }
    }

    /// `r = make_response(x)` with `r.mimetype = "text/plain"` before `r` is sent.
    fn becomes_plain_response(&self, call: Node<'a>, method: &str) -> bool {
        if !matches!(method, "make_response" | "Response" | "HttpResponse") {
            return false;
        }
        let Some(assign) = call.parent().filter(|p| p.kind() == "assignment") else {
            return false;
        };
        let Some(name) = assign
            .child_by_field_name("left")
            .filter(|n| n.kind() == "identifier")
            .map(|n| self.text(n))
        else {
            return false;
        };
        let mut plain = false;
        let mut next = assign.parent().and_then(|s| s.next_named_sibling());
        while let Some(stmt) = next {
            next = stmt.next_named_sibling();
            let set = stmt.named_child(0).filter(|n| n.kind() == "assignment");
            if let Some(set) = set.filter(|_| stmt.kind() == "expression_statement") {
                let side =
                    |field: &str| set.child_by_field_name(field).map_or("", |n| self.text(n));
                if side("left") == name {
                    break;
                }
                if is_type_of(side("left"), name) {
                    plain = literal_text(side("right")).is_some_and(|t| is_plain_content_type(&t));
                    continue;
                }
            }
            let text = self.text(stmt);
            if stmt.kind() == "return_statement" || text.contains("return ") {
                break;
            }
            // Another type in one of the branches.
            if text.contains(name) && text.to_ascii_lowercase().contains("html") {
                return false;
            }
        }
        plain
    }

    /// Parts of a request that the server fills in: the logged-in user, the matched route.
    pub(super) fn is_server_value(&self, object: &str, attr: &str) -> bool {
        let imports = |name: &str| self.imports.iter().any(|i| i.contains(name));
        let request = matches!(object, "request" | "req") || object.ends_with(".request");
        if !request || imports("fastapi") || imports("starlette") {
            return false;
        }
        match attr {
            "user" | "session" | "method" | "endpoint" | "blueprint" | "script_root"
            | "resolver_match" | "url_rule" | "scheme" => true,
            // Set by middleware of the app.
            "profile" | "project" | "site" | "tenant" | "organization" | "team" | "account" => {
                imports("django")
            }
            // Anything else on a Django request was put there by the app: `request.event`.
            _ => imports("django") && !names_input(attr),
        }
    }

    /// `redirect(ROOT + request.full_path)`: the same page below another folder of this server.
    pub(super) fn is_moved_page(&mut self, node: Node<'a>, env: &mut Env) -> bool {
        let (Some(left), Some(right)) = (
            node.child_by_field_name("left"),
            node.child_by_field_name("right"),
        ) else {
            return false;
        };
        if node.kind() != "binary_operator"
            || !matches!(self.text(right), "request.path" | "request.full_path")
        {
            return false;
        }
        // Empty for an app that has the whole server, and `//evil.com` is another host.
        let maybe_empty = left.kind() == "attribute" && self.text(left).ends_with("_root");
        let root = self.eval_expr(left, env);
        !maybe_empty
            && !root.is_any_tainted()
            && !matches!(&root, AbstractValue::ConstStr(s) if s.trim_matches('/').is_empty())
    }

    /// Something `in` compares with whole entries, unlike a text.
    pub(super) fn is_collection(&self, node: Node<'a>, env: &Env) -> bool {
        match node.kind() {
            "list"
            | "tuple"
            | "set"
            | "dictionary"
            | "list_comprehension"
            | "set_comprehension"
            | "dictionary_comprehension" => true,
            "identifier" => env
                .obj_concrete
                .get(self.text(node))
                .is_some_and(|k| k == KIND_LIST),
            "call" => {
                let method = node
                    .child_by_field_name("function")
                    .and_then(|f| f.child_by_field_name("attribute"))
                    .map(|a| self.text(a));
                let name = node
                    .child_by_field_name("function")
                    .and_then(|f| self.text(f).rsplit('.').next())
                    .unwrap_or("");
                let lists = [
                    "list_",
                    "get_all_",
                    "get_available_",
                    "get_supported_",
                    "get_allowed_",
                ];
                lists.iter().any(|start| name.starts_with(start))
                    || matches!(method, Some("keys" | "split" | "splitlines"))
                    || matches!(
                        self.full_name(node).as_deref(),
                        Some("os.listdir" | "list" | "set" | "frozenset" | "tuple" | "sorted")
                    )
            }
            _ => false,
        }
    }

    /// `p.resolve().parent == folder` and `folder in p.resolve().parents`: `p` is in that folder.
    pub(super) fn refine_parent_folder(
        &mut self,
        (left, right): (Node<'a>, Node<'a>),
        op: &str,
        env: &mut Env,
    ) {
        let (path, folder) = if op.ends_with("in") {
            let path = self.text(right).strip_suffix(".resolve().parents");
            (path, left)
        } else {
            let parent = self.text(left).strip_suffix(".parent");
            let path = parent.and_then(|p| {
                p.strip_suffix(".resolve()")
                    .or_else(|| p.strip_suffix(".absolute()"))
            });
            (path, right)
        };
        let Some(path) = path else { return };
        let folder = self.eval_expr(folder, env);
        if !folder.is_unprotected() && folder.as_const_str().as_deref() != Some("/") {
            env.mark_local_path(path);
        }
    }

    /// `name.split(".")[-1]` holds no dot, so no `..` either.
    pub(super) fn is_split_at_dots(&self, node: Node<'a>) -> bool {
        node.kind() == "call"
            && node
                .child_by_field_name("function")
                .and_then(|f| f.child_by_field_name("attribute"))
                .is_some_and(|a| matches!(self.text(a), "split" | "rsplit"))
            && self
                .argument(node, 0, &["sep"])
                .is_some_and(|sep| matches!(self.text(sep), "'.'" | "\".\""))
    }

    /// Flask sends a plain string as a page. Rows of a table in `json.dumps` bring their markup.
    pub(super) fn check_stored_rows(&mut self, expr: Node<'a>, line: u64) {
        let sinks = &self.analysis.detected_sinks;
        if !self.imports.iter().any(|i| i.contains("flask"))
            || sinks.iter().any(|s| s.line == line && s.cwe == "CWE-79")
        {
            return;
        }
        let Some(data) = self.json_in_page(expr) else {
            return;
        };
        let mut func = expr;
        while func.kind() != "function_definition" {
            let Some(parent) = func.parent() else { return };
            func = parent;
        }
        let given = self.given_names(func);
        if self.holds_rows(data, &given, 0) {
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe: "CWE-79",
                rule_id: "otto.verifier.python.stored-xss",
                message: "Text from the database is sent as JSON with the content type of a page, so markup in it runs. Use jsonify.",
            });
        }
    }

    /// The `x` of `return json.dumps(x)`, unless the response sets a type or headers.
    fn json_in_page(&self, expr: Node<'a>) -> Option<Node<'a>> {
        if matches!(expr.kind(), "tuple" | "expression_list") {
            let text = self.text(expr).to_ascii_lowercase();
            let body = expr.named_child(0).filter(|b| b.kind() == "call")?;
            return self
                .json_in_page(body)
                .filter(|_| !text.contains("content-type") && !text.contains("header"));
        }
        match self.full_name(expr)?.as_str() {
            "json.dumps" => self.argument(expr, 0, &["obj"]),
            "flask.make_response" | "flask.Response" => {
                let text = self.text(expr).to_ascii_lowercase();
                let typed = ["mimetype", "content_type", "content-type", "header"]
                    .iter()
                    .any(|w| text.contains(w));
                let body = self.argument(expr, 0, &["response"])?;
                (!typed && self.full_name(body).as_deref() == Some("json.dumps"))
                    .then(|| self.argument(body, 0, &["obj"]))?
            }
            _ => None,
        }
    }

    fn given_names(&self, func: Node<'a>) -> Given<'a> {
        let mut given = Given::default();
        let mut stack = vec![func];
        let mut left = 4_000;
        while let Some(n) = stack.pop() {
            left -= 1;
            if left == 0 {
                break;
            }
            let field = |name: &str| n.child_by_field_name(name);
            if let (Some(l), Some(r)) = (field("left"), field("right")) {
                if l.kind() == "identifier" {
                    let names = match n.kind() {
                        "assignment" => Some(&mut given.values),
                        "for_statement" | "for_in_clause" => Some(&mut given.loops),
                        _ => None,
                    };
                    if let Some(names) = names {
                        names.entry(self.text(l)).or_default().push(r);
                    }
                }
            }
            if n.kind() == "call" {
                let name = field("function").map_or("", |f| self.text(f));
                if let (Some(list), Some(item)) =
                    (name.strip_suffix(".append"), self.argument(n, 0, &[]))
                {
                    given.values.entry(list).or_default().push(item);
                }
            }
            let mut c = n.walk();
            stack.extend(n.named_children(&mut c));
        }
        given
    }

    /// `User.query.filter(…).all()`, `cur.fetchall()`, or a name that was given such rows.
    fn is_rows(&self, node: Node<'a>, given: &Given<'a>) -> bool {
        if node.kind() == "identifier" {
            return given.values.get(self.text(node)).is_some_and(|values| {
                values
                    .iter()
                    .any(|v| v.kind() == "call" && self.is_rows(*v, given))
            });
        }
        let Some(func) = node
            .child_by_field_name("function")
            .filter(|_| node.kind() == "call")
        else {
            return false;
        };
        let asks = |text: &str| {
            ["query", "select(", "execute("]
                .iter()
                .any(|w| text.contains(w))
        };
        match func.child_by_field_name("attribute").map(|a| self.text(a)) {
            Some("fetchall") => true,
            Some("all") => {
                asks(self.text(func))
                    || start_of(func)
                        .and_then(|name| given.values.get(self.text(name)))
                        .is_some_and(|values| values.iter().any(|v| asks(self.text(*v))))
            }
            _ => false,
        }
    }

    /// Does `node` hand on whole rows or a text column of them?
    fn holds_rows(&self, node: Node<'a>, given: &Given<'a>, depth: u8) -> bool {
        if depth > 6 {
            return false;
        }
        let inner = |n: Node<'a>| self.holds_rows(n, given, depth + 1);
        match node.kind() {
            "identifier" => {
                self.is_rows(node, given)
                    || given.values.get(self.text(node)).is_some_and(|values| {
                        values.iter().any(|v| v.kind() != "identifier" && inner(*v))
                    })
            }
            "list" | "dictionary" => {
                let mut c = node.walk();
                let items: Vec<Node<'a>> = node.named_children(&mut c).collect();
                items.into_iter().any(inner)
            }
            "pair" => node.child_by_field_name("value").is_some_and(inner),
            "list_comprehension" => node.child_by_field_name("body").is_some_and(inner),
            "attribute" => {
                let field = node
                    .child_by_field_name("attribute")
                    .map_or("", |a| self.text(a));
                let row = node
                    .child_by_field_name("object")
                    .and_then(|o| given.loops.get(self.text(o)));
                TEXT_FIELDS.contains(&field)
                    && row.is_some_and(|over| over.iter().any(|r| self.is_rows(*r, given)))
            }
            "call" => {
                self.is_rows(node, given)
                    || (matches!(self.full_name(node).as_deref(), Some("list" | "sorted"))
                        && self.argument(node, 0, &[]).is_some_and(inner))
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::hits;
    use super::{is_lookup, is_type_of};

    #[test]
    fn a_response_with_a_plain_type_is_no_page() {
        let page = |kind: &str| {
            let src = format!("from flask import Flask, make_response, request\napp = Flask(__name__)\n@app.route('/a')\ndef a():\n    r = make_response('Hi ' + request.args['t'])\n    {kind}\n    return r\n");
            hits(&src, "CWE-79")
        };
        assert!(page("r.mimetype = 'text/plain'").is_empty());
        assert!(page("r.headers['Content-Type'] = 'application/json; charset=utf-8'").is_empty());
        assert!(!page("r.mimetype = 'text/html'").is_empty());
        assert!(!page("r.status_code = 200").is_empty());
        assert!(!page("r.mimetype = kind").is_empty());
        assert!(is_type_of("r.headers[\"Content-Type\"]", "r"));
        assert!(!is_type_of("other.mimetype", "r"));
    }

    #[test]
    fn what_the_server_puts_on_a_request_is_not_input() {
        let src = "from django.http import HttpRequest\ndef a(request):\n    p = request.profile\n    request.session['last'] = p.seen.timestamp()\ndef b(request):\n    request.session['last'] = request.GET['t']\n";
        assert_eq!(hits(src, "CWE-501"), [6]);
        // Set by the app, unlike what a parser made of the body.
        let src = "import os\nfrom django.db import connection\ndef a(request):\n    os.system('make ' + request.event.slug)\n    os.system('make ' + request.json_body.slug)\n    os.system('make ' + request.LANGUAGE_CODE)\ndef b(request):\n    os.system('make ' + request.headers['a'])\n";
        assert_eq!(hits(src, "CWE-78"), [5, 6, 8]);
    }

    #[test]
    fn a_redirect_to_the_same_page_below_a_folder_stays_here() {
        let src = "from flask import Flask, redirect, request\nimport conf\napp = Flask(__name__)\n@app.route('/a')\ndef a():\n    return redirect(conf.root() + request.full_path)\n@app.route('/b')\ndef b():\n    return redirect(request.args['n'] + request.full_path)\n@app.route('/c')\ndef c():\n    return redirect(request.script_root + request.full_path)\n";
        assert_eq!(hits(src, "CWE-601"), [9, 12]);
    }

    #[test]
    fn a_file_made_by_an_unread_function_is_no_chosen_path() {
        let src = "from flask import Flask, request, send_file\nimport tools\napp = Flask(__name__)\n@app.route('/a')\ndef a():\n    out = tools.dump(name=request.args['t'])\n    return send_file(out)\n@app.route('/b')\ndef b():\n    return send_file('/srv/' + request.args['t'])\n";
        assert_eq!(hits(src, "CWE-22"), [10]);
    }

    #[test]
    fn a_path_is_checked_through_its_parent_folder() {
        let src = "from pathlib import Path\nfrom flask import request\nBASE = Path('/srv/a')\ndef a():\n    p = BASE / request.args['n']\n    if p.resolve().parent != BASE:\n        return ''\n    return open(p)\ndef b():\n    p = BASE / request.args['n']\n    if p.parent != BASE:\n        return ''\n    return open(p)\ndef c():\n    p = BASE / request.args['n']\n    if BASE not in p.resolve().parents:\n        return ''\n    return open(p)\n";
        assert_eq!(hits(src, "CWE-22"), [13]);
    }

    #[test]
    fn a_stored_record_is_not_what_the_client_sent() {
        let src = "import os\nfrom flask import Flask, request\nimport db\napp = Flask(__name__)\n@app.route('/a')\ndef a():\n    book = db.get_book(request.args['id'])\n    return str(os.path.exists('/srv/' + book.folder))\n@app.route('/b')\ndef b():\n    book = db.unpack(request.args['id'])\n    return str(os.path.exists('/srv/' + book.folder))\n";
        assert_eq!(hits(src, "CWE-22"), [12]);
        assert!(is_lookup("get_book_format") && is_lookup("first"));
        assert!(!is_lookup("get_file_path") && !is_lookup("get_params") && !is_lookup("find"));
        assert!(is_lookup("_resolve_file_document") && !is_lookup("resolve_file"));
    }

    #[test]
    fn asking_a_record_about_the_request_leaves_it_a_record() {
        let page = |ask: &str| {
            let src = format!("from django.http import FileResponse\nfrom django.shortcuts import get_object_or_404\ndef a(request):\n    row = get_object_or_404(Stored, id=request.GET['id'])\n    {ask}\n    return FileResponse(open(row.path))\n");
            hits(&src, "CWE-22")
        };
        assert!(page("row.is_visible_to(request)").is_empty());
        assert_eq!(page("row.fill(request.GET)"), [6]);
    }

    #[test]
    fn a_path_from_a_checking_function_is_no_chosen_path() {
        let src = "from flask import request\nimport tools\ndef a():\n    open(tools.resolve_allowed_path('/srv', request.args['p']))\n    open(tools.resolve_unsafe_path('/srv', request.args['p']))\n";
        assert_eq!(hits(src, "CWE-22"), [5]);
        let src = "from flask import request\nimport tools\ndef a():\n    open(tools._store_images(request.args['p']))\n    open(tools.create_image_path(request.args['p']))\n    open(tools.expand(request.args['p']))\n";
        assert_eq!(hits(src, "CWE-22"), [5, 6]);
    }

    #[test]
    fn a_name_that_passed_one_of_two_checks_is_known() {
        let page = |test: &str| {
            let src = format!("from flask import request\ndef a():\n    known = get_all_locales()\n    s = request.args['s']\n    if {test}:\n        return ''\n    return open('/srv/' + s)\n");
            hits(&src, "CWE-22")
        };
        assert!(page("s not in known and s != 'en'").is_empty());
        assert_eq!(page("s not in known and len(s) > 9"), [7]);
        assert!(page("s not in known or s != 'en'").is_empty());
    }

    #[test]
    fn a_hash_value_names_no_other_folder() {
        let src = "import hashlib\nfrom flask import request\ndef a():\n    n = request.args['n']\n    open('/srv/' + hashlib.sha256(n.encode()).hexdigest()[:32])\n    open('/srv/' + n)\n";
        assert_eq!(hits(src, "CWE-22"), [6]);
    }

    #[test]
    fn text_after_the_last_dot_does_not_leave_the_folder() {
        let src = "from flask import request\ndef b():\n    ext = request.args['n'].split('.')[-1]\n    open('/srv/files/a_' + ext)\ndef c():\n    ext = request.args['n'].split('-')[-1]\n    open('/srv/files/a_' + ext)\n";
        assert_eq!(hits(src, "CWE-22"), [7]);
    }

    #[test]
    fn an_entry_of_a_list_is_a_known_value() {
        let src = "import os\nfrom flask import request\ndef a(cur, table):\n    s = request.args['s']\n    if s not in table.columns.keys():\n        s = 'id'\n    cur.execute('SELECT * FROM t ORDER BY ' + s)\ndef b(cur, note):\n    s = request.args['s']\n    if s not in note:\n        s = 'id'\n    cur.execute('SELECT * FROM t ORDER BY ' + s)\ndef c():\n    names = [n for n in os.listdir('/srv')]\n    s = request.args['s']\n    if s in names:\n        open('/srv/' + s)\n    open('/srv/' + s)\ndef d():\n    s = request.args['s']\n    if s.upper() == 'TXT':\n        open('/srv/a.' + s)\n    else:\n        open('/srv/a.' + s)\n";
        assert_eq!(hits(src, "CWE-89"), [12]);
        assert_eq!(hits(src, "CWE-22"), [18, 24]);
    }

    #[test]
    fn stored_text_is_not_sent_as_a_page() {
        let src = "import json\nfrom flask import Flask, Response, jsonify, make_response\napp = Flask(__name__)\n@app.route('/a')\ndef a():\n    found = db.session.query(User)\n    users = found.limit(9).all()\n    table = {'total': 1, 'rows': users}\n    return make_response(json.dumps(table, cls=Encoder))\n@app.route('/b')\ndef b():\n    users = User.query.all()\n    return json.dumps([{'name': u.name} for u in users])\n@app.route('/c')\ndef c():\n    users = User.query.all()\n    return jsonify([u.name for u in users])\n@app.route('/d')\ndef d():\n    users = User.query.all()\n    return Response(json.dumps([u.name for u in users]), mimetype='application/json')\n@app.route('/e')\ndef e():\n    users = User.query.all()\n    return json.dumps({'total': len(users), 'ids': [u.id for u in users]})\n";
        assert_eq!(hits(src, "CWE-79"), [9, 13]);
    }

    #[test]
    fn debug_mode_of_an_app_from_a_factory() {
        let run = |args: &str| {
            let src = format!("from shop import create_app\napp = create_app()\napp.run({args})\n");
            hits(&src, "CWE-215")
        };
        assert_eq!(run("debug=True"), [3]);
        assert_eq!(run("debug=True, host='0.0.0.0'"), [3]);
        assert!(run("debug=False").is_empty());
        assert!(run("debug=True, host='127.0.0.1'").is_empty());
    }
}
