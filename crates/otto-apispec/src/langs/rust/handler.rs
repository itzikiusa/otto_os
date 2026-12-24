//! What a Rust handler takes: its extractors and what it reads itself.

use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use serde_json::{json, Value};

use super::schema::Settings;
use crate::langs::tokens::lex::{Tok, K};
use crate::langs::tokens::out::{
    add_body, add_field, add_param, authy, binary, param, text, text_of, Locals, Login, Sink,
    BYTES, FORM, JSON, MULTIPART, TEXT,
};
use crate::langs::tokens::syn::{walk_all, Attr, Func, Kind, Prm, Ty, TypeDecl, E, X};
use crate::model::{self, Param, Place, Reply, Request, Scheme};

/// Everything a handler says about its operation.
#[derive(Default)]
pub(crate) struct Read {
    pub params: Vec<Param>,
    pub request: Request,
    pub replies: Vec<Reply>,
    pub logins: Vec<Login>,
    pub notes: Vec<String>,
    /// It takes over the connection.
    pub socket: bool,
}

pub(crate) struct Handler<'a, 'p> {
    pub sink: &'a mut Sink<'p>,
    pub fw: &'a str,
    pub methods: &'a [String],
    /// Names in the path that no parameter was found for yet.
    pub names: Vec<String>,
    pub l: Locals,
    pub out: Read,
    /// Variables that hold the request, its headers, cookies or query.
    held: HashMap<Rc<str>, Held>,
    /// Types given by variables a call is assigned to.
    given: HashMap<*const crate::langs::tokens::syn::Ex, Ty>,
    seen: HashSet<Rc<str>>,
    /// It goes through the parts of a form itself.
    pub parts: bool,
    /// What the type parameters of the function being read stand for.
    binds: HashMap<Rc<str>, Ty>,
    /// The type that function returns.
    ret: Ty,
    /// Types of parameters that are being read, one inside the other.
    inside: Vec<String>,
    line: u32,
}

#[derive(Clone, Copy, PartialEq)]
enum Held {
    Request,
    Headers,
    Cookies,
    Query,
    Path,
}

const WRAPPERS: &[&str] = &[
    "Valid",
    "Validated",
    "Garde",
    "WithRejection",
    "WithValidation",
    "Cached",
    "Unvalidated",
    "ValidatedForm",
    "Box",
    "Lenient",
    "Strict",
];
const BODY_BYTES: &[&str] = &[
    "Bytes",
    "Body",
    "Payload",
    "UntypedBody",
    "StreamingBody",
    "BodyStream",
    "Data",
    "BytesMut",
    "BodyDataStream",
    "Binary",
];
const REQUESTS: &[&str] = &[
    "Request",
    "HttpRequest",
    "Parts",
    "RequestParts",
    "RequestHead",
    "ServiceRequest",
    "RequestContext",
    "State",
];

impl<'a, 'p> Handler<'a, 'p> {
    pub fn new(
        sink: &'a mut Sink<'p>,
        fw: &'a str,
        methods: &'a [String],
        names: Vec<String>,
        f: &Func,
    ) -> Self {
        Self {
            sink,
            fw,
            methods,
            names,
            l: Locals::of(f),
            out: Read::default(),
            held: HashMap::new(),
            given: HashMap::new(),
            seen: HashSet::new(),
            parts: false,
            binds: HashMap::new(),
            ret: f.ret.clone().unwrap_or_default(),
            inside: Vec::new(),
            line: f.line,
        }
    }

    pub fn read(mut self, f: &Func) -> Read {
        for p in &f.params {
            self.extractor(p, &p.ty, false);
        }
        // An untyped closure gets the request first.
        if let Some(name) = f.params.first().filter(|p| p.ty.name.is_empty()) {
            self.hold(name, Held::Request);
        }
        self.finish(f)
    }

    /// What the body reads and answers, once the parameters are known.
    pub fn finish(mut self, f: &Func) -> Read {
        self.body(f, 0);
        if self.parts {
            self.named_parts(f);
        }
        self.replies(f);
        self.out
    }

    /// The parts of a form a function asks for by comparing their names.
    pub fn named_parts(&mut self, f: &Func) {
        let mut found: Vec<(String, Vec<X>)> = Vec::new();
        walk_all(&f.body(), &mut |x| {
            let E::Branch(Some(head), arms) = &x.e else {
                return;
            };
            if let E::Bin(op, a, b) = &head.e {
                let of = if self.is_part_name(a) { b } else { a };
                if &**op == "==" && (self.is_part_name(a) || self.is_part_name(b)) {
                    let body = arms.first().map(|a| a.body.to_vec()).unwrap_or_default();
                    found.extend(strings(of).into_iter().map(|n| (n, body.clone())));
                }
            } else if self.is_part_name(head) {
                for arm in arms {
                    let mut names = Vec::new();
                    texts_in(&arm.pat, &mut names);
                    found.extend(names.into_iter().map(|n| (n, arm.body.to_vec())));
                }
            }
        });
        for (name, body) in found {
            let mut calls = HashSet::new();
            walk_all(&body, &mut |x| {
                if let E::Dot(_, name, _) = &x.e {
                    calls.insert(name.to_string());
                }
            });
            let has = |all: &[&str]| all.iter().any(|n| calls.contains(*n));
            let whole = [
                "file_name",
                "filename",
                "bytes",
                "chunk",
                "tempfile",
                "copy",
                "data",
                "stream",
            ];
            let schema = if has(&whole) {
                binary()
            } else if has(&["text"]) {
                text()
            } else {
                model::unknown_schema()
            };
            add_field(&mut self.out.request, MULTIPART, &name, schema);
        }
    }

    /// `field.name()`, also through a variable.
    fn is_part_name(&self, x: &X) -> bool {
        let mut hit = false;
        walk_all(std::slice::from_ref(x), &mut |x| match &x.e {
            E::Dot(_, name, _) => hit |= matches!(&**name, "name" | "get_name"),
            E::Name(parts, _) if parts.len() == 1 => {
                let set = self.l.vars.get(&parts[0]).and_then(|(_, v)| v.as_ref());
                if let Some(v) = set {
                    walk_all(std::slice::from_ref(v), &mut |x| {
                        if let E::Dot(_, name, _) = &x.e {
                            hit |= matches!(&**name, "name" | "get_name");
                        }
                    });
                }
            }
            _ => {}
        });
        hit
    }

    /// Only what it answers: its parameters are known from elsewhere.
    pub fn answers(mut self, f: &Func) -> Read {
        if self.parts {
            self.named_parts(f);
        }
        self.replies(f);
        self.out
    }

    pub fn param(&mut self, place: Place, name: &str, ty: &Ty, required: bool) {
        let schema = self.sink.schema(ty, self.l.file);
        self.add(place, name, schema, required);
    }

    /// The parameters of a Rocket function, which the attribute tells apart.
    pub fn rocket(&mut self, f: &Func, query: &str, data: Option<&str>) {
        let file = f.file;
        for part in query.split('&').filter(|p| !p.is_empty()) {
            let name = part.trim_matches(['<', '>']);
            if name == part {
                // Something that has to be there as it is.
                let (key, value) = part.split_once('=').unwrap_or((part, ""));
                let schema = json!({"type": "string", "enum": [value]});
                self.add(Place::Query, key, schema, true);
                continue;
            }
            let plain = name.trim_end_matches("..");
            let Some(p) = f.params.iter().find(|p| p.name() == plain) else {
                continue;
            };
            let optional = p.ty.is(&["Option", "Result", "Vec", "HashMap"]);
            let inner =
                p.ty.inside(&["Option", "Result", "Strict", "Lenient"])
                    .clone();
            match self.sink.params_of(&inner, Place::Query, file) {
                Some(all) => {
                    for mut one in all {
                        if plain == name {
                            one.name = format!("{plain}.{}", one.name);
                        }
                        one.required &= !optional;
                        add_param(&mut self.out.params, one);
                    }
                }
                None => {
                    let schema = self.sink.schema(&inner, file);
                    self.add(Place::Query, plain, schema, !optional);
                }
            }
        }
        let data = data.map(|d| d.trim_matches(['<', '>']).to_owned());
        for p in &f.params {
            let name = p.name();
            if self.names.iter().any(|n| n == name) {
                let inner = p.ty.inside(&["Option", "Result"]).clone();
                let schema = self.sink.schema(&inner, file);
                self.add(Place::Path, name, schema, true);
            } else if data.as_deref() == Some(name) {
                self.rocket_data(&p.ty, false);
            } else if !query.contains(&format!("<{name}")) {
                self.extractor(p, &p.ty, false);
            }
        }
    }

    fn rocket_data(&mut self, ty: &Ty, optional: bool) {
        let first = ty.args.first().cloned().unwrap_or_default();
        match ty.name.as_str() {
            "Option" | "Result" | "Capped" | "Debug" => self.rocket_data(&first, true),
            "Json" => self.take(JSON, &first, optional),
            "MsgPack" => self.take("application/msgpack", &first, optional),
            "Form" | "LenientForm" => {
                let inner = first.inside(&["Contextual", "Strict", "Lenient"]).clone();
                // A file in it makes it a form of several parts.
                let files = self
                    .sink
                    .params_of(&inner, Place::Query, self.l.file)
                    .is_some_and(|all| all.iter().any(|p| p.schema["format"] == "binary"));
                let mime = if files || inner.is(&["TempFile"]) {
                    MULTIPART
                } else {
                    FORM
                };
                self.take(mime, &inner, optional);
            }
            "String" | "str" | "RawStr" => add_body(&mut self.out.request, TEXT, text()),
            "Data" | "Vec" | "TempFile" | "[]" => {
                add_body(&mut self.out.request, BYTES, binary());
            }
            _ => {
                let schema = self.sink.schema(ty, self.l.file);
                add_body(&mut self.out.request, BYTES, schema);
            }
        }
    }

    /// Read what a type takes from the request when it is not a handler's
    /// parameter, as with typed paths and pipelines.
    pub fn typed(&mut self, ty: &Ty, place: Place) {
        let file = self.l.file;
        if place == Place::Path {
            self.path(ty);
        } else if let Some(all) = self.sink.params_of(ty, place, file) {
            for p in all {
                add_param(&mut self.out.params, p);
            }
        }
    }

    fn hold(&mut self, p: &Prm, what: Held) {
        if let Some(name) = p.names.last() {
            self.held.insert(Rc::clone(name), what);
        }
    }

    fn add(&mut self, place: Place, name: &str, schema: Value, required: bool) {
        if place == Place::Header {
            let lower = name.to_ascii_lowercase();
            if lower == "authorization" {
                self.out.logins.push(Login::Needs(vec![Scheme::Header(
                    "Authorization".to_owned(),
                )]));
                return;
            }
            if matches!(
                lower.as_str(),
                "content-type" | "accept" | "content-length" | "cookie"
            ) {
                return;
            }
        }
        if place == Place::Path {
            self.names.retain(|n| n != name);
        }
        add_param(&mut self.out.params, param(place, name, schema, required));
    }

    // ----- parameters of the function -----

    fn extractor(&mut self, p: &Prm, ty: &Ty, optional: bool) {
        // Such a type may be made of itself.
        let name = ty.show();
        if self.inside.len() > 12 || self.inside.contains(&name) {
            let reason = "This type is read from the request and contains itself.";
            self.sink.look(self.l.file, self.line, &name, reason);
            return;
        }
        self.inside.push(name);
        self.extracted(p, ty, optional);
        self.inside.pop();
    }

    fn extracted(&mut self, p: &Prm, ty: &Ty, optional: bool) {
        let file = self.l.file;
        // An extractor imported under another name.
        let known = [Rc::from(ty.name.as_str())];
        let full = self.sink.p.expand(file, &known);
        let real;
        let ty = match full.last() {
            Some(last) if **last != *ty.name => {
                real = Ty {
                    name: last.to_string(),
                    path: full.join("."),
                    args: ty.args.clone(),
                };
                &real
            }
            _ => ty,
        };
        let first = ty.args.first().cloned().unwrap_or_default();
        match ty.name.as_str() {
            "Option" | "Result" | "MaybeUndefined" | "OptionalQuery" => {
                if ty.is(&["OptionalQuery"]) {
                    return self.query(p, &first, true);
                }
                self.extractor(p, &first, true);
            }
            n if WRAPPERS.contains(&n) && !ty.args.is_empty() => {
                self.extractor(p, &first, optional);
            }
            "Path" | "PathExtractor" => {
                if self.fw == "poem-openapi" {
                    return self.by_name(p, Place::Path, &first, true);
                }
                if first.is(&["HashMap", "BTreeMap", "Vec"]) {
                    self.hold(p, Held::Path);
                    return;
                }
                self.path(&first);
            }
            "PathParam" => self.by_name(p, Place::Path, &first, true),
            "QueryParam" | "HeaderParam" | "CookieParam" => {
                let place = match ty.name.as_str() {
                    "QueryParam" => Place::Query,
                    "HeaderParam" => Place::Header,
                    _ => Place::Cookie,
                };
                let required = !ty.arg(1).is_some_and(|t| t.is(&["false"]));
                self.by_name(p, place, &first, required && !optional);
            }
            "Query" | "QsQuery" | "QueryExtractor" => {
                if self.fw == "poem-openapi" {
                    self.by_name(p, Place::Query, &first, !optional);
                } else {
                    self.query(p, &first, optional);
                }
            }
            "Cookie" if self.fw == "poem-openapi" => {
                self.by_name(p, Place::Cookie, &first, !optional);
            }
            "Header" | "TypedHeader" => {
                if self.fw == "poem-openapi" {
                    self.by_name(p, Place::Header, &first, !optional);
                } else if self.fw == "dropshot" {
                    self.typed(&first, Place::Header);
                } else {
                    self.typed_header(&first, optional);
                }
            }
            "Form" | "FormBody" | "QsForm"
                if self.fw == "axum"
                    && !self.methods.is_empty()
                    && self.methods.iter().all(|m| m == "GET" || m == "HEAD") =>
            {
                self.query(p, &first, optional);
            }
            "Json" | "JsonBody" | "TypedBody" | "MsgPack" | "Cbor" | "Yaml" | "Xml"
            | "Protobuf" | "Form" | "FormBody" | "QsForm" | "JsonDeserializer" | "JsonLines" => {
                let mime = match ty.name.as_str() {
                    "Form" | "FormBody" | "QsForm" => FORM,
                    "MsgPack" => "application/msgpack",
                    "Cbor" => "application/cbor",
                    "Yaml" => "application/yaml",
                    "Xml" => "application/xml",
                    "Protobuf" => "application/x-protobuf",
                    _ => JSON,
                };
                // Salvo reads such a body in either form.
                if ty.is(&["FormBody"]) {
                    self.take(MULTIPART, &first, optional);
                }
                self.take(mime, &first, optional);
            }
            "Multipart" | "MultipartForm" | "TypedMultipart" | "MultipartBody"
            | "BaseMultipart" | "TryFromMultipart" => {
                if self.fw == "dropshot" {
                    // Its document calls such a body only a file.
                    add_body(&mut self.out.request, MULTIPART, binary());
                } else if first.name.is_empty() || first.is(&["Body"]) {
                    let parts = model::unknown_schema();
                    add_body(&mut self.out.request, MULTIPART, parts);
                    self.parts = true;
                } else {
                    self.take(MULTIPART, &first, optional);
                }
            }
            "String" | "str" | "PlainText" => {
                add_body(&mut self.out.request, TEXT, text());
            }
            "Vec" if first.is(&["u8"]) => add_body(&mut self.out.request, BYTES, binary()),
            // Shared state of actix has the name rocket uses for a body.
            "Data" if self.fw != "rocket" => {}
            n if BODY_BYTES.contains(&n) => {
                add_body(&mut self.out.request, BYTES, binary());
            }
            "HeaderMap" | "HeaderIter" => self.hold(p, Held::Headers),
            "CookieJar" | "Cookies" | "SignedCookieJar" | "PrivateCookieJar" | "CookieManager" => {
                self.hold(p, Held::Cookies);
            }
            "BearerAuth" | "JWT" | "JWTWithUser" | "JWTWithUserOpt" | "ApiToken" => {
                let login = vec![Scheme::Bearer];
                self.login(login, optional || ty.is(&["JWTWithUserOpt"]));
            }
            "BasicAuth" => self.login(vec![Scheme::Basic], optional),
            "WebSocketUpgrade"
            | "WebSocket"
            | "WebsocketConnection"
            | "WebSocketUpgradeOnce"
            | "Channel" => {
                self.out.socket = true;
            }
            "ReqData" | "Extension" => {
                // Put there by a middleware that logs in.
                if authy(&first.name.to_ascii_lowercase()) {
                    self.out.logins.push(Login::Unclear);
                }
            }
            "State" if self.fw != "gotham" => {}
            n if REQUESTS.contains(&n) => self.hold(p, Held::Request),
            _ => self.own_type(p, ty, optional, file),
        }
    }

    fn login(&mut self, ways: Vec<Scheme>, optional: bool) {
        self.out.logins.push(if optional {
            Login::Optional(ways)
        } else {
            Login::Needs(ways)
        });
    }

    /// A parameter named like the function's, unless an attribute says otherwise.
    fn by_name(&mut self, p: &Prm, place: Place, ty: &Ty, required: bool) {
        let set = Settings::of(&p.attrs);
        let name = set.text("name").unwrap_or(p.name()).to_owned();
        let name = name.trim_start_matches('_').to_owned();
        let needed = required && !ty.is(&["Option"]) && !set.has("default");
        let schema = self.sink.schema(ty, self.l.file);
        self.add(place, &name, schema, needed);
    }

    fn query(&mut self, p: &Prm, ty: &Ty, optional: bool) {
        let file = self.l.file;
        if ty.is(&["HashMap", "BTreeMap", "Vec", "Value"]) {
            self.hold(p, Held::Query);
            return;
        }
        // Pages of dropshot carry the scan parameters and a token.
        if ty.is(&["PaginationParams"]) {
            for (name, schema) in [
                (
                    "limit",
                    json!({"type": "integer", "format": "int32", "minimum": 1}),
                ),
                ("page_token", text()),
            ] {
                self.add(Place::Query, name, schema, false);
            }
            for arg in &ty.args {
                self.typed(arg, Place::Query);
            }
            for p in &mut self.out.params {
                p.required &= p.place != Place::Query;
            }
            return;
        }
        match self.sink.params_of(ty, Place::Query, file) {
            Some(all) => {
                for mut one in all {
                    one.required &= !optional;
                    add_param(&mut self.out.params, one);
                }
            }
            None => self.out.notes.push(format!(
                "Reads the query as {}, whose fields are not in the code.",
                ty.show()
            )),
        }
    }

    /// Path parameters by position or by the names of a struct.
    pub fn path(&mut self, ty: &Ty) {
        let file = self.l.file;
        if ty.is(&["()"]) {
            let names = self.names.clone();
            for (name, ty) in names.iter().zip(&ty.args) {
                let schema = self.sink.schema(ty, file);
                self.add(Place::Path, name, schema, true);
            }
            return;
        }
        if let Some(all) = self.sink.params_of(ty, Place::Path, file) {
            for one in all {
                // A renamed field that is not in the path is not a parameter.
                if self.names.contains(&one.name) {
                    self.names.retain(|n| *n != one.name);
                    add_param(&mut self.out.params, one);
                }
            }
            return;
        }
        if let [name] = &self.names[..] {
            let name = name.clone();
            let schema = self.sink.schema(ty, file);
            self.add(Place::Path, &name, schema, true);
        }
    }

    pub fn take(&mut self, mime: &str, ty: &Ty, optional: bool) {
        let schema = self.sink.schema(ty, self.l.file);
        add_body(&mut self.out.request, mime, schema);
        if let Request::Bodies { required, .. } = &mut self.out.request {
            *required = !optional && !ty.is(&["Option"]);
        }
    }

    fn typed_header(&mut self, ty: &Ty, optional: bool) {
        if ty.is(&["Authorization"]) {
            let way = if ty.find(&["Basic"]).is_some() {
                Scheme::Basic
            } else {
                Scheme::Bearer
            };
            return self.login(vec![way], optional);
        }
        if ty.is(&["Cookie"]) {
            return;
        }
        // Known headers are named like their type.
        let own = self.header_of(ty);
        let name = own.unwrap_or_else(|| {
            let mut out = String::new();
            for (i, c) in ty.name.chars().enumerate() {
                if i > 0 && c.is_uppercase() {
                    out.push('-');
                }
                out.push(c);
            }
            out
        });
        self.add(Place::Header, &name, text(), !optional);
    }

    /// The name a header type of the program returns.
    fn header_of(&self, ty: &Ty) -> Option<String> {
        let f = self.sink.p.method(&ty.name, "name")?;
        let mut out = None;
        walk_all(&f.body(), &mut |x| {
            if let E::Str(s) = &x.e {
                out.get_or_insert_with(|| s.to_string());
            }
        });
        out
    }

    // ----- types of the program -----

    fn own_type(&mut self, p: &Prm, ty: &Ty, optional: bool, file: u32) {
        let program = self.sink.p;
        let decl = program
            .decl(&ty.name, file)
            .filter(|d| d.kind != Kind::Open);
        let Some(d) = decl else {
            let login = self.sink.login_in(&ty.name, &[]);
            if login != Login::No {
                self.out
                    .logins
                    .push(if optional { loosened(login) } else { login });
            }
            return;
        };
        if d.kind == Kind::Alias {
            if let Some(to) = d.tuple.first().filter(|t| t.name != ty.name) {
                return self.extractor(p, &to.clone(), optional);
            }
        }
        if derives(d, "SecurityScheme") {
            let login = security(d);
            self.out
                .logins
                .push(if optional { loosened(login) } else { login });
            return;
        }
        if derives(d, "Multipart") || derives(d, "TryFromMultipart") || derives(d, "MultipartForm")
        {
            return self.take(MULTIPART, ty, optional);
        }
        if derives(d, "TypedPath") {
            return self.path(ty);
        }
        if derives(d, "ApiRequest") {
            for v in &d.variants {
                if let Some(of) = v.tuple.first() {
                    self.extractor(p, of, optional);
                }
            }
            return;
        }
        if derives(d, "Extractible") || derives(d, "ToParameters") {
            return self.extractible(d, ty);
        }
        if let Some(a) = d.attr(&["from_request"]) {
            // `#[from_request(via(axum::Json))]`: this type inside that one.
            let via = a.args.iter().find(|t| t.k == K::G);
            if let Some(name) = via.and_then(|g| g.kids().iter().rev().find_map(Tok::id)) {
                let outer = Ty::new(name, vec![ty.clone()]);
                return self.extractor(p, &outer, optional);
            }
            for f in &d.fields {
                self.extractor(p, &f.ty, optional);
            }
            return;
        }
        self.own_extractor(ty, d, optional);
    }

    /// A type with its own code for reading itself from a request.
    fn own_extractor(&mut self, ty: &Ty, d: &Rc<TypeDecl>, optional: bool) {
        let program = self.sink.p;
        let methods: Vec<&Rc<Func>> = program
            .methods(&ty.name)
            .filter(|f| {
                f.mods.iter().any(|m| {
                    m.strip_prefix("of:").is_some_and(|t| {
                        t.starts_with("FromRequest")
                            || t.starts_with("FromParts")
                            || t.starts_with("OptionalFromRequest")
                            || matches!(t, "Extractible" | "ApiExtractor" | "FromData")
                            || matches!(t, "SharedExtractor" | "ExclusiveExtractor")
                    })
                })
            })
            .collect();
        let src: Vec<&[Tok]> = methods.iter().map(|f| &*f.src).collect();
        let login = self.sink.login_in(&ty.name, &src);
        if login != Login::No {
            self.out
                .logins
                .push(if optional { loosened(login) } else { login });
            return;
        }
        let inner = ty.args.first().or_else(|| d.tuple.first()).cloned();
        for f in methods {
            // `Json::<T>::from_request(..)` inside: the same with checks around it.
            let mut kind = None;
            walk_all(&f.body(), &mut |x| {
                if let E::Name(parts, _) = &x.e {
                    for part in parts {
                        if matches!(&**part, "Json" | "Form" | "Query" | "Path" | "Bytes") {
                            kind.get_or_insert_with(|| part.to_string());
                        }
                    }
                }
            });
            if let (Some(kind), Some(inner)) = (kind, &inner) {
                let as_prm = Prm::default();
                self.extractor(&as_prm, &Ty::new(&kind, vec![inner.clone()]), optional);
                return;
            }
            if self.seen.insert(Rc::clone(&d.name)) {
                let outer = std::mem::replace(&mut self.l, Locals::of(f));
                for p in &f.params {
                    if p.ty.is(REQUESTS) || p.ty.name.is_empty() {
                        self.hold(p, Held::Request);
                    }
                }
                self.body(f, 1);
                self.l = outer;
            }
        }
    }

    /// Salvo's types whose fields say where they come from.
    fn extractible(&mut self, d: &TypeDecl, ty: &Ty) {
        let whole = Settings::of(&d.attrs);
        let usual = source(whole.toks("extract").unwrap_or(&[]))
            .or_else(|| {
                whole
                    .toks("parameters")
                    .and_then(|t| t.iter().rev().find_map(Tok::id).map(str::to_lowercase))
            })
            .unwrap_or_else(|| "query".to_owned());
        if usual == "body" {
            return self.take(JSON, ty, false);
        }
        let file = d.file;
        let rule = whole.text("rename_all").map(str::to_owned);
        for f in &d.fields {
            let own = Settings::of(&f.attrs);
            let from = source(own.toks("extract").unwrap_or(&[])).unwrap_or_else(|| usual.clone());
            let name = own.text("rename").map_or_else(
                || super::schema::renamed(&f.name, rule.as_deref()),
                str::to_owned,
            );
            if from == "body" {
                let inner = f.ty.clone();
                let schema = self.sink.schema(&inner, file);
                add_body(&mut self.out.request, JSON, schema);
                continue;
            }
            let place = match from.as_str() {
                "param" | "path" => Place::Path,
                "header" => Place::Header,
                "cookie" => Place::Cookie,
                _ => Place::Query,
            };
            let schema = self.sink.schema(&f.ty, file);
            self.add(place, &name, schema, !f.ty.is(&["Option"]));
        }
    }

    // ----- what the body reads -----

    fn body(&mut self, f: &Func, depth: u32) {
        let body = f.body();
        walk_all(&body, &mut |x| {
            if let E::Let(_, Some(ty), Some(v)) = &x.e {
                walk_all(std::slice::from_ref(v), &mut |inner| {
                    if let E::Call(..) = &inner.e {
                        self.given.insert(Rc::as_ptr(inner), ty.clone());
                    }
                });
            }
            // `let headers = req.headers();`
            if let E::Let(names, _, Some(v)) = &x.e {
                let what = self.held_by(v);
                if let ([name], Some(what)) = (&names[..], what) {
                    self.held.insert(Rc::clone(name), what);
                }
            }
        });
        let mut calls: Vec<X> = Vec::new();
        walk_all(&body, &mut |x| {
            if matches!(x.e, E::Call(..)) {
                calls.push(Rc::clone(x));
            }
        });
        // Text is turned into a value after it was read.
        let (parsed, read): (Vec<X>, Vec<X>) = calls.into_iter().partition(|x| parses(x).is_some());
        for x in read.iter().chain(&parsed) {
            self.call(x, depth);
        }
    }

    /// A type with the caller's types in place of the function's own names.
    fn bound(&self, ty: Ty) -> Ty {
        self.binds.get(ty.name.as_str()).cloned().unwrap_or(ty)
    }

    /// Which part of the request an expression stands for.
    fn held_by(&self, x: &X) -> Option<Held> {
        match &x.e {
            E::Name(parts, _) => match &parts[..] {
                [name] => self.held.get(name).copied(),
                _ => None,
            },
            E::Dot(Some(base), name, _) => {
                let of = self.held_by(base)?;
                match &**name {
                    "headers" if of == Held::Request => Some(Held::Headers),
                    "await" | "0" | "parts" | "req" | "request" => Some(of),
                    _ => None,
                }
            }
            E::Call(f, _) => {
                let E::Dot(Some(base), name, _) = &f.e else {
                    // `HeaderMap::borrow_from(&state)`
                    let path = f.path()?;
                    return match path.rsplit('.').nth(1)? {
                        "HeaderMap" => Some(Held::Headers),
                        "CookieJar" => Some(Held::Cookies),
                        _ => None,
                    };
                };
                let of = self.held_by(base)?;
                match (&**name, of) {
                    ("headers" | "headers_mut", Held::Request) => Some(Held::Headers),
                    ("match_info" | "params" | "path_params", Held::Request) => Some(Held::Path),
                    ("queries" | "query_params" | "query_pairs", Held::Request) => {
                        Some(Held::Query)
                    }
                    ("cookies" | "cookie_jar" | "cookie", Held::Request) => Some(Held::Cookies),
                    (
                        "clone" | "as_ref" | "unwrap" | "head" | "to_owned" | "iter" | "request"
                        | "await" | "borrow",
                        of,
                    ) => Some(of),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn call(&mut self, x: &X, depth: u32) {
        let E::Call(f, args) = &x.e else { return };
        let file = self.l.file;
        let given = self
            .given
            .get(&Rc::as_ptr(x))
            .map(|t| t.inside(&["Result", "Option"]).clone());
        let E::Dot(Some(base), name, gens) = &f.e else {
            self.free_call(x, given, depth);
            return;
        };
        let Some(held) = self.held_by(base) else {
            return;
        };
        let ty = gens
            .iter()
            .find(|t| !t.is(&["_", ""]))
            .cloned()
            .or(given)
            .unwrap_or_default();
        let ty = self.bound(ty);
        let named = args.first().and_then(|a| self.header_text(&a.v));
        let schema = |me: &mut Self| {
            if ty.name.is_empty() || ty.is(&["_", "Result", "&"]) {
                text()
            } else {
                me.sink.schema(&ty, file)
            }
        };
        match (held, &**name) {
            (Held::Request, "param") => {
                if let Some(n) = named {
                    let schema = schema(self);
                    self.add(Place::Path, &n, schema, true);
                }
            }
            (Held::Path, "get" | "query" | "load") => {
                if let Some(n) = named {
                    let schema = schema(self);
                    self.add(Place::Path, &n, schema, true);
                }
            }
            (Held::Request, "query" | "query_param") if named.is_some() => {
                let schema = schema(self);
                self.add(Place::Query, &named.unwrap_or_default(), schema, false);
            }
            (Held::Query, "get" | "contains_key" | "remove") => {
                if let Some(n) = named {
                    self.add(Place::Query, &n, text(), false);
                }
            }
            (Held::Request, "query" | "parse_queries" | "params" | "extract_query") => {
                if !ty.name.is_empty() {
                    self.query(&Prm::default(), &ty, false);
                }
            }
            (Held::Request, "path_params" | "parse_params") => {
                if !ty.name.is_empty() {
                    self.path(&ty);
                }
            }
            (Held::Request, "header" | "parse_header") => {
                if let Some(n) = named {
                    let schema = schema(self);
                    self.add(Place::Header, &n, schema, false);
                }
            }
            (
                Held::Headers,
                "get" | "get_one" | "get_all" | "contains_key" | "contains" | "get_str",
            ) => {
                if let Some(n) = named {
                    self.add(Place::Header, &n, text(), false);
                }
            }
            (Held::Request | Held::Cookies, "cookie")
            | (Held::Cookies, "get" | "get_private" | "get_pending") => {
                if let Some(n) = named {
                    self.add(Place::Cookie, &n, text(), false);
                }
            }
            (Held::Request, "extract") => {
                if !ty.name.is_empty() {
                    self.extractor(&Prm::default(), &ty, false);
                }
            }
            (Held::Request, _) => self.body_call(name, &ty, named),
            _ => {}
        }
    }

    /// Methods of a request that read its body.
    fn body_call(&mut self, name: &str, ty: &Ty, named: Option<String>) {
        let known = !ty.name.is_empty();
        match name {
            "body_json" | "parse_json" | "json" | "parse_body" | "parse_json_with_max_size" => {
                let schema = if known {
                    self.sink.schema(ty, self.l.file)
                } else {
                    model::unknown_schema()
                };
                add_body(&mut self.out.request, JSON, schema);
            }
            "body_form" | "parse_form" => {
                let schema = if known {
                    self.sink.schema(ty, self.l.file)
                } else {
                    model::unknown_schema()
                };
                add_body(&mut self.out.request, FORM, schema);
            }
            "form" | "form_or_query" => {
                if let Some(n) = named {
                    add_field(&mut self.out.request, FORM, &n, text());
                }
            }
            "file" | "files" | "first_file" | "all_files" => {
                let n = named.unwrap_or_else(|| "file".to_owned());
                add_field(&mut self.out.request, MULTIPART, &n, binary());
            }
            "form_data" | "multipart" => {
                add_body(&mut self.out.request, MULTIPART, model::unknown_schema());
            }
            "body_string" => add_body(&mut self.out.request, TEXT, text()),
            "body_bytes" | "payload" | "take_body" | "body_mut" | "into_body" | "take_payload" => {
                if matches!(self.out.request, Request::None) {
                    add_body(&mut self.out.request, BYTES, binary());
                }
            }
            _ => {}
        }
    }

    fn free_call(&mut self, x: &X, given: Option<Ty>, depth: u32) {
        let E::Call(f, args) = &x.e else { return };
        let E::Name(parts, gens) = &f.e else { return };
        let last = parts.last().map_or("", |n| n);
        let owner = parts.len().checked_sub(2).map_or("", |i| &parts[i]);
        // Gotham reads a body or a type out of its state.
        if matches!(
            last,
            "take_from" | "borrow_from" | "borrow_mut_from" | "try_borrow_from"
        ) {
            match owner {
                "Body" => {
                    if matches!(self.out.request, Request::None) {
                        add_body(&mut self.out.request, BYTES, binary());
                    }
                }
                "HeaderMap" | "State" | "Method" | "Uri" => {}
                "CookieJar" => {}
                _ if self.sink.p.decl(owner, self.l.file).is_some() => {}
                _ => {
                    let login = self.sink.login_in(owner, &[]);
                    if login != Login::No && self.sink.p.decl(owner, self.l.file).is_none() {
                        self.out.logins.push(login);
                    }
                }
            }
            return;
        }
        // The body as text or JSON after it was read whole.
        if let Some(mime) = parses(x) {
            let returned = self.ret.inside(&["Result", "Option", "Future"]).clone();
            let ty = gens.iter().rev().find(|t| !t.is(&["_"])).cloned();
            let ty = ty.or(given).unwrap_or(returned);
            let ty = self.bound(ty);
            if let (Request::Bodies { bodies, .. }, false) = (&self.out.request, ty.name.is_empty())
            {
                if bodies.iter().all(|b| b.mime == BYTES || b.mime == TEXT) {
                    self.out.request = Request::None;
                    self.take(mime, &ty, false);
                }
            }
            return;
        }
        if depth >= 3 {
            return;
        }
        // The request is handed on: go on reading there.
        let passed = args.iter().position(|a| self.held_by(&a.v).is_some());
        let Some(at) = passed else { return };
        let what = self.held_by(&args[at].v);
        let full = self.sink.p.expand(self.l.file, parts);
        let Some(f) = self.sink.p.find(&full, self.l.file) else {
            return;
        };
        if !self.seen.insert(Rc::clone(&f.name)) {
            return;
        }
        let (Some(what), Some(prm)) = (what, f.params.get(at)) else {
            return;
        };
        let mut binds = HashMap::new();
        for (name, ty) in f.generics.iter().zip(gens) {
            binds.insert(Rc::clone(name), self.bound(ty.clone()));
        }
        let ret = f.ret.clone().unwrap_or_default();
        if let Some(ty) = given {
            let of = ret.inside(&["Result", "Option", "Future"]);
            if let Some(name) = f.generics.iter().find(|g| ***g == *of.name) {
                binds.insert(Rc::clone(name), self.bound(ty));
            }
        }
        let outer = std::mem::replace(&mut self.l, Locals::of(f));
        let held = std::mem::take(&mut self.held);
        let binds = std::mem::replace(&mut self.binds, binds);
        let ret = std::mem::replace(&mut self.ret, ret);
        self.hold(prm, what);
        self.body(f, depth + 1);
        self.held = held;
        self.binds = binds;
        self.ret = ret;
        self.l = outer;
    }

    /// A name given as text or as one of the `http` crate's constants.
    fn header_text(&self, x: &X) -> Option<String> {
        if let Some(s) = text_of(self.sink.p, x, &self.l) {
            return Some(s);
        }
        let path = x.path()?;
        let last = path.rsplit('.').next()?;
        let constant = last.len() > 2
            && last.chars().all(|c| c.is_ascii_uppercase() || c == '_')
            && (path.contains("header") || last == "AUTHORIZATION");
        constant.then(|| {
            last.split('_')
                .filter(|w| !w.is_empty())
                .map(|w| w[..1].to_owned() + &w[1..].to_ascii_lowercase())
                .collect::<Vec<_>>()
                .join("-")
        })
    }
}

/// The media type of a call that takes a value out of text or bytes:
/// `serde_json::from_slice(&body)`.
fn parses(x: &X) -> Option<&'static str> {
    let E::Call(f, _) = &x.e else { return None };
    let E::Name(parts, _) = &f.e else { return None };
    let [.., owner, last] = &parts[..] else {
        return None;
    };
    if !matches!(
        &**last,
        "from_slice" | "from_str" | "from_reader" | "from_bytes"
    ) {
        return None;
    }
    Some(match &**owner {
        o if o.contains("json") => JSON,
        "serde_urlencoded" | "serde_qs" | "serde_html_form" => FORM,
        "serde_yaml" | "serde_yml" => "application/yaml",
        "quick_xml" | "serde_xml_rs" | "de" => "application/xml",
        "rmp_serde" => "application/msgpack",
        _ => return None,
    })
}

fn strings(x: &X) -> Vec<String> {
    let mut out = Vec::new();
    walk_all(std::slice::from_ref(x), &mut |x| {
        if let E::Str(s) = &x.e {
            out.push(s.to_string());
        }
    });
    out
}

fn texts_in(toks: &[Tok], out: &mut Vec<String>) {
    for t in toks {
        out.extend(t.text().map(str::to_owned));
        texts_in(t.kids(), out);
    }
}

fn loosened(login: Login) -> Login {
    match login {
        Login::Needs(ways) => Login::Optional(ways),
        other => other,
    }
}

pub(crate) fn derives(d: &TypeDecl, name: &str) -> bool {
    d.attrs
        .iter()
        .any(|a| a.last() == "derive" && a.args.iter().any(|t| t.is(name)))
}

/// `extract(source(from = "query"))`
fn source(toks: &[Tok]) -> Option<String> {
    for (i, t) in toks.iter().enumerate() {
        if t.is("from") {
            return toks.get(i + 2).and_then(Tok::text).map(str::to_owned);
        }
        if let Some(found) = source(t.kids()) {
            return Some(found);
        }
    }
    None
}

/// `#[oai(ty = "api_key", key_name = "X-Key", key_in = "header")]`
fn security(d: &TypeDecl) -> Login {
    let one = |attrs: &[Attr]| {
        let set = Settings::of(attrs);
        let kind = set
            .text("ty")
            .map(str::to_owned)
            .or_else(|| set.toks("ty")?.first()?.id().map(str::to_lowercase))?;
        Some(match kind.as_str() {
            "basic" => Scheme::Basic,
            "api_key" | "apikey" => {
                let name = set.text("key_name").unwrap_or("X-API-Key").to_owned();
                match set.text("key_in") {
                    Some("query") => Scheme::Query(name),
                    Some("cookie") => Scheme::Cookie(name),
                    _ => Scheme::Header(name),
                }
            }
            _ => Scheme::Bearer,
        })
    };
    let ways: Vec<Scheme> = if d.variants.is_empty() {
        one(&d.attrs).into_iter().collect()
    } else {
        // Any of several other schemes.
        d.variants.iter().filter_map(|v| one(&v.attrs)).collect()
    };
    if ways.is_empty() {
        Login::Unclear
    } else {
        Login::Needs(ways)
    }
}
