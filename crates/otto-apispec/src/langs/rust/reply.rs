//! What a Rust handler answers with.

use std::rc::Rc;

use serde_json::{json, Value};

use super::handler::{derives, Handler};
use super::schema::Settings;
use crate::langs::tokens::lex::show;
use crate::langs::tokens::out::{
    add_reply, binary, empty, reply, status_code, text, text_of, unread, Locals, BYTES, FORM, HTML,
    JSON, TEXT,
};
use crate::langs::tokens::syn::{walk, walk_all, Arg, Attr, Ex, Func, Kind, Ty, TypeDecl, E, X};
use crate::model::{self, Reply};

/// What Salvo writes for an error when the client asks for JSON.
pub(super) fn salvo_error() -> Value {
    let error = json!({
        "type": "object",
        "properties": {
            "code": {"type": "integer", "format": "uint16", "minimum": 0},
            "name": text(),
            "brief": text(),
            "detail": text(),
            "cause": text(),
        },
        "required": ["code", "name", "brief"],
    });
    model::object_schema(vec![("error".to_owned(), error)], vec!["error".to_owned()])
}

/// What a result type says by itself.
#[derive(Default)]
struct Typed {
    /// Replies the type promises; a status may be missing.
    ok: Vec<Reply>,
    /// The statuses are all there is: the body need not be read.
    whole: bool,
    err: Option<Ty>,
}

const SSE: &str = "text/event-stream";

/// Types that hold a JSON body with a fixed status.
const WITH_STATUS: &[(&str, i64)] = &[
    ("HttpResponseOk", 200),
    ("HttpResponseCreated", 201),
    ("HttpResponseAccepted", 202),
    ("Created", 201),
    ("CreatedAt", 201),
    ("Accepted", 202),
    ("BadRequest", 400),
    ("Unauthorized", 401),
    ("Forbidden", 403),
    ("NotFound", 404),
    ("Conflict", 409),
];

/// Types that are a status and nothing else.
const BARE: &[(&str, i64)] = &[
    ("NoContent", 204),
    ("HttpResponseDeleted", 204),
    ("HttpResponseUpdatedNoContent", 204),
    ("HttpResponseFound", 302),
    ("HttpResponseSeeOther", 303),
    ("HttpResponseTemporaryRedirect", 307),
    ("ResetContent", 205),
];

fn anything(schema: Option<&Value>) -> bool {
    schema.is_some_and(|s| s.as_object().is_some_and(serde_json::Map::is_empty))
}

impl Handler<'_, '_> {
    pub(super) fn replies(&mut self, f: &Func) {
        if self.out.socket {
            self.out.replies = vec![empty(101)];
            return;
        }
        let ret = f.ret.clone().unwrap_or_default();
        let typed = self.typed_reply(&ret, 0);
        let mut out: Vec<Reply> = Vec::new();
        if typed.whole && !typed.ok.is_empty() {
            for r in typed.ok {
                add_reply(&mut out, defaulted(r));
            }
        } else {
            let mut seen = Vec::new();
            self.results(&f.body(), &mut seen, 0);
            self.set_on_response(f, &mut seen);
            let body = typed.ok.iter().find(|r| {
                r.schema
                    .as_ref()
                    .is_some_and(|s| !model::is_unknown_schema(s))
            });
            let fine: Vec<Reply> = seen
                .iter()
                .filter(|r| r.status.is_none_or(|s| s < 400))
                .cloned()
                .collect();
            for r in &fine {
                let mut r = r.clone();
                // `Json<Value>` says less than the value that is put into it.
                let open = body.is_some_and(|b| anything(b.schema.as_ref()));
                let seen = !r.unknown
                    && r.schema
                        .as_ref()
                        .is_some_and(|s| !model::is_unknown_schema(s));
                let body = body.filter(|_| r.schema.is_some() || r.unknown);
                if let Some(body) = body.filter(|_| !(open && seen)) {
                    r.mime.clone_from(&body.mime);
                    r.schema.clone_from(&body.schema);
                    r.unknown = false;
                }
                add_reply(&mut out, defaulted(r));
            }
            if fine.is_empty() {
                for r in typed.ok {
                    add_reply(&mut out, defaulted(r));
                }
            }
            for r in seen
                .into_iter()
                .filter(|r| r.status.is_some_and(|s| s >= 400))
            {
                add_reply(&mut out, r);
            }
        }
        self.failures(f, &mut out);
        if let Some(err) = &typed.err {
            // An error with only one status always gives that one.
            let all = self.statuses_of(err, None);
            if let [one] = &all[..] {
                add_reply(&mut out, one.clone());
            }
        }
        if !out.iter().any(|r| r.status.is_none_or(|s| s < 400)) {
            out.push(unread(None));
        }
        self.refused(f, &mut out);
        let mut out: Vec<Reply> = out.into_iter().flat_map(|r| self.caught(r)).collect();
        out.sort_by_key(|r| r.status.unwrap_or(i64::MAX));
        if self.fw == "dropshot" {
            out.extend(self.ranges(typed.err.as_ref()));
        }
        self.out.replies = out;
    }

    /// Dropshot declares its error type for all of 4XX and 5XX; 4 and 5 stand
    /// for these.
    fn ranges(&mut self, err: Option<&Ty>) -> Vec<Reply> {
        let Some(err) = err else { return Vec::new() };
        let schema = if err.is(&["HttpError"]) {
            let names = ["error_code", "message", "request_id"];
            let fields = names.map(|n| (n.to_owned(), text()));
            let needed = vec!["message".to_owned(), "request_id".to_owned()];
            model::object_schema(fields.to_vec(), needed)
        } else {
            self.sink.schema(err, self.l.file)
        };
        [4, 5].map(|s| reply(s, JSON, schema.clone())).to_vec()
    }

    /// Axum refuses what one of its own types can't read with a line of text,
    /// also where the function gives the same status in another form.
    fn refused(&self, f: &Func, out: &mut Vec<Reply>) {
        let reads = f.params.iter().any(|p| match p.ty.name.as_str() {
            "Json" | "Multipart" | "Query" => true,
            "Path" => p.ty.args.first().is_some_and(|t| !t.is(&["String"])),
            _ => false,
        });
        let own = out.iter().any(|r| r.status == Some(400));
        if own && reads && matches!(self.fw, "axum" | "loco") {
            add_reply(out, reply(400, TEXT, text()));
        }
    }

    /// Rocket and Salvo put a page of their own, or of the program, into an
    /// error without a body.
    pub(super) fn caught(&mut self, r: Reply) -> Vec<Reply> {
        let Some(status) = r.status.filter(|s| *s >= 400 && r.schema.is_none()) else {
            return vec![r];
        };
        let pages = match self.fw {
            // The one the client asks for in `Accept`.
            "salvo" => {
                vec![self.plain(HTML, text()), self.plain(JSON, salvo_error())]
            }
            "rocket" if !r.unknown => vec![self.catcher(status).unwrap_or(unread(None))],
            _ => return vec![r],
        };
        let known = |page| Reply {
            status: Some(status),
            ..page
        };
        pages.into_iter().map(known).collect()
    }

    /// What the function with `#[catch(404)]` or `#[catch(default)]` gives.
    fn catcher(&mut self, status: i64) -> Option<Reply> {
        let program = self.sink.p;
        let find = |word: &str| {
            program.funcs.iter().find(|f| {
                let of = f.attr(&["catch"]).and_then(|a| a.args.first());
                of.is_some_and(|t| &*t.s == word)
            })
        };
        let Some(f) = find(&status.to_string()).or_else(|| find("default")) else {
            return Some(self.plain(HTML, text()));
        };
        let outer = std::mem::replace(&mut self.l, Locals::of(f));
        let ret = f.ret.clone().unwrap_or_default();
        let typed = self.typed_reply(&ret, 1).ok.into_iter().next();
        let mut seen = Vec::new();
        self.results(&f.body(), &mut seen, 1);
        self.l = outer;
        let known = |r: &Reply| {
            r.schema
                .as_ref()
                .is_some_and(|s| !model::is_unknown_schema(s))
        };
        let written = seen.into_iter().find(|r| known(r));
        typed.filter(known).or(written)
    }

    // ----- types -----

    fn typed_reply(&mut self, ty: &Ty, depth: u32) -> Typed {
        let file = self.l.file;
        let mut out = Typed::default();
        if depth > 8 {
            return out;
        }
        let first = ty.args.first().cloned().unwrap_or_default();
        if let Some((_, status)) = BARE.iter().find(|(n, _)| ty.is(&[n])) {
            out.ok.push(empty(*status));
            out.whole = true;
            return out;
        }
        if let Some((_, status)) = WITH_STATUS.iter().find(|(n, _)| ty.is(&[n])) {
            let of = if first.name.is_empty() {
                Typed {
                    ok: vec![empty(*status)],
                    ..Typed::default()
                }
            } else if ty.name.starts_with("HttpResponse") {
                let schema = if first.is(&["ResultsPage"]) {
                    // A page of dropshot: items and where to go on.
                    let item = first.args.first().cloned().unwrap_or_default();
                    let item = self.sink.schema(&item, file);
                    let items = json!({"type": "array", "items": item});
                    let props = vec![
                        ("items".to_owned(), items),
                        ("next_page".to_owned(), text()),
                    ];
                    model::object_schema(props, vec!["items".to_owned()])
                } else {
                    self.sink.schema(&first, file)
                };
                Typed {
                    ok: vec![reply(*status, JSON, schema)],
                    ..Typed::default()
                }
            } else {
                self.typed_reply(&first, depth + 1)
            };
            out.ok = of.ok;
            if out.ok.is_empty() {
                out.ok.push(unread(None));
            }
            for r in &mut out.ok {
                r.status = Some(*status);
            }
            out.whole = true;
            return out;
        }
        let mut body = |mime: &str, schema: Value| {
            out.ok.push(Reply {
                status: None,
                ..reply(200, mime, schema)
            });
        };
        match ty.name.as_str() {
            "Result"
            | "Future"
            | "Pin"
            | "Box"
            | "HttpResponseHeaders"
            | "Flash"
            | "BoxFuture"
            | "ApiResult"
            | "Compress" => {
                let own = self
                    .sink
                    .p
                    .decl(&ty.name, file)
                    .filter(|d| d.kind == Kind::Alias);
                if let Some(of) = own.and_then(|d| alias(d, ty)) {
                    if of.path != ty.path || of.args != ty.args {
                        return self.typed_reply(&of, depth + 1);
                    }
                }
                let mut inner = self.typed_reply(&first, depth + 1);
                if ty.is(&["Result", "ApiResult"]) {
                    inner.err = ty.args.get(1).cloned().or(inner.err);
                }
                return inner;
            }
            "Option" => {
                let mut inner = self.typed_reply(&first, depth + 1);
                if matches!(self.fw, "rocket" | "actix-web" | "ntex") {
                    inner.ok.push(empty(404));
                }
                return inner;
            }
            "Either" => {
                let mut all = self.typed_reply(&first, depth + 1);
                let other = ty.args.get(1).cloned().unwrap_or_default();
                let other = self.typed_reply(&other, depth + 1);
                all.ok.extend(other.ok);
                all.whole &= other.whole;
                return all;
            }
            "Json" | "JsonBody" => {
                let schema = self.sink.schema(&first, file);
                body(JSON, schema);
            }
            "RawJson" => body(JSON, model::unknown_schema()),
            "Html" | "RawHtml" | "Markup" | "PreEscaped" | "Template" | "Render" => {
                body(HTML, text());
            }
            "String" | "str" | "PlainText" | "RawText" | "Cow" => body(TEXT, text()),
            "Form" => {
                let schema = self.sink.schema(&first, file);
                body(FORM, schema);
            }
            "Vec" if first.is(&["u8"]) => body(BYTES, binary()),
            "Bytes" | "NamedFile" | "File" | "Binary" | "Attachment" | "StaticFileResponse"
            | "ReaderStream" | "ByteStream" | "FileStream" => body(BYTES, binary()),
            "Sse" | "SSE" | "EventStream" | "SseKeepAlive" => body(SSE, text()),
            "Redirect" => {}
            "()" if ty.args.is_empty() => {
                if !ty.path.is_empty() {
                    out.ok.push(empty(200));
                }
            }
            "()" => return self.tuple_reply(ty, depth),
            _ => return self.own_reply(ty, depth),
        }
        out
    }

    fn tuple_reply(&mut self, ty: &Ty, depth: u32) -> Typed {
        let last = ty.args.last().cloned().unwrap_or_default();
        let mut out = self.typed_reply(&last, depth + 1);
        out.whole = false;
        out
    }

    /// A type of the program that turns into a response.
    fn own_reply(&mut self, ty: &Ty, depth: u32) -> Typed {
        let mut out = Typed::default();
        let p = self.sink.p;
        let Some(d) = p.decl(&ty.name, self.l.file).cloned() else {
            return out;
        };
        if d.kind == Kind::Alias {
            if let Some(of) = alias(&d, ty).filter(|t| t.name != ty.name) {
                return self.typed_reply(&of, depth + 1);
            }
            return out;
        }
        if derives(&d, "ApiResponse") || derives(&d, "Responder") {
            out.ok = self.declared(&d, depth);
            out.whole = !out.ok.is_empty();
            return out;
        }
        out.ok = self.statuses_of(ty, None);
        out.whole = !out.ok.is_empty();
        if !out.whole && self.fw == "poem-openapi" {
            let schema = self.sink.schema(ty, self.l.file);
            out.ok.push(reply(200, JSON, schema));
        }
        out
    }

    /// Statuses written on a type or on its variants.
    fn declared(&mut self, d: &Rc<TypeDecl>, depth: u32) -> Vec<Reply> {
        let mut out = Vec::new();
        let outer = std::mem::replace(&mut self.l.file, d.file);
        let mut one = |me: &mut Self, attrs: &[Attr], inner: Option<Ty>| {
            let set = Settings::from(attrs, &["oai", "response"]);
            let status = set.number("status");
            let mime = set
                .text("content_type")
                .map(|m| match m {
                    "json" => JSON,
                    "html" => HTML,
                    "plain" | "text" => TEXT,
                    "bytes" | "binary" => BYTES,
                    other => other,
                })
                .map(str::to_owned);
            let mut of = match inner {
                Some(ty) => me.typed_reply(&ty, depth + 1).ok,
                None => vec![empty(200)],
            };
            if of.is_empty() {
                of.push(unread(None));
            }
            for r in &mut of {
                if status.is_some() || r.status.is_none() {
                    r.status = Some(status.unwrap_or(200));
                }
                if mime.is_some() && r.schema.is_some() {
                    r.mime.clone_from(&mime);
                }
            }
            out.extend(of);
        };
        if d.variants.is_empty() {
            let inner = d
                .tuple
                .first()
                .cloned()
                .or_else(|| d.fields.first().map(|f| f.ty.clone()));
            one(self, &d.attrs, inner);
        }
        for v in &d.variants {
            let inner = v
                .tuple
                .first()
                .cloned()
                .or_else(|| v.fields.first().map(|f| f.ty.clone()));
            one(self, &v.attrs, inner);
        }
        self.l.file = outer;
        out
    }

    /// The replies of a type through its own conversion into a response, for
    /// one variant or for all of them.
    pub(super) fn statuses_of(&mut self, ty: &Ty, variant: Option<&str>) -> Vec<Reply> {
        let p = self.sink.p;
        let mut ty = ty.clone();
        // Aliases may stand for each other.
        for _ in 0..8 {
            let d = p.decl(&ty.name, self.l.file);
            match d
                .filter(|d| d.kind == Kind::Alias)
                .and_then(|d| alias(d, &ty))
            {
                Some(of) => ty = of,
                None => break,
            }
        }
        if let Some(d) = p.decl(&ty.name, self.l.file).cloned() {
            if derives(&d, "ApiResponse") || derives(&d, "Responder") {
                let all = self.declared(&d, 1);
                return match variant {
                    Some(v) => d
                        .variants
                        .iter()
                        .position(|x| &*x.name == v)
                        .and_then(|i| all.get(i).cloned())
                        .into_iter()
                        .collect(),
                    None => all,
                };
            }
        }
        let names = [
            "status_code",
            "into_response",
            "respond_to",
            "error_response",
            "as_response",
            "status",
            "write",
            "render",
            "into",
            "from",
        ];
        let methods: Vec<Rc<Func>> = names
            .iter()
            .filter_map(|n| p.method(&ty.name, n))
            .filter(|f| f.mods.iter().any(|m| m.starts_with("of:")) || &*f.name == "status_code")
            .filter(|f| !matches!(&*f.name, "into" | "from") || ty.is(&["Response"]))
            .cloned()
            .collect();
        let mut out = Vec::new();
        let mut body: Option<Reply> = None;
        for f in methods {
            let outer = std::mem::replace(&mut self.l, Locals::of(&f));
            let mut all = Vec::new();
            self.results(&f.body(), &mut all, 2);
            if body.is_none() {
                body = all.iter().find(|r| r.schema.is_some()).cloned();
            }
            let mut found = Vec::new();
            walk_all(&f.body(), &mut |x| {
                if let E::Branch(_, arms) = &x.e {
                    for arm in arms {
                        let meant = variant.is_none_or(|v| {
                            show(&arm.pat)
                                .split(|c: char| !c.is_alphanumeric() && c != '_')
                                .any(|w| w == v)
                        });
                        if meant {
                            for b in arm.body.iter() {
                                found.extend(self.first_status(b));
                            }
                        }
                    }
                }
            });
            // One reply for everything.
            if found.is_empty() {
                found.extend(all.iter().filter_map(|r| r.status));
            }
            self.l = outer;
            for status in found {
                if !out.contains(&status) {
                    out.push(status);
                }
            }
        }
        out.into_iter()
            .map(|status| match &body {
                Some(b) => Reply {
                    status: Some(status),
                    ..b.clone()
                },
                None => unread(Some(status)),
            })
            .collect()
    }

    /// The first status named in an expression.
    fn first_status(&self, x: &X) -> Option<i64> {
        let mut out = None;
        walk(x, &mut |x| {
            if out.is_none() {
                out = self.status(x);
            }
        });
        out
    }

    // ----- expressions -----

    /// A status written as a number or a constant.
    fn status(&self, x: &X) -> Option<i64> {
        match &x.e {
            E::Num(n) => Some(*n).filter(|n| (100..600).contains(n)),
            E::Name(parts, _) if parts.len() == 1 => {
                let (_, v) = self.l.vars.get(&parts[0])?;
                let v = v.as_ref()?;
                if matches!(v.e, E::Name(..) | E::Num(_)) && !std::ptr::eq(&**v, &**x) {
                    return self.status_const(v);
                }
                None
            }
            E::Name(..) => self.status_const(x),
            E::Call(f, args) => match &f.e {
                E::Name(parts, _) => {
                    let owner = parts.len().checked_sub(2).map(|i| &*parts[i])?;
                    let made = matches!(owner, "StatusCode" | "Status" | "ClientErrorStatusCode")
                        && args.len() <= 2;
                    made.then(|| args.first().and_then(|a| self.status(&a.v)))?
                }
                E::Dot(Some(base), name, _)
                    if matches!(&**name, "unwrap" | "into" | "as_u16" | "expect") =>
                {
                    self.status(base)
                }
                _ => None,
            },
            E::Dot(Some(base), name, _) if matches!(&**name, "await" | "0") => self.status(base),
            _ => None,
        }
    }

    fn status_const(&self, x: &X) -> Option<i64> {
        if let E::Num(n) = &x.e {
            return Some(*n).filter(|n| (100..600).contains(n));
        }
        let E::Name(parts, _) = &x.e else { return None };
        let owner = parts.len().checked_sub(2).map(|i| &*parts[i])?;
        matches!(
            owner,
            "StatusCode" | "Status" | "ClientErrorStatusCode" | "ErrorStatusCode" | "http"
        )
        .then(|| status_code(parts.last()?))?
    }

    /// Everything a function may give back when nothing goes wrong.
    fn results(&mut self, body: &[X], out: &mut Vec<Reply>, depth: u32) {
        let mut all: Vec<X> = Vec::new();
        for x in body {
            returned(x, &mut all, 0);
        }
        if let Some(last) = body.last() {
            all.push(Rc::clone(last));
        }
        for x in all {
            self.result(&x, out, depth);
        }
    }

    fn result(&mut self, x: &X, out: &mut Vec<Reply>, depth: u32) {
        if depth > 10 {
            return;
        }
        match &x.e {
            E::Return(Some(v)) => self.result(v, out, depth + 1),
            E::Return(None) | E::Let(..) | E::Loop(..) | E::Assign(..) => {}
            E::Block(body) => {
                if let Some(last) = body.last() {
                    self.result(last, out, depth + 1);
                }
            }
            E::Other(body) => {
                if let Some(last) = body.last() {
                    self.result(last, out, depth + 1);
                }
            }
            E::Branch(_, arms) => {
                for arm in arms {
                    if let Some(last) = arm.body.last() {
                        self.result(last, out, depth + 1);
                    }
                }
            }
            E::Tuple(items) if self.bare(items) => {
                if let Some(last) = items.last() {
                    self.result(last, out, depth + 1);
                }
            }
            E::Name(parts, _) => {
                // A variable set to one of several answers.
                let set = match &parts[..] {
                    [name] => self.l.vars.get(name).and_then(|(_, v)| v.clone()),
                    _ => None,
                };
                let several = |v: &X| match &v.e {
                    E::Branch(..) | E::Block(_) | E::Other(_) => true,
                    E::Call(f, _) => !matches!(f.e, E::Dot(Some(_), ..)),
                    _ => false,
                };
                let changed = parts
                    .first()
                    .is_some_and(|n| self.l.changes.iter().any(|(on, _)| on == n));
                match set.filter(|v| several(v) && !changed) {
                    Some(v) => self.result(&v, out, depth + 1),
                    None => self.push_one(x, out, depth),
                }
            }
            E::Call(f, args) => {
                let last = f
                    .path()
                    .map(|p| p.rsplit('.').next().unwrap_or("").to_owned());
                let holds = matches!(last.as_deref(), Some("Ok" | "Some" | "ready" | "ok"));
                if let ([one], true) = (&args[..], holds) {
                    let before = out.len();
                    self.result(&one.v, out, depth + 1);
                    if out.len() > before {
                        return;
                    }
                }
                match self.own_answers(x, depth) {
                    Some(all) => all.into_iter().for_each(|r| add_reply(out, r)),
                    None => self.push_one(x, out, depth),
                }
            }
            _ => self.push_one(x, out, depth),
        }
    }

    fn push_one(&mut self, x: &X, out: &mut Vec<Reply>, depth: u32) {
        if let Some(r) = self.one(x, depth) {
            add_reply(out, r);
        }
    }

    /// A tuple whose first parts say nothing about the answer, as the state
    /// Gotham gives back with it.
    fn bare(&self, items: &[X]) -> bool {
        let Some((_, first)) = items.split_last() else {
            return false;
        };
        !first.is_empty()
            && first.iter().all(|i| {
                self.status(i).is_none() && self.mime_in(i).is_none() && i.path().is_some()
            })
    }

    /// Every answer of a function of the program that is called here.
    fn own_answers(&mut self, x: &X, depth: u32) -> Option<Vec<Reply>> {
        let E::Call(f, args) = &x.e else { return None };
        if depth >= 6 || matches!(f.e, E::Dot(..)) {
            return None;
        }
        let parts: Vec<Rc<str>> = f.path()?.split('.').map(Rc::from).collect();
        let program = self.sink.p;
        let parts = program.expand(self.l.file, &parts);
        let f = program.find(&parts, self.l.file).cloned()?;
        let inner = self.entered(&f, args);
        let outer = std::mem::replace(&mut self.l, inner);
        let ret = f.ret.clone().unwrap_or_default();
        let typed = self.typed_reply(&ret, depth + 1);
        let mut all = Vec::new();
        self.results(&f.body(), &mut all, depth + 2);
        self.l = outer;
        let told = |r: &Reply| {
            r.schema
                .as_ref()
                .is_some_and(|s| !model::is_unknown_schema(s))
        };
        let known = typed.ok.into_iter().find(told);
        if all.is_empty() {
            return known.map(|k| vec![k]);
        }
        if let Some(k) = known {
            for r in all.iter_mut().filter(|r| r.schema.is_none() || r.unknown) {
                if r.status.is_none_or(|s| s < 400) {
                    *r = Reply {
                        status: r.status,
                        ..k.clone()
                    };
                }
            }
        }
        Some(all)
    }

    /// The variables of a function, with what the caller hands over.
    fn entered(&mut self, f: &Func, args: &[Arg]) -> Locals {
        let mut inner = Locals::of(f);
        let line = f.line;
        for (prm, arg) in f.params.iter().zip(args) {
            let [name] = &prm.names[..] else { continue };
            if let Some(status) = self.status(&arg.v) {
                let e = E::Num(status);
                inner
                    .vars
                    .insert(Rc::clone(name), (None, Some(Rc::new(Ex { e, line }))));
                continue;
            }
            let open = f.generics.iter().any(|g| **g == *prm.ty.name)
                || prm
                    .ty
                    .is(&["Value", "impl", "dyn", "Serialize", "ToSchema", ""]);
            if !open {
                continue;
            }
            let schema = self.sink.value_schema(&arg.v, &self.l);
            if !model::is_unknown_schema(&schema) {
                inner.given.insert(Rc::clone(name), schema);
            }
            if let Some(ty) = self.sink.type_of(&arg.v, &self.l) {
                inner.vars.insert(Rc::clone(name), (Some(ty), None));
            }
        }
        inner
    }

    fn with_body(&mut self, mime: &str, x: &X) -> Reply {
        let schema = self.sink.value_schema(x, &self.l);
        Reply {
            status: None,
            ..reply(200, mime, schema)
        }
    }

    fn plain(&self, mime: &str, schema: Value) -> Reply {
        Reply {
            status: None,
            ..reply(200, mime, schema)
        }
    }

    /// The reply one expression stands for.
    fn one(&mut self, x: &X, depth: u32) -> Option<Reply> {
        if depth > 12 {
            return None;
        }
        if let Some(status) = self.status(x).filter(|_| !matches!(x.e, E::Num(_))) {
            return Some(empty(status));
        }
        match &x.e {
            E::Str(_) | E::Cat(_) => Some(self.plain(TEXT, text())),
            E::Macro(name, _) => {
                let last = name.rsplit('.').next().unwrap_or(name);
                Some(match last {
                    "json" | "data" => self.with_body(JSON, x),
                    "format" => self.plain(TEXT, text()),
                    "html" | "view" | "render" => self.plain(HTML, text()),
                    _ => return None,
                })
            }
            E::Tuple(items) if items.is_empty() => Some(empty(200)),
            E::Tuple(items) | E::List(items) => {
                let status = items.first().and_then(|i| self.status(i));
                let last = items.last()?;
                let mut r = if status.is_some() && items.len() == 1 {
                    empty(200)
                } else {
                    self.one(last, depth + 1).unwrap_or(unread(None))
                };
                if status.is_some() {
                    r.status = status;
                }
                for item in &items[..items.len() - 1] {
                    if let Some(mime) = self.mime_in(item) {
                        if r.schema.is_some() {
                            r.mime = Some(mime);
                        }
                    }
                }
                Some(r)
            }
            E::Branch(..) | E::Block(_) | E::Other(_) => {
                let mut all = Vec::new();
                self.result(x, &mut all, depth + 1);
                all.into_iter().next()
            }
            E::Dot(Some(base), name, _) if &**name == "await" => self.one(base, depth + 1),
            E::Name(parts, _) => {
                if let [name] = &parts[..] {
                    let set = self.l.vars.get(name).and_then(|(_, v)| v.clone());
                    if let Some(v) = set.filter(|v| !std::ptr::eq(&**v, &**x)) {
                        if let Some(r) = self.one(&v, depth + 1) {
                            return Some(self.changed(name, r, depth));
                        }
                    }
                }
                self.by_type(x)
            }
            E::Call(f, _) => match &f.e {
                E::Dot(Some(base), name, _) => self.chained(x, base, name, depth),
                _ => self.made(x, depth),
            },
            _ => self.by_type(x),
        }
    }

    fn by_type(&mut self, x: &X) -> Option<Reply> {
        let ty = self.sink.type_of(x, &self.l)?;
        let all = self.typed_reply(&ty, 2);
        all.ok.into_iter().next()
    }

    /// `HttpResponse::Ok().json(x)` and other calls on a response.
    fn chained(&mut self, x: &X, base: &X, name: &str, depth: u32) -> Option<Reply> {
        let E::Call(_, args) = &x.e else { return None };
        let of = self.one(base, depth + 1);
        if of.is_none() && !matches!(name, "into_response" | "into") {
            return self.by_type(x);
        }
        self.onto(of.unwrap_or(unread(None)), x, name, args, depth)
    }

    /// A response after the calls that change the variable it is in.
    fn changed(&mut self, name: &str, r: Reply, depth: u32) -> Reply {
        let calls: Vec<X> = self
            .l
            .changes
            .iter()
            .filter(|(on, _)| &**on == name)
            .map(|(_, x)| Rc::clone(x))
            .collect();
        let mut r = r;
        for x in calls {
            let E::Call(f, args) = &x.e else { continue };
            let E::Dot(_, what, _) = &f.e else { continue };
            let sets = [
                "set_body",
                "set_status",
                "set_content_type",
                "insert_header",
                "append_header",
                "set_header",
            ];
            if sets.contains(&&**what) {
                r = self.onto(r.clone(), &x, what, args, depth + 1).unwrap_or(r);
            }
        }
        r
    }

    /// A response after one more call on it.
    fn onto(&mut self, r: Reply, x: &X, name: &str, args: &[Arg], depth: u32) -> Option<Reply> {
        let arg = args.first().map(|a| Rc::clone(&a.v));
        let mut r = r;
        match name {
            "json" | "body_json" | "json_body" => {
                let body = self.with_body(JSON, arg.as_ref()?);
                return Some(Reply {
                    status: r.status,
                    ..body
                });
            }
            "body" | "body_string" | "set_body" | "message_body" => {
                let mime = r.mime.clone().filter(|_| r.schema.is_none());
                let arg = arg?;
                let body = self.one(&arg, depth + 1).unwrap_or_else(|| Reply {
                    status: None,
                    ..unread(None)
                });
                let nothing = matches!(&arg.e, E::Name(p, _) if p.last().is_some_and(|n| &**n == "Empty"))
                    || arg.path().is_some()
                        && matches!(&arg.e, E::Call(f, a) if a.is_empty()
                            && f.path().is_some_and(|p| p.ends_with("empty")));
                r.schema = body.schema.filter(|_| !nothing);
                r.unknown = body.unknown && !nothing;
                r.mime = mime.or(body.mime).filter(|_| r.schema.is_some());
            }
            "content_type" | "header" | "insert_header" | "append_header" | "set_header"
            | "with_header" | "with_content_type" | "set_content_type" => {
                let all: Vec<X> = args.iter().map(|a| Rc::clone(&a.v)).collect();
                let whole = Rc::new(Ex {
                    e: E::Tuple(all),
                    line: x.line,
                });
                let mime = if name.contains("content_type") {
                    arg.as_ref().and_then(|a| self.mime(a))
                } else {
                    self.mime_in(&whole)
                };
                if mime.is_some() {
                    r.mime = mime;
                }
            }
            "status" | "with_status" | "set_status" | "status_code" | "code" => {
                if let Some(s) = arg.as_ref().and_then(|a| self.status(a)) {
                    r.status = Some(s);
                }
            }
            "finish" | "build" | "end" => {
                if r.schema.is_none() {
                    r.mime = None;
                }
            }
            "streaming" | "stream" | "body_stream" => {
                let mime = r.mime.take().unwrap_or_else(|| BYTES.to_owned());
                r = Reply {
                    status: r.status,
                    ..reply(200, &mime, binary())
                };
            }
            // `format::render().view(..)` of loco.
            "view" | "template" | "html" => {
                r = Reply {
                    status: r.status,
                    ..self.plain(HTML, text())
                };
            }
            "text" => {
                r = Reply {
                    status: r.status,
                    ..self.plain(TEXT, text())
                };
            }
            "empty" => {
                r = Reply {
                    status: r.status,
                    ..empty(200)
                };
            }
            "redirect" => {
                r = empty(303);
            }
            _ => {}
        }
        Some(r)
    }

    /// The type of the content in a header: `(CONTENT_TYPE, "text/csv")`.
    fn mime_in(&self, x: &X) -> Option<String> {
        let mut pairs: Vec<(X, X)> = Vec::new();
        walk(x, &mut |x| {
            if let E::Tuple(items) = &x.e {
                if let [k, v] = &items[..] {
                    pairs.push((Rc::clone(k), Rc::clone(v)));
                }
            }
        });
        pairs.iter().find_map(|(k, v)| {
            let name = text_of(self.sink.p, k, &self.l).or_else(|| k.path())?;
            let name = name.rsplit('.').next()?.replace('_', "-");
            name.eq_ignore_ascii_case("content-type")
                .then(|| self.mime(v))?
        })
    }

    /// A media type as text or as a constant.
    fn mime(&self, x: &X) -> Option<String> {
        if let Some(s) = text_of(self.sink.p, x, &self.l) {
            let s = s.split(';').next().unwrap_or("").trim().to_owned();
            return s.contains('/').then_some(s);
        }
        if let E::Call(f, args) = &x.e {
            return match (&f.e, args.first()) {
                (E::Dot(Some(base), ..), _) => self.mime(base),
                (_, Some(a)) => self.mime(&a.v),
                _ => None,
            };
        }
        let path = x.path()?;
        let last = path.rsplit('.').next()?.to_ascii_uppercase();
        let last = last.trim_end_matches("_UTF_8");
        Some(
            match last {
                "APPLICATION_JSON" | "JSON" => JSON,
                "TEXT_HTML" | "HTML" => HTML,
                "TEXT_PLAIN" | "TEXT" | "PLAIN" | "PLAINTEXT" => TEXT,
                "APPLICATION_OCTET_STREAM" | "BYTE_STREAM" | "BINARY" | "OCTET_STREAM" => BYTES,
                "TEXT_CSV" | "CSV" => "text/csv",
                "IMAGE_PNG" | "PNG" => "image/png",
                "IMAGE_JPEG" | "JPEG" => "image/jpeg",
                "IMAGE_SVG" | "SVG" => "image/svg+xml",
                "TEXT_CSS" | "CSS" => "text/css",
                "TEXT_JAVASCRIPT" | "APPLICATION_JAVASCRIPT" | "JAVASCRIPT" => "text/javascript",
                "TEXT_XML" | "XML" | "APPLICATION_XML" => "application/xml",
                "APPLICATION_PDF" | "PDF" => "application/pdf",
                "FORM" | "APPLICATION_WWW_FORM_URLENCODED" => FORM,
                "TEXT_EVENT_STREAM" => SSE,
                _ => return None,
            }
            .to_owned(),
        )
    }

    /// Calls that make a response.
    fn made(&mut self, x: &X, depth: u32) -> Option<Reply> {
        let E::Call(f, args) = &x.e else { return None };
        let path = f.path()?;
        let arg = args.first().map(|a| Rc::clone(&a.v));
        let mut parts = path.rsplit('.');
        let last = parts.next().unwrap_or("");
        let owner = parts.next().unwrap_or("");
        let inside = |me: &mut Self| me.one(arg.as_ref()?, depth + 1);
        match (owner, last) {
            (_, "Ok" | "Some" | "Custom") if args.len() == 1 => return inside(self),
            (_, "ready" | "ok") if args.len() == 1 => return inside(self),
            ("Box" | "Arc", "pin" | "new") => return inside(self),
            (_, "Err") => {
                let all = arg.map(|a| self.failure(&a)).unwrap_or_default();
                return all.into_iter().next();
            }
            // Rocket's `status::Custom(Status::X, body)`.
            (_, "Custom") => {
                let mut r = self.one(&args.get(1)?.v, depth + 1).unwrap_or(unread(None));
                r.status = arg.as_ref().and_then(|a| self.status(a)).or(r.status);
                return Some(r);
            }
            ("Text", "Json") => return Some(self.plain(JSON, model::unknown_schema())),
            (_, "Json")
            | ("reply" | "format" | "Json" | "JsonPretty", "json")
            | ("Body", "from_json") => {
                return Some(self.with_body(JSON, arg.as_ref()?));
            }
            ("format", "empty_json") => return Some(self.plain(JSON, json!({"type": "object"}))),
            (_, "Html" | "RawHtml") | ("reply" | "format" | "Text", "html") => {
                return Some(self.plain(HTML, text()));
            }
            ("format", "text") | ("Text", "Plain") | (_, "PlainText" | "RawText") => {
                return Some(self.plain(TEXT, text()));
            }
            ("Text", "Xml") => return Some(self.plain("application/xml", text())),
            ("Text", "Csv") => return Some(self.plain("text/csv", text())),
            ("format", "empty") => return Some(empty(200)),
            ("format", "render") => return Some(unread(Some(200))),
            ("format", "redirect") => return Some(empty(303)),
            ("format", "view" | "template") => return Some(self.plain(HTML, text())),
            ("reply", "with_status") => {
                let mut r = inside(self).unwrap_or(unread(None));
                r.status = args.get(1).and_then(|a| self.status(&a.v)).or(r.status);
                return Some(r);
            }
            ("reply", "with_header") => return inside(self),
            ("reply" | "warp", "reply") => return Some(empty(200)),
            ("Sse" | "SseEvent" | "SSE", "new") => return Some(self.plain(SSE, text())),
            ("sse", "stream" | "reply") => return Some(self.plain(SSE, text())),
            ("NamedFile" | "StaticFile", _) => return Some(self.plain(BYTES, binary())),
            ("warp", "redirect") => return Some(empty(301)),
            ("redirect", kind) if self.fw == "warp" => {
                let status = match kind {
                    "permanent" => 308,
                    "see_other" => 303,
                    "temporary" => 307,
                    _ => 302,
                };
                return Some(empty(status));
            }
            (_, "create_permanent_redirect") => return Some(empty(308)),
            (_, "create_temporary_redirect") => return Some(empty(307)),
            ("Redirect", kind) => return Some(empty(self.redirect(kind, args.first()))),
            ("HttpResponse", "build" | "new") | ("Response", "new" | "with_status" | "builder") => {
                let status = arg.as_ref().and_then(|a| self.status(a));
                return Some(empty(status.unwrap_or(200)));
            }
            ("HttpResponse", kind) => return status_code(kind).map(empty),
            ("Response", "from") => return inside(self),
            ("helpers" | "http", "create_empty_response") | (_, "create_empty_response") => {
                return args.get(1).and_then(|a| self.status(&a.v)).map(empty);
            }
            (_, "create_response") => {
                let status = args.get(1).and_then(|a| self.status(&a.v));
                let mime = args.get(2).and_then(|a| self.mime(&a.v));
                let mime = mime.unwrap_or_else(|| BYTES.to_owned());
                let schema = match args.get(3) {
                    Some(a) if mime == JSON => self.serialized(&a.v),
                    Some(_) if mime.starts_with("text/") => text(),
                    _ => binary(),
                };
                return Some(Reply {
                    status,
                    ..reply(200, &mime, schema)
                });
            }
            _ => {}
        }
        let wrapped = WITH_STATUS.iter().find(|(n, _)| *n == last || *n == owner);
        if let Some((_, status)) = wrapped {
            let mut r = inside(self).unwrap_or(empty(200));
            if last.starts_with("HttpResponse") {
                r = self.with_body(JSON, arg.as_ref()?);
            }
            // `Created::new("/x").body(..)` names a place, not a body.
            if owner == "Created" {
                r = empty(201);
            }
            r.status = Some(*status);
            return Some(r);
        }
        if let Some((_, status)) = BARE.iter().find(|(n, _)| *n == last || *n == owner) {
            return Some(empty(*status));
        }
        self.own_call(x, &path, depth)
    }

    /// A function or a variant of the program.
    fn own_call(&mut self, x: &X, path: &str, depth: u32) -> Option<Reply> {
        let parts: Vec<Rc<str>> = path.split('.').map(Rc::from).collect();
        let parts = self.sink.p.expand(self.l.file, &parts);
        let program = self.sink.p;
        if let [.., owner, variant] = &parts[..] {
            let ty = Ty::new(owner, Vec::new());
            let known = program
                .decl(owner, self.l.file)
                .is_some_and(|d| d.variants.iter().any(|v| v.name == *variant));
            if known {
                return self.statuses_of(&ty, Some(variant)).into_iter().next();
            }
        }
        match self.own_answers(x, depth) {
            Some(all) => all.into_iter().next(),
            None => self.by_type(x),
        }
    }

    /// The JSON text of a value: `serde_json::to_string(&x).unwrap()`.
    fn serialized(&mut self, x: &X) -> Value {
        if let E::Name(parts, _) = &x.e {
            let set = match &parts[..] {
                [name] => self.l.vars.get(name).and_then(|(_, v)| v.clone()),
                _ => None,
            };
            return match set.filter(|v| !matches!(v.e, E::Name(..))) {
                Some(v) => self.serialized(&v),
                None => model::unknown_schema(),
            };
        }
        let mut of = None;
        walk(x, &mut |x| {
            if let E::Call(f, args) = &x.e {
                if let E::Dot(Some(on), what, _) = &f.e {
                    let json = matches!(&on.e, E::Macro(name, _) if name.ends_with("json"));
                    if json && matches!(&**what, "to_string" | "to_vec") {
                        of = Some(Rc::clone(on));
                    }
                }
                let made = f.path().is_some_and(|p| {
                    p.ends_with("to_string") || p.ends_with("to_vec") || p.ends_with("to_value")
                });
                if made && !args.is_empty() && of.is_none() {
                    of = args.first().map(|a| Rc::clone(&a.v));
                }
            }
        });
        match of {
            Some(v) => self.sink.value_schema(&v, &self.l),
            None => model::unknown_schema(),
        }
    }

    fn redirect(&self, kind: &str, arg: Option<&Arg>) -> i64 {
        if let Some(s) = arg.and_then(|a| self.status(&a.v)) {
            return s;
        }
        match kind {
            "permanent" => 308,
            "temporary" | "temporary_redirect" => 307,
            "to" if self.fw == "actix-web" => 307,
            "found" => 302,
            "moved" | "moved_permanent" | "moved_permanently" => 301,
            "new" if self.fw == "tide" => 302,
            _ => 303,
        }
    }

    // ----- failures -----

    /// The errors a function gives back itself.
    fn failures(&mut self, f: &Func, out: &mut Vec<Reply>) {
        let mut raised: Vec<X> = Vec::new();
        walk_all(&f.body(), &mut |x| match &x.e {
            E::Call(f, args) => {
                let last = f
                    .path()
                    .map(|p| p.rsplit('.').next().unwrap_or("").to_owned())
                    .or_else(|| match &f.e {
                        E::Dot(_, name, _) => Some(name.to_string()),
                        _ => None,
                    })
                    .unwrap_or_default();
                let errs = [
                    "Err",
                    "ok_or",
                    "ok_or_else",
                    "map_err",
                    "or_status",
                    "or_not_found",
                    "status",
                    "or_error",
                ];
                if errs.contains(&last.as_str()) {
                    raised.extend(args.iter().map(|a| Rc::clone(&a.v)));
                }
            }
            E::Macro(name, toks) if name.ends_with("bail") || name.ends_with("ensure") => {
                let parts = crate::langs::tokens::parse::args(f.d, f.file, toks);
                raised.extend(parts.iter().map(|a| Rc::clone(&a.v)));
            }
            _ => {}
        });
        for x in raised {
            for r in self.failure(&x) {
                if r.status.is_some_and(|s| s >= 400) {
                    add_reply(out, r);
                }
            }
        }
    }

    /// The reply for the value of an `Err`.
    fn failure(&mut self, x: &X) -> Vec<Reply> {
        match &x.e {
            E::Fun(f) => {
                let body = f.body();
                return body.last().map(|x| self.failure(x)).unwrap_or_default();
            }
            E::Block(body) => {
                return body.last().map(|x| self.failure(x)).unwrap_or_default();
            }
            E::Branch(_, arms) => {
                return arms
                    .iter()
                    .filter_map(|a| a.body.last().cloned())
                    .flat_map(|x| self.failure(&x))
                    .collect();
            }
            _ => {}
        }
        if let Some(status) = self.status(x).filter(|_| !matches!(x.e, E::Num(_))) {
            return vec![empty(status)];
        }
        // A variant of the program's error type.
        let path = match &x.e {
            E::Call(f, _) => f.path(),
            E::Make(Some(ty), _) => Some(ty.path.clone()),
            _ => x.path(),
        };
        if let Some(path) = path {
            let parts: Vec<Rc<str>> = path.split('.').map(Rc::from).collect();
            let parts = self.sink.p.expand(self.l.file, &parts);
            if let [.., owner, last] = &parts[..] {
                let ty = Ty::new(owner, Vec::new());
                let all = self.statuses_of(&ty, Some(last));
                if !all.is_empty() {
                    return all;
                }
            }
            // Helpers of the libraries name the status.
            let last = parts.last().map_or("", |l| l);
            let owner = parts.len().checked_sub(2).map_or("", |i| &parts[i]);
            let helper = last
                .strip_prefix("Error")
                .or_else(|| last.strip_prefix("for_"))
                .unwrap_or(last);
            let library = last != helper
                || matches!(
                    owner,
                    "StatusError" | "reject" | "Error" | "HttpError" | "errors"
                )
                || (owner.is_empty() && self.fw == "loco");
            if let Some(status) = status_code(helper).filter(|_| library) {
                // Actix writes the error itself as text.
                if last.starts_with("Error") && matches!(self.fw, "actix-web" | "ntex") {
                    return vec![reply(status, TEXT, text())];
                }
                return vec![unread(Some(status))];
            }
        }
        if let E::Call(..) = &x.e {
            if let Some(status) = self.first_status(x) {
                let body = self.one(x, 4).filter(|r| r.status == Some(status));
                return vec![body.unwrap_or(unread(Some(status)))];
            }
        }
        self.one(x, 4).into_iter().collect()
    }

    /// Salvo fills in a response it is handed: `res.render(..)`.
    fn set_on_response(&mut self, f: &Func, out: &mut Vec<Reply>) {
        let held: Vec<Rc<str>> = f
            .params
            .iter()
            .filter(|p| p.ty.is(&["Response"]))
            .filter_map(|p| p.names.last().cloned())
            .collect();
        if held.is_empty() {
            return;
        }
        let mut calls: Vec<(String, Option<X>)> = Vec::new();
        walk_all(&f.body(), &mut |x| {
            let E::Call(g, args) = &x.e else { return };
            let E::Dot(Some(base), name, _) = &g.e else {
                return;
            };
            let on = matches!(&base.e, E::Name(p, _) if p.len() == 1 && held.contains(&p[0]));
            if on {
                calls.push((name.to_string(), args.first().map(|a| Rc::clone(&a.v))));
            }
        });
        let mut status = None;
        // The status set last before a body belongs to it.
        for (name, arg) in calls {
            let Some(arg) = arg else { continue };
            match name.as_str() {
                "status_code" | "set_status_code" => {
                    if let Some(s) = status.replace(self.status(&arg).unwrap_or(200)) {
                        add_reply(out, empty(s));
                    }
                }
                "render" | "write_body" | "body" | "stuff" => {
                    if let Some(mut r) = self.one(&arg, 1) {
                        r.status = status.take().or(r.status);
                        add_reply(out, r);
                    }
                }
                "send_file" => add_reply(out, self.plain(BYTES, binary())),
                _ => {}
            }
        }
        if let Some(s) = status {
            // It holds for what the function returns after it.
            let returned = out
                .iter_mut()
                .find(|r| s < 400 && r.status.is_none() && r.schema.is_some());
            match returned {
                Some(r) => r.status = Some(s),
                None => add_reply(out, empty(s)),
            }
        }
        // Nothing rendered: the empty tail of the function says nothing more.
        if out.len() > 1 {
            out.retain(|r| r.schema.is_some() || r.status != Some(200) || r.unknown);
        }
    }
}

/// Values of the `return`s in a body, without those of closures in it.
fn returned(x: &X, out: &mut Vec<X>, depth: u32) {
    if depth > 200 {
        return;
    }
    match &x.e {
        E::Return(Some(v)) => out.push(Rc::clone(v)),
        E::Fun(_) => return,
        _ => {}
    }
    for part in x.parts() {
        returned(&part, out, depth + 1);
    }
}

/// What an alias stands for, with its type parameters filled in.
fn alias(d: &TypeDecl, ty: &Ty) -> Option<Ty> {
    let to = d.tuple.first()?;
    let fill = |t: &Ty| {
        d.generics
            .iter()
            .position(|g| **g == *t.name)
            .and_then(|i| ty.args.get(i).cloned())
            .unwrap_or_else(|| t.clone())
    };
    let mut out = fill(to);
    out.args = out.args.iter().map(fill).collect();
    Some(out)
}

fn defaulted(mut r: Reply) -> Reply {
    r.status = r.status.or(Some(200));
    r
}
