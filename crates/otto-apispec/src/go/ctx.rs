//! The request context: what a handler reads from it and sends through it.

use std::rc::Rc;

use super::eval::Interp;
use super::stdlib;
use super::types::{named, Ty};
use super::value::{Fw, Src, Val, K};
use crate::model::Place;

/// A parameter a handler reads.
#[derive(Clone, Debug)]
pub(crate) struct ParamUse {
    pub place: Place,
    pub name: String,
    pub ty: Ty,
    pub format: Option<&'static str>,
    pub default: Option<serde_json::Value>,
    /// `validate` rules when the parameter comes from a struct field.
    pub rules: String,
    pub description: Option<String>,
}

/// Which framework's struct tags say how a field is written and whether it is
/// required.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Style {
    #[default]
    Plain,
    /// Required unless the tag says `optional` or gives a default.
    GoZero,
    /// Required unless `omitempty` or `required:"false"`.
    Huma,
}

#[derive(Clone, Debug)]
pub(crate) enum BodyUse {
    Typed {
        mime: &'static str,
        ty: Ty,
        /// Fields of the struct that travel elsewhere, by their Go names.
        skip: Vec<String>,
        style: Style,
    },
    Field {
        name: String,
        file: bool,
        /// Text unless something says otherwise.
        ty: Ty,
        required: bool,
    },
    /// Read as bytes, or into something without a type.
    Raw,
}

#[derive(Clone)]
pub(crate) enum ReplyBody {
    None,
    Value(Val),
    /// The bytes of a file.
    File,
    Unknown,
}

#[derive(Clone)]
pub(crate) struct ReplyUse {
    pub status: Option<i64>,
    pub mime: Option<String>,
    pub body: ReplyBody,
    /// Only a status was set; a reply with a body may still follow.
    pub tentative: bool,
    pub style: Style,
}

/// What one handler does with the request.
#[derive(Clone, Default)]
pub(crate) struct Rec {
    pub params: Vec<ParamUse>,
    pub bodies: Vec<BodyUse>,
    pub replies: Vec<ReplyUse>,
    /// Hands over to the next handler.
    pub next: bool,
    /// Content type that was set before handing over.
    pub sets_mime: Option<String>,
    /// Asks for a user name and a password, or reads `Authorization` itself.
    pub basic: bool,
    pub bearer: bool,
    /// A body that cannot be read is answered with 400 by the framework.
    pub checks_body: bool,
    /// Looks at the method of the request.
    pub asks_method: bool,
    /// Passes the request on to another service.
    pub forwards: bool,
    /// Functions that got the request but could not be read.
    pub unresolved: Vec<String>,
}

const JSON: &str = "application/json";
const FORM: &str = "application/x-www-form-urlencoded";
const TEXT: &str = "text/plain";
const MULTIPART: &str = "multipart/form-data";
/// A file whose name does not tell what it is.
pub(crate) const ANY_FILE: &str = "*/*";

/// Media type of a file by its extension, as Go's `mime` package has it.
pub(crate) fn file_mime(name: &str) -> &'static str {
    let extension = match name.rsplit_once('.') {
        Some((_, e)) => e.to_ascii_lowercase(),
        None => return ANY_FILE,
    };
    match extension.as_str() {
        "txt" | "text" => TEXT,
        "html" | "htm" => "text/html",
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "json" | "map" => JSON,
        "xml" => "text/xml",
        "csv" => "text/csv",
        "ico" => "image/x-icon",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "wasm" => "application/wasm",
        _ => ANY_FILE,
    }
}

impl Interp<'_> {
    pub fn param(&mut self, place: Place, name: &Val, ty: Ty, default: Option<&Val>) -> Val {
        let src = |n: &str| match place {
            Place::Path => Src::Path(n.to_owned()),
            Place::Query => Src::Query(n.to_owned()),
            Place::Header => Src::Header(n.to_owned()),
            // A cookie is text whatever happens to it afterwards.
            Place::Cookie => Src::Header(String::new()),
        };
        let mut from = None;
        for option in name.options() {
            let Some(text) = option.as_str() else {
                continue;
            };
            if place == Place::Header && text.eq_ignore_ascii_case("authorization") {
                if let Some(rec) = &mut self.rec {
                    rec.bearer = true;
                }
            }
            let text = if place == Place::Path {
                text.trim_end_matches('?')
            } else {
                text
            };
            if text.is_empty() {
                continue;
            }
            from = Some(src(text));
            let default = default.and_then(|d| match &d.k {
                K::Str(s) if !s.is_empty() => Some(serde_json::json!(s)),
                K::Int(i) => Some(serde_json::json!(i)),
                K::Bool(b) => Some(serde_json::json!(b)),
                _ => None,
            });
            let Some(rec) = &mut self.rec else { continue };
            let known = rec
                .params
                .iter_mut()
                .find(|p| p.place == place && p.name == text);
            match known {
                Some(p) => {
                    if p.ty.is_string() && !ty.is_string() {
                        p.ty = ty.clone();
                    }
                    p.default = p.default.take().or(default);
                }
                None => rec.params.push(ParamUse {
                    place,
                    name: text.to_owned(),
                    ty: ty.clone(),
                    format: None,
                    default,
                    rules: String::new(),
                    description: None,
                }),
            }
        }
        Val {
            ty,
            k: K::None,
            at: None,
            src: from,
        }
    }

    /// A parameter read as text was turned into something more exact.
    pub fn refine(&mut self, val: &Val, ty: Ty, format: Option<&'static str>) {
        let (place, name) = match &val.src {
            Some(Src::Path(n)) => (Place::Path, n),
            Some(Src::Query(n)) => (Place::Query, n),
            Some(Src::Header(n)) => (Place::Header, n),
            _ => return,
        };
        if let Some(rec) = &mut self.rec {
            for p in &mut rec.params {
                if p.place == place && p.name == *name && p.ty.is_string() {
                    p.ty = ty.clone();
                    p.format = p.format.or(format);
                }
            }
        }
    }

    /// Every field of a struct filled from the query, the headers or the path.
    pub fn struct_params(&mut self, target: &Val, tag: &str, place: Place) {
        let fields = self.tagged_fields(&target.ty, tag, 0);
        for (name, ty, rules, description) in fields {
            let Some(rec) = &mut self.rec else { return };
            if !rec
                .params
                .iter()
                .any(|p| p.place == place && p.name == name)
            {
                rec.params.push(ParamUse {
                    place,
                    name,
                    ty,
                    format: None,
                    default: None,
                    rules,
                    description,
                });
            }
        }
    }

    fn tagged_fields(
        &self,
        ty: &Ty,
        tag: &str,
        depth: u8,
    ) -> Vec<(String, Ty, String, Option<String>)> {
        let mut out = Vec::new();
        let Ty::Struct(body, binds) = self.repo.underlying(ty.base()) else {
            return out;
        };
        if depth > 5 {
            return out;
        }
        for (field, embedded) in self.repo.struct_fields(&body, &binds).iter().cloned() {
            let name = tag_value(&field.tag, tag)
                .map(|t| t.split(',').next().unwrap_or("").to_owned())
                .unwrap_or_default();
            if name == "-" {
                continue;
            }
            if name.is_empty() {
                if embedded {
                    out.extend(self.tagged_fields(&field.ty, tag, depth + 1));
                    continue;
                }
                if !field.go_name.starts_with(|c: char| c.is_uppercase()) {
                    continue;
                }
            }
            let name = if name.is_empty() {
                field.go_name.clone()
            } else {
                name
            };
            let rules = tag_value(&field.tag, "validate")
                .or_else(|| tag_value(&field.tag, "binding"))
                .unwrap_or_default();
            out.push((name, field.ty, rules, field.node.trailing_comment()));
        }
        out
    }

    /// The body is decoded into `target`.
    pub fn decode_body(&mut self, mime: &'static str, target: &Val) {
        let ty = target.ty.base().clone();
        let loose = matches!(
            self.repo.underlying(&ty),
            Ty::Any | Ty::Unknown | Ty::Iface(..) | Ty::Other
        );
        let mime = if mime == FORM && self.holds_file(&ty, 0) {
            MULTIPART
        } else {
            mime
        };
        if let Some(rec) = &mut self.rec {
            rec.bodies.push(if loose {
                BodyUse::Raw
            } else {
                BodyUse::Typed {
                    mime,
                    ty,
                    skip: Vec::new(),
                    style: Style::Plain,
                }
            });
        }
    }

    /// The body is decoded by its `Content-Type`: every kind the fields have
    /// tags for is taken.
    pub fn decode_by_type(&mut self, target: &Val) {
        for mime in self.body_kinds(&target.ty, &[]) {
            self.decode_body(mime, target);
        }
    }

    /// Kinds of body a struct has tags for. `skip` fields travel elsewhere.
    pub fn body_kinds(&self, ty: &Ty, skip: &[String]) -> Vec<&'static str> {
        let ty = ty.base();
        let has = |tag: &str| self.has_tag(ty, tag, skip, 0);
        let (json, form, xml) = (has("json"), has("form"), has("xml"));
        let mut out = Vec::new();
        if json || !(form || xml) {
            out.push(JSON);
        }
        if form {
            out.push(if self.holds_file(ty, 0) {
                MULTIPART
            } else {
                FORM
            });
        }
        if xml {
            out.push("application/xml");
        }
        out
    }

    /// Whether a field of a struct, or of one embedded in it, has a tag.
    fn has_tag(&self, ty: &Ty, tag: &str, skip: &[String], depth: u8) -> bool {
        let Ty::Struct(body, binds) = self.repo.underlying(ty.base()) else {
            return false;
        };
        depth < 6
            && self
                .repo
                .struct_fields(&body, &binds)
                .iter()
                .filter(|(f, _)| !skip.contains(&f.go_name))
                .any(|(f, embedded)| {
                    tag_value(&f.tag, tag).is_some_and(|v| v != "-")
                        || (*embedded && self.has_tag(&f.ty, tag, skip, depth + 1))
                })
    }

    /// Whether a form struct takes an uploaded file.
    fn holds_file(&self, ty: &Ty, depth: u8) -> bool {
        let Ty::Struct(body, binds) = self.repo.underlying(ty.base()) else {
            return false;
        };
        depth < 6
            && self
                .repo
                .struct_fields(&body, &binds)
                .iter()
                .any(|(f, embedded)| {
                    let ty = match &f.ty {
                        Ty::Slice(inner) => inner.as_ref(),
                        ty => ty,
                    };
                    ty.is_named(|p| p == "mime/multipart", &["FileHeader", "File"])
                        || (*embedded && self.holds_file(&f.ty, depth + 1))
                })
    }

    pub fn raw_body(&mut self) -> Val {
        if let Some(rec) = &mut self.rec {
            rec.bodies.push(BodyUse::Raw);
        }
        Val::from_request(Ty::Slice(Rc::new(Ty::Basic("byte"))), Src::Body)
    }

    /// A value looked up in the form and in the query, as `r.FormValue` does.
    /// Without a body only the query is left.
    pub fn form_value(&mut self, name: &Val, ty: Ty) -> Val {
        let bodiless = matches!(
            self.method.as_str(),
            "GET" | "HEAD" | "DELETE" | "OPTIONS" | "TRACE" | "CONNECT"
        );
        if bodiless {
            return self.param(Place::Query, name, ty, None);
        }
        self.form_field(name, false);
        Val::of(ty)
    }

    /// A file is sent, and its name tells the content type.
    pub fn send_file(&mut self, status: Option<&Val>, path: Option<&Val>) -> Val {
        let mime = self.st.mime.clone();
        let mime = mime.unwrap_or_else(|| {
            let known = path.and_then(Val::as_str).map(file_mime);
            known.unwrap_or(ANY_FILE).to_owned()
        });
        self.reply(status, Some(&mime), ReplyBody::File)
    }

    /// Bytes of a value encoded by hand. Nobody said what they are, so the
    /// server calls them text.
    pub fn send_encoded(&mut self, status: Option<&Val>, val: Val, form: &'static str) -> Val {
        let mime = self.st.mime.clone().unwrap_or_else(|| TEXT.to_owned());
        let body = Val::with(Ty::Unknown, K::Encoded(Rc::new(val), form));
        self.reply(status, Some(&mime), ReplyBody::Value(body))
    }

    pub fn form_field(&mut self, name: &Val, file: bool) {
        for option in name.options() {
            if let (Some(name), Some(rec)) = (option.as_str(), &mut self.rec) {
                rec.bodies.push(BodyUse::Field {
                    name: name.to_owned(),
                    file,
                    ty: Ty::Basic("string"),
                    required: false,
                });
            }
        }
    }

    /// Numbers a status value can be; `None` stands for one that is not known.
    fn statuses(&mut self, vals: &[Val]) -> Vec<Option<i64>> {
        let mut out: Vec<Option<i64>> = Vec::new();
        for val in vals {
            for option in val.options() {
                let found = match &option.k {
                    K::Int(i) => vec![Some(*i)],
                    K::Ret(f, index) => {
                        let f = Rc::clone(f);
                        let rec = self.rec.take();
                        let all = self.call_fn(&f, Vec::new(), None);
                        self.rec = rec;
                        let one = super::eval::component(&all, *index);
                        one.options().iter().map(Val::as_int).collect()
                    }
                    _ => vec![None],
                };
                for status in found {
                    if !out.contains(&status) {
                        out.push(status);
                    }
                }
            }
        }
        // 0 is a status that was never set on that path.
        if out.len() > 1 {
            out.retain(|s| *s != Some(0));
        }
        out.into_iter()
            .map(|s| s.filter(|s| (100..600).contains(s)))
            .collect()
    }

    /// A reply is sent with this status, or the one set before.
    pub fn reply(&mut self, status: Option<&Val>, mime: Option<&str>, body: ReplyBody) -> Val {
        if self.rec.is_none() {
            return Val::sent();
        }
        let statuses = match status {
            Some(val) => self.statuses(std::slice::from_ref(val)),
            None if self.st.status.is_empty() => vec![Some(200)],
            None => {
                let set = self.st.status.clone();
                self.statuses(&set)
            }
        };
        let mime = mime.map(str::to_owned).or_else(|| self.st.mime.clone());
        if let Some(rec) = &mut self.rec {
            for status in statuses {
                if rec.replies.len() < 400 {
                    rec.replies.push(ReplyUse {
                        status,
                        mime: mime.clone(),
                        body: body.clone(),
                        tentative: false,
                        style: Style::Plain,
                    });
                }
            }
        }
        Val::sent()
    }

    pub fn set_status(&mut self, status: &Val) {
        self.st.status = vec![status.clone()];
        if self.rec.is_none() {
            return;
        }
        let statuses = self.statuses(std::slice::from_ref(status));
        if let Some(rec) = &mut self.rec {
            for status in statuses.into_iter().flatten() {
                rec.replies.push(ReplyUse {
                    status: Some(status),
                    mime: None,
                    body: ReplyBody::None,
                    tentative: true,
                    style: Style::Plain,
                });
            }
        }
    }

    pub fn set_header(&mut self, name: &Val, value: &Val) {
        if name
            .as_str()
            .is_some_and(|n| n.eq_ignore_ascii_case("content-type"))
        {
            self.st.mime = value.as_str().map(plain_mime);
        }
    }

    /// Bytes or text sent as they are.
    pub fn send_raw(
        &mut self,
        status: Option<&Val>,
        val: Option<&Val>,
        default: &'static str,
    ) -> Val {
        let Some(val) = val else {
            return self.reply(status, None, ReplyBody::None);
        };
        if let K::Encoded(inner, mime) = &val.k {
            let (inner, form) = (inner.as_ref().clone(), *mime);
            return self.send_encoded(status, inner, form);
        }
        let mime = self.st.mime.clone();
        if mime.as_deref().unwrap_or(default) == TEXT {
            return self.reply(
                status,
                Some(TEXT),
                ReplyBody::Value(Val::of(Ty::Basic("string"))),
            );
        }
        let mime = mime.unwrap_or_else(|| default.to_owned());
        self.reply(status, Some(&mime), ReplyBody::Unknown)
    }

    /// A method called on a request context.
    pub fn ctx_call(&mut self, fw: Fw, name: &str, args: &[Val]) -> Val {
        match fw {
            Fw::Fiber => self.fiber_call(name, args),
            Fw::Gin => self.gin_call(name, args),
            Fw::Echo => self.echo_call(name, args),
            Fw::Request | Fw::Writer => self.http_call(fw, name, args),
            Fw::Hertz => self.hertz_call(name, args),
            Fw::Iris => self.iris_call(name, args),
            Fw::Beego => self.beego_call(name, args),
            Fw::Controller => self.controller_call(name, args),
            Fw::RestRequest | Fw::RestResponse => self.restful_call(fw, name, args),
            Fw::RouterParams => matches!(name, "ByName" | "Get").then(|| {
                let blank = Val::unknown();
                let first = args.first().unwrap_or(&blank);
                self.param(Place::Path, first, Ty::Basic("string"), None)
            }),
        }
        .unwrap_or_else(Val::unknown)
    }

    fn fiber_call(&mut self, name: &str, args: &[Val]) -> Option<Val> {
        let string = || Ty::Basic("string");
        let blank = Val::unknown();
        let first = args.first().unwrap_or(&blank);
        let second = args.get(1);
        let ctx = || Val::with(Ty::Unknown, K::Ctx(Fw::Fiber));
        let pair = |val: Val| tuple(vec![val, Val::of(Ty::Basic("error"))]);
        Some(match name {
            "Params" => self.param(Place::Path, first, string(), second),
            "ParamsInt" => {
                let val = self.param(Place::Path, first, Ty::Basic("int"), second);
                pair(val)
            }
            "AllParams" => Val::from_request(string_map(), Src::PathMap),
            "Query" => self.param(Place::Query, first, string(), second),
            "QueryInt" => self.param(Place::Query, first, Ty::Basic("int"), second),
            "QueryBool" => self.param(Place::Query, first, Ty::Basic("bool"), second),
            "QueryFloat" => self.param(Place::Query, first, Ty::Basic("float64"), second),
            "Queries" => Val::from_request(string_map(), Src::QueryMap),
            "Get" => self.param(Place::Header, first, string(), second),
            "GetReqHeaders" => Val::from_request(string_map(), Src::HeaderMap),
            "Cookies" => self.param(Place::Cookie, first, string(), second),
            "FormValue" => self.form_value(first, string()),
            "FormFile" => {
                self.form_field(first, true);
                pair(uploaded_file())
            }
            "MultipartForm" => pair(multipart_form()),
            "Body" | "BodyRaw" => self.raw_body(),
            "BodyParser" => {
                self.decode_by_type(first);
                Val::of(Ty::Basic("error"))
            }
            "QueryParser" => {
                self.struct_params(first, "query", Place::Query);
                Val::of(Ty::Basic("error"))
            }
            "ReqHeaderParser" => {
                self.struct_params(first, "reqHeader", Place::Header);
                Val::of(Ty::Basic("error"))
            }
            "ParamsParser" => {
                self.struct_params(first, "params", Place::Path);
                Val::of(Ty::Basic("error"))
            }
            "CookieParser" => {
                self.struct_params(first, "cookie", Place::Cookie);
                Val::of(Ty::Basic("error"))
            }
            "Bind" => Val::with(Ty::Unknown, K::Part(Fw::Fiber, Rc::new("Bind".to_owned()))),
            "Status" => {
                self.set_status(first);
                ctx()
            }
            "Type" => {
                self.st.mime = match first.as_str() {
                    Some("xml" | ".xml") => Some("application/xml".to_owned()),
                    Some(name) => Some(file_mime(&format!(".{}", name.trim_start_matches('.'))))
                        .filter(|m| *m != ANY_FILE)
                        .map(str::to_owned),
                    None => None,
                };
                ctx()
            }
            "Set" => {
                if let Some(value) = second {
                    self.set_header(first, value);
                }
                Val::unknown()
            }
            // Without a body of its own the answer says the status in words.
            "SendStatus" => {
                let words = ReplyBody::Value(Val::of(string()));
                self.reply(Some(first), Some(TEXT), words)
            }
            "JSON" | "JSONP" | "Format" => {
                let own = self.st.mime.clone().filter(|m| m.contains("json"));
                let mime = second
                    .and_then(|m| m.as_str())
                    .map(plain_mime)
                    .or(own)
                    .unwrap_or_else(|| JSON.to_owned());
                self.reply(None, Some(&mime), ReplyBody::Value(first.clone()))
            }
            "XML" => self.reply(
                None,
                Some("application/xml"),
                ReplyBody::Value(first.clone()),
            ),
            "SendString" | "WriteString" => self.send_raw(None, Some(first), TEXT),
            "Send" | "Write" => self.send_raw(None, Some(first), TEXT),
            "SendFile" | "Download" => self.send_file(None, Some(first)),
            "SendStream" | "SendStreamWriter" => {
                let mime = self.st.mime.clone();
                self.reply(
                    None,
                    Some(mime.as_deref().unwrap_or("application/octet-stream")),
                    ReplyBody::Unknown,
                )
            }
            "Render" => self.reply(None, Some("text/html"), ReplyBody::Value(Val::of(string()))),
            // The next version of Fiber splits the context and the redirect.
            "Req" | "Res" => ctx(),
            "Redirect" if args.is_empty() => Val::with(
                Ty::Unknown,
                K::Part(Fw::Fiber, Rc::new("Redirect".to_owned())),
            ),
            "Redirect" | "RedirectToRoute" | "RedirectBack" => {
                let code = args
                    .iter()
                    .rev()
                    .find(|a| a.as_int().is_some())
                    .cloned()
                    .unwrap_or_else(|| Val::int(302));
                self.reply(Some(&code), None, ReplyBody::None)
            }
            "Next" => self.next(),
            "Request" | "Response" | "Context" | "RequestCtx" => {
                Val::with(Ty::Unknown, K::Part(Fw::Fiber, Rc::new(name.to_owned())))
            }
            "UserContext" => Val::of(named("context", "Context")),
            "Locals" => Val::unknown(),
            "Path" | "OriginalURL" | "Method" | "IP" | "Hostname" | "BaseURL" | "Protocol"
            | "Subdomains" | "Port" | "Accepts" => Val::of(string()),
            "Is" | "Secure" | "Fresh" | "IsFromLocal" | "XHR" => Val::of(Ty::Basic("bool")),
            _ => return None,
        })
    }

    pub fn next(&mut self) -> Val {
        let mime = self.st.mime.clone();
        if let Some(rec) = &mut self.rec {
            rec.next = true;
            rec.sets_mime = rec.sets_mime.take().or(mime);
        }
        Val::sent()
    }

    fn gin_call(&mut self, name: &str, args: &[Val]) -> Option<Val> {
        let string = || Ty::Basic("string");
        let blank = Val::unknown();
        let first = args.first().unwrap_or(&blank);
        let second = args.get(1);
        let pair = |val: Val| tuple(vec![val, Val::of(Ty::Basic("bool"))]);
        let error = || Val::of(Ty::Basic("error"));
        // Unlike `ShouldBind…` these answer 400 themselves.
        if let (true, Some(rec)) = (name.starts_with("Bind"), &mut self.rec) {
            rec.checks_body = true;
        }
        Some(match name {
            "Param" => self.param(Place::Path, first, string(), None),
            "Query" => self.param(Place::Query, first, string(), None),
            "DefaultQuery" => self.param(Place::Query, first, string(), second),
            "GetQuery" => {
                let val = self.param(Place::Query, first, string(), None);
                pair(val)
            }
            "QueryArray" => self.param(Place::Query, first, Ty::Slice(Rc::new(string())), None),
            "GetHeader" => self.param(Place::Header, first, string(), None),
            "Cookie" => {
                let val = self.param(Place::Cookie, first, string(), None);
                tuple(vec![val, error()])
            }
            "PostForm" | "DefaultPostForm" => {
                self.form_field(first, false);
                Val::of(string())
            }
            "FormFile" => {
                self.form_field(first, true);
                tuple(vec![uploaded_file(), error()])
            }
            "MultipartForm" => tuple(vec![multipart_form(), error()]),
            "GetRawData" => {
                let body = self.raw_body();
                tuple(vec![body, error()])
            }
            // Without a body the same call reads the query.
            "ShouldBind" | "Bind" if self.method == "GET" => {
                self.struct_params(first, "form", Place::Query);
                error()
            }
            "ShouldBind" | "Bind" => {
                self.decode_by_type(first);
                error()
            }
            "ShouldBindJSON" | "BindJSON" | "ShouldBindBodyWith" | "ShouldBindBodyWithJSON" => {
                self.decode_body(JSON, first);
                error()
            }
            "ShouldBindXML" | "BindXML" => {
                self.decode_body("application/xml", first);
                error()
            }
            "ShouldBindQuery" | "BindQuery" => {
                self.struct_params(first, "form", Place::Query);
                error()
            }
            "ShouldBindUri" | "BindUri" => {
                self.struct_params(first, "uri", Place::Path);
                error()
            }
            "ShouldBindHeader" | "BindHeader" => {
                self.struct_params(first, "header", Place::Header);
                error()
            }
            "JSON"
            | "IndentedJSON"
            | "PureJSON"
            | "SecureJSON"
            | "AsciiJSON"
            | "AbortWithStatusJSON" => {
                let body = second.cloned().unwrap_or_else(Val::unknown);
                self.reply(Some(first), Some(JSON), ReplyBody::Value(body))
            }
            "XML" => {
                let body = second.cloned().unwrap_or_else(Val::unknown);
                self.reply(Some(first), Some("application/xml"), ReplyBody::Value(body))
            }
            "String" => self.reply(Some(first), Some(TEXT), ReplyBody::Value(Val::of(string()))),
            "HTML" => self.reply(
                Some(first),
                Some("text/html"),
                ReplyBody::Value(Val::of(string())),
            ),
            "Data" => {
                self.st.mime = second.and_then(|m| m.as_str()).map(plain_mime);
                self.send_raw(Some(first), args.get(2), "application/octet-stream")
            }
            "File" | "FileAttachment" | "FileFromFS" => self.send_file(None, Some(first)),
            "DataFromReader" => {
                let mime = args.get(2).and_then(Val::as_str).map(plain_mime);
                self.reply(
                    Some(first),
                    Some(mime.as_deref().unwrap_or(ANY_FILE)),
                    ReplyBody::File,
                )
            }
            "Status" => {
                self.set_status(first);
                Val::unknown()
            }
            "AbortWithStatus" | "AbortWithError" => self.reply(Some(first), None, ReplyBody::None),
            "Redirect" => self.reply(Some(first), None, ReplyBody::None),
            "Header" => {
                if let Some(value) = second {
                    self.set_header(first, value);
                }
                Val::unknown()
            }
            "Next" => self.next(),
            "Abort" => Val::unknown(),
            "ClientIP" | "FullPath" | "ContentType" => Val::of(string()),
            _ => return None,
        })
    }

    fn echo_call(&mut self, name: &str, args: &[Val]) -> Option<Val> {
        let string = || Ty::Basic("string");
        let blank = Val::unknown();
        let first = args.first().unwrap_or(&blank);
        let second = args.get(1);
        let error = || Val::of(Ty::Basic("error"));
        Some(match name {
            "Param" => self.param(Place::Path, first, string(), None),
            "QueryParam" => self.param(Place::Query, first, string(), None),
            "QueryParams" => Val::from_request(string_map(), Src::QueryMap),
            "FormValue" => self.form_value(first, string()),
            "FormFile" => {
                self.form_field(first, true);
                tuple(vec![uploaded_file(), error()])
            }
            "MultipartForm" => tuple(vec![multipart_form(), error()]),
            "Cookie" => {
                let val = self.param(Place::Cookie, first, string(), None);
                tuple(vec![val, error()])
            }
            "Bind" => {
                // The query counts only for requests that have no body, and the
                // headers never do.
                let all = [("param", Place::Path), ("query", Place::Query)];
                let query = matches!(self.method.as_str(), "GET" | "HEAD" | "DELETE" | "");
                let (tags, unread) = if query {
                    (&all[..], &["header"][..])
                } else {
                    (&all[..1], &["header", "query"][..])
                };
                self.bind_tagged(first, tags, unread, Style::Plain);
                Val::one_of(vec![
                    Val::with(Ty::Basic("error"), K::Nil),
                    stdlib::http_error("echo", Val::int(400), None),
                ])
            }
            "JSON" | "JSONPretty" => {
                let body = second.cloned().unwrap_or_else(Val::unknown);
                self.reply(Some(first), Some(JSON), ReplyBody::Value(body))
            }
            "XML" | "XMLPretty" => {
                let body = second.cloned().unwrap_or_else(Val::unknown);
                self.reply(Some(first), Some("application/xml"), ReplyBody::Value(body))
            }
            "String" => self.reply(Some(first), Some(TEXT), ReplyBody::Value(Val::of(string()))),
            "HTML" => self.reply(
                Some(first),
                Some("text/html"),
                ReplyBody::Value(Val::of(string())),
            ),
            "Blob" | "JSONBlob" | "Stream" => {
                let mime = if name == "JSONBlob" {
                    JSON.to_owned()
                } else {
                    second
                        .and_then(|m| m.as_str())
                        .map(plain_mime)
                        .unwrap_or_else(|| "application/octet-stream".to_owned())
                };
                self.reply(Some(first), Some(&mime), ReplyBody::Unknown)
            }
            "File" | "FileFS" | "Attachment" | "Inline" => self.send_file(None, Some(first)),
            "NoContent" | "Redirect" => self.reply(Some(first), None, ReplyBody::None),
            "Request" => Val::with(Ty::Unknown, K::Ctx(Fw::Request)),
            "Response" => Val::with(Ty::Unknown, K::Ctx(Fw::Writer)),
            "Path" | "RealIP" => Val::of(string()),
            _ => return None,
        })
    }

    pub fn http_call(&mut self, fw: Fw, name: &str, args: &[Val]) -> Option<Val> {
        let string = || Ty::Basic("string");
        let blank = Val::unknown();
        let first = args.first().unwrap_or(&blank);
        let error = || Val::of(Ty::Basic("error"));
        Some(match (fw, name) {
            (Fw::Request, "PathValue") => self.param(Place::Path, first, string(), None),
            (Fw::Request, "FormValue") => self.form_value(first, string()),
            (Fw::Request, "PostFormValue") => {
                self.form_field(first, false);
                Val::of(string())
            }
            (Fw::Request, "FormFile") => {
                self.form_field(first, true);
                tuple(vec![Val::unknown(), uploaded_file(), error()])
            }
            (Fw::Request, "Cookie") => {
                let val = self.param(Place::Cookie, first, string(), None);
                tuple(vec![val, error()])
            }
            (Fw::Request, "BasicAuth") => {
                let bearer = self.rec.as_ref().is_some_and(|r| r.bearer);
                self.param(Place::Header, &Val::str("Authorization"), string(), None);
                if let Some(rec) = &mut self.rec {
                    rec.basic = true;
                    rec.bearer = bearer;
                }
                tuple(vec![
                    Val::of(string()),
                    Val::of(string()),
                    Val::of(Ty::Basic("bool")),
                ])
            }
            (Fw::Request, "Context") => Val::of(named("context", "Context")),
            (Fw::Request, "WithContext" | "Clone") => Val::with(Ty::Unknown, K::Ctx(Fw::Request)),
            (Fw::Writer, "Header") => Val::with(
                Ty::Unknown,
                K::Part(Fw::Writer, Rc::new("Header".to_owned())),
            ),
            (Fw::Writer, "WriteHeader") => {
                self.set_status(first);
                Val::unknown()
            }
            (Fw::Writer, "Write" | "WriteString") => {
                self.send_raw(None, Some(first), TEXT);
                tuple(vec![Val::of(Ty::Basic("int")), error()])
            }
            _ => return None,
        })
    }

    /// A field of something reached through the context.
    pub fn part_field(&mut self, base: &Val, name: &str) -> Option<Val> {
        match &base.k {
            K::Ctx(Fw::Gin) => match name {
                "Request" => Some(Val::with(Ty::Unknown, K::Ctx(Fw::Request))),
                "Writer" => Some(Val::with(Ty::Unknown, K::Ctx(Fw::Writer))),
                _ => None,
            },
            K::Ctx(Fw::Hertz) => match name {
                "Request" | "Response" => Some(Val::with(
                    Ty::Unknown,
                    K::Part(Fw::Fiber, Rc::new(name.to_owned())),
                )),
                _ => None,
            },
            K::Ctx(Fw::Controller) if name == "Ctx" => {
                Some(Val::with(Ty::Unknown, K::Ctx(Fw::Beego)))
            }
            K::Ctx(Fw::Beego) => match name {
                "Input" | "Output" => Some(Val::with(
                    Ty::Unknown,
                    K::Part(Fw::Beego, Rc::new(name.to_owned())),
                )),
                "Request" => Some(Val::with(Ty::Unknown, K::Ctx(Fw::Request))),
                "ResponseWriter" => Some(Val::with(Ty::Unknown, K::Ctx(Fw::Writer))),
                _ => None,
            },
            K::Ctx(Fw::RestRequest) if name == "Request" => {
                Some(Val::with(Ty::Unknown, K::Ctx(Fw::Request)))
            }
            K::Ctx(Fw::RestResponse) if name == "ResponseWriter" => {
                Some(Val::with(Ty::Unknown, K::Ctx(Fw::Writer)))
            }
            K::Part(Fw::Beego, path) if path.as_str() == "Input" && name == "RequestBody" => {
                Some(self.raw_body())
            }
            K::Ctx(Fw::Request) => match name {
                "URL" => Some(Val::with(
                    Ty::Unknown,
                    K::Part(Fw::Request, Rc::new("URL".to_owned())),
                )),
                "Header" => Some(Val::from_request(string_map(), Src::HeaderMap)),
                "Body" => Some(self.raw_body()),
                "Form" => Some(Val::from_request(string_map(), Src::FormMap)),
                "PostForm" => Some(Val::from_request(string_map(), Src::PostMap)),
                "MultipartForm" => Some(multipart_form()),
                "Method" if !self.method.is_empty() => {
                    if let Some(rec) = &mut self.rec {
                        rec.asks_method = true;
                    }
                    Some(Val::str(self.method.clone()))
                }
                "Method" | "Host" | "RemoteAddr" | "RequestURI" => {
                    Some(Val::of(Ty::Basic("string")))
                }
                _ => None,
            },
            K::Part(_, path) if path.as_str() == "MultipartForm" => match name {
                "Value" => Some(Val::from_request(string_map(), Src::PostMap)),
                "File" => Some(Val::from_request(
                    Ty::Map(
                        Rc::new(Ty::Basic("string")),
                        Rc::new(Ty::Slice(Rc::new(uploaded_file().ty))),
                    ),
                    Src::FileMap,
                )),
                _ => None,
            },
            K::Part(Fw::Request, part) if part.as_str() == "URL" && name == "Path" => {
                Some(self.request_path())
            }
            K::Part(fw, path) => {
                let next = format!("{path}.{name}");
                Some(Val::with(Ty::Unknown, K::Part(*fw, Rc::new(next))))
            }
            _ => None,
        }
    }

    fn request_path(&self) -> Val {
        match &self.path {
            Some(path) => Val::str(path.clone()),
            None => Val::of(Ty::Basic("string")),
        }
    }

    /// An element of the query, the headers or the path parameters.
    pub fn part_item(&mut self, base: &Val, key: &Val) -> Option<Val> {
        let string = Ty::Basic("string");
        match &base.src {
            Some(Src::QueryMap) => Some(self.param(Place::Query, key, string, None)),
            Some(Src::HeaderMap) => Some(self.param(Place::Header, key, string, None)),
            Some(Src::PathMap) => Some(self.param(Place::Path, key, string, None)),
            Some(Src::FormMap) => Some(self.form_value(key, string)),
            Some(from @ (Src::PostMap | Src::FileMap)) => {
                self.form_field(key, *from == Src::FileMap);
                Some(Val::of(base.ty.elem()))
            }
            // `headers["X"][0]`
            Some(Src::Query(_) | Src::Header(_)) if matches!(base.k, K::None) => Some(base.clone()),
            _ => None,
        }
    }

    /// A method called on something reached through the context.
    pub fn part_call(&mut self, base: &Val, name: &str, args: &[Val]) -> Option<Val> {
        let blank = Val::unknown();
        let first = args.first().unwrap_or(&blank);
        let string = Ty::Basic("string");
        match &base.src {
            Some(Src::QueryMap | Src::HeaderMap) => {
                let place = if base.src == Some(Src::QueryMap) {
                    Place::Query
                } else {
                    Place::Header
                };
                return match name {
                    "Get" | "Values" => Some(self.param(place, first, string, None)),
                    "Has" => {
                        self.param(place, first, string, None);
                        Some(Val::of(Ty::Basic("bool")))
                    }
                    _ => None,
                };
            }
            Some(Src::FormMap | Src::PostMap) => {
                if !matches!(name, "Get" | "Has") {
                    return None;
                }
                let found = self.part_item(base, first);
                return if name == "Has" {
                    Some(Val::of(Ty::Basic("bool")))
                } else {
                    found
                };
            }
            Some(Src::Body) if name == "Close" => return Some(Val::of(Ty::Basic("error"))),
            _ => {}
        }
        let K::Part(fw, path) = &base.k else {
            return None;
        };
        let text = path.as_str();
        let part = |next: &str| {
            Some(Val::with(
                Ty::Unknown,
                K::Part(*fw, Rc::new(next.to_owned())),
            ))
        };
        match (fw, text, name) {
            (Fw::Beego, _, _) => Some(self.beego_part(text, name, args)),
            (Fw::Echo, _, _) => Some(self.echo_binder(base, text, name, args)),
            (Fw::Iris, "Params", _) => {
                let default = args.get(1);
                let ty = number_type(name).unwrap_or(string);
                let val = self.param(Place::Path, first, ty, default);
                let plain = name.contains("Default") || matches!(name, "Get" | "GetString");
                Some(if plain {
                    val
                } else {
                    tuple(vec![val, Val::of(Ty::Basic("error"))])
                })
            }
            (Fw::Request, "URL", "EscapedPath" | "String") => Some(self.request_path()),
            (Fw::Request, "URL", "Query") => Some(Val::from_request(string_map(), Src::QueryMap)),
            (Fw::Request, "URL", _) => Some(Val::of(string)),
            (Fw::Writer, "Header", "Set" | "Add") => {
                if let Some(value) = args.get(1) {
                    self.set_header(first, value);
                }
                Some(Val::unknown())
            }
            (Fw::Fiber, "Bind", _) => {
                match name {
                    "Body" => self.decode_by_type(first),
                    "All" => {
                        self.decode_by_type(first);
                        self.struct_params(first, "uri", Place::Path);
                    }
                    "JSON" => self.decode_body(JSON, first),
                    "MultipartForm" => self.decode_body(MULTIPART, first),
                    "XML" => self.decode_body("application/xml", first),
                    "Form" => self.decode_body(FORM, first),
                    "Query" => self.struct_params(first, "query", Place::Query),
                    "Header" => self.struct_params(first, "header", Place::Header),
                    "URI" => self.struct_params(first, "uri", Place::Path),
                    "Cookie" => self.struct_params(first, "cookie", Place::Cookie),
                    _ => return part("Bind"),
                }
                Some(Val::of(Ty::Basic("error")))
            }
            (Fw::Fiber, "Redirect", "Status") => {
                self.st.status = vec![first.clone()];
                Some(base.clone())
            }
            (Fw::Fiber, "Redirect", "To" | "Route" | "Back") => {
                let status = Val::int(303);
                let status = self.st.status.is_empty().then_some(&status);
                Some(self.reply(status, None, ReplyBody::None))
            }
            (Fw::Fiber, "Redirect", _) => Some(base.clone()),
            (Fw::Fiber, _, "SetStatusCode") => {
                self.set_status(first);
                Some(Val::unknown())
            }
            (Fw::Fiber, _, "SetContentType") => {
                self.st.mime = first.as_str().map(plain_mime);
                Some(Val::unknown())
            }
            (Fw::Fiber, p, "SetBody" | "SetBodyString" | "SetBodyRaw" | "AppendBody" | "Write")
                if p.starts_with("Response") || p == "Context" || p == "RequestCtx" =>
            {
                Some(self.send_raw(None, Some(first), TEXT))
            }
            (Fw::Fiber, p, "Set" | "Add") if p.starts_with("Response") => {
                if let Some(value) = args.get(1) {
                    self.set_header(first, value);
                }
                Some(Val::unknown())
            }
            (Fw::Fiber, p, "Body" | "BodyRaw" | "PostBody") if !p.starts_with("Response") => {
                Some(self.raw_body())
            }
            (Fw::Fiber, _, "StatusCode") => Some(Val::of(Ty::Basic("int"))),
            (Fw::Fiber, p, "Peek" | "PeekBytes" | "Has" | "GetUint" | "GetBool") => {
                let place = if p.ends_with("QueryArgs") {
                    Place::Query
                } else if p.ends_with("Header") && !p.starts_with("Response") {
                    Place::Header
                } else {
                    return Some(Val::unknown());
                };
                Some(self.param(place, first, string, None))
            }
            (Fw::Fiber, p, _) => part(&format!("{p}.{name}")),
            _ => Some(Val::unknown()),
        }
    }
}

pub(crate) fn tuple(vals: Vec<Val>) -> Val {
    let types = vals.iter().map(|v| v.ty.clone()).collect();
    Val::with(Ty::Tuple(Rc::new(types)), K::Tuple(Rc::new(vals)))
}

/// What `FormFile` gives: the name and the size are known by their types.
pub(crate) fn uploaded_file() -> Val {
    Val::of(Ty::Ptr(Rc::new(named("mime/multipart", "FileHeader"))))
}

/// `c.MultipartForm()`, whose parts are looked up by name.
fn multipart_form() -> Val {
    Val::with(
        Ty::Unknown,
        K::Part(Fw::Request, Rc::new("MultipartForm".to_owned())),
    )
}

fn string_map() -> Ty {
    Ty::Map(Rc::new(Ty::Basic("string")), Rc::new(Ty::Basic("string")))
}

/// A media type without its parameters.
pub(crate) fn plain_mime(text: &str) -> String {
    let mime = text.split(';').next().unwrap_or("").trim();
    if mime.contains('/') {
        mime.to_ascii_lowercase()
    } else {
        "application/octet-stream".to_owned()
    }
}

/// The number or truth type a getter such as `GetInt64Default` gives.
pub(crate) fn number_type(name: &str) -> Option<Ty> {
    let lower = name.to_ascii_lowercase();
    if lower.contains("int") {
        Some(Ty::Basic(if lower.contains("64") {
            "int64"
        } else {
            "int"
        }))
    } else if lower.contains("float") {
        Some(Ty::Basic("float64"))
    } else if lower.contains("bool") {
        Some(Ty::Basic("bool"))
    } else {
        None
    }
}

/// The value of one key of a struct tag.
pub(crate) fn tag_value(tag: &str, key: &str) -> Option<String> {
    let mut rest = tag.trim();
    while !rest.is_empty() {
        let (name, after) = rest.split_once(":\"")?;
        let mut end = 0;
        let bytes = after.as_bytes();
        while end < bytes.len() && bytes[end] != b'"' {
            end += if bytes[end] == b'\\' { 2 } else { 1 };
        }
        let value = after.get(..end)?;
        if name.trim() == key {
            return Some(value.to_owned());
        }
        rest = after.get(end + 1..).unwrap_or("").trim_start();
    }
    None
}
