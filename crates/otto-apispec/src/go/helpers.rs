//! Functions of the frameworks that take the request as an argument: typed
//! getters, Echo's binders and Chi's `render`. Also handlers wrapped around a
//! whole router.

use std::rc::Rc;

use super::ctx::{number_type, tuple, ReplyBody};
use super::eval::{Env, Interp};
use super::routes::{inner_router, Stated};
use super::stdlib;
use super::types::{named, Ty};
use super::value::{Fw, Src, Val, K};
use super::GoRepo;
use crate::ast::Nd;
use crate::model::Place;

fn error() -> Val {
    Val::of(Ty::Basic("error"))
}

impl Interp<'_> {
    /// `fiber.Query[int](c, "page")`, `echo.PathParam[int](c, "id")` and the
    /// others of their kind.
    pub fn generic_getter(
        &mut self,
        pkg: &str,
        name: &str,
        types: &[Ty],
        args: &[Val],
    ) -> Option<Val> {
        if !args.first()?.is_ctx() {
            return None;
        }
        let ty = types.first()?.clone();
        let key = args.get(1).cloned().unwrap_or_else(Val::unknown);
        if stdlib::is_fiber(pkg) {
            let place = match name {
                "Params" => Place::Path,
                "Query" => Place::Query,
                "GetReqHeader" => Place::Header,
                "Locals" => return Some(Val::of(ty)),
                _ => return None,
            };
            return Some(self.param(place, &key, ty, args.get(2)));
        }
        if !stdlib::is_echo(pkg) {
            return None;
        }
        let default = args.get(2).filter(|_| name.ends_with("Or"));
        let list = || Ty::Slice(Rc::new(ty.clone()));
        let val = match name.trim_end_matches("Or") {
            "PathParam" => self.param(Place::Path, &key, ty, default),
            "QueryParam" => self.param(Place::Query, &key, ty, default),
            "QueryParams" => self.param(Place::Query, &key, list(), None),
            "FormValue" => self.form_value(&key, ty),
            "FormValues" => self.form_value(&key, list()),
            "ContextGet" => Val::of(ty),
            _ => return None,
        };
        Some(tuple(vec![val, error()]))
    }

    /// `echo.QueryParamsBinder(c)` and the binding of one part of a request.
    pub fn echo_function(&mut self, name: &str, args: &[Val]) -> Option<Val> {
        let part = match name {
            "QueryParamsBinder" => "query",
            "PathParamsBinder" | "PathValuesBinder" => "path",
            "FormFieldBinder" => "form",
            _ => return self.echo_bind(name, args),
        };
        Some(Val::with(
            Ty::Unknown,
            K::Part(Fw::Echo, Rc::new(part.to_owned())),
        ))
    }

    pub fn echo_bind(&mut self, name: &str, args: &[Val]) -> Option<Val> {
        let target = args.get(1)?;
        match name {
            "BindBody" => self.decode_by_type(target),
            "BindQueryParams" => self.struct_params(target, "query", Place::Query),
            "BindPathParams" | "BindPathValues" => {
                self.struct_params(target, "param", Place::Path);
            }
            "BindHeaders" => self.struct_params(target, "header", Place::Header),
            _ => return None,
        }
        Some(error())
    }

    /// One step of an Echo binder: `.Int("page", &page).String("q", &q)`.
    pub fn echo_binder(&mut self, base: &Val, part: &str, name: &str, args: &[Val]) -> Val {
        let must = name.starts_with("Must");
        let kind = name.trim_start_matches("Must");
        match kind {
            "BindError" => return error(),
            "BindErrors" => return Val::unknown(),
            "FailFast" => return base.clone(),
            _ => {}
        }
        let Some(key) = args.first() else {
            return base.clone();
        };
        let one = match kind {
            "Time" | "Times" => named("time", "Time"),
            "CustomFunc" | "String" | "Strings" => Ty::Basic("string"),
            kind if kind.starts_with("UnixTime") => Ty::Basic("int64"),
            kind => number_type(kind).unwrap_or(Ty::Basic("string")),
        };
        let ty = if kind.ends_with('s') {
            Ty::Slice(Rc::new(one))
        } else {
            one
        };
        let place = match part {
            "query" => Place::Query,
            "path" => Place::Path,
            _ => {
                self.form_value(key, ty);
                return base.clone();
            }
        };
        self.param(place, key, ty, None);
        if let (true, Some(name), Some(rec)) = (must, key.as_str(), &mut self.rec) {
            for param in &mut rec.params {
                if param.place == place && param.name == name {
                    param.rules = "required".to_owned();
                }
            }
        }
        base.clone()
    }

    /// Chi's `render` package, whose functions get the writer and the request.
    pub fn render_function(
        &mut self,
        env: &mut Env,
        name: &str,
        args: &[Val],
        n: &Nd,
    ) -> Option<Val> {
        let blank = Val::unknown();
        let value = args.get(2).unwrap_or(&blank);
        let string = || Val::of(Ty::Basic("string"));
        let json = "application/json";
        Some(match name {
            // Kept in the request until something is written.
            "Status" => {
                self.st.status = args.get(1).cloned().into_iter().collect();
                Val::unknown()
            }
            "JSON" | "Respond" => self.reply(None, Some(json), ReplyBody::Value(value.clone())),
            "XML" => self.reply(
                None,
                Some("application/xml"),
                ReplyBody::Value(value.clone()),
            ),
            "PlainText" => self.reply(None, Some("text/plain"), ReplyBody::Value(string())),
            "HTML" => self.reply(None, Some("text/html"), ReplyBody::Value(string())),
            "Data" => {
                let mime = self.st.mime.clone();
                let mime = mime.as_deref().unwrap_or("application/octet-stream");
                self.reply(None, Some(mime), ReplyBody::File)
            }
            "NoContent" => self.reply(Some(&Val::int(204)), None, ReplyBody::None),
            "Render" | "RenderList" => {
                // Every value prepares itself first, and may set the status.
                let first = match &value.k {
                    K::List(items) => items.first().cloned(),
                    _ if name == "RenderList" => Some(Val::of(value.ty.elem())),
                    _ => Some(value.clone()),
                };
                let request = args.get(..2).unwrap_or_default().to_vec();
                for one in first.iter().flat_map(Val::options) {
                    if let Some(prepare) = self.method_value(&one, "Render") {
                        self.apply(env, &prepare, request.clone(), n);
                    }
                }
                self.reply(None, Some(json), ReplyBody::Value(value.clone()));
                error()
            }
            "Bind" | "Decode" => {
                let target = args.get(1)?;
                self.decode_by_type(target);
                if let Some(check) = self.method_value(target, "Bind").filter(|_| name == "Bind") {
                    self.apply(env, &check, vec![args[0].clone()], n);
                }
                error()
            }
            "DecodeJSON" | "DecodeXML" | "DecodeForm" => {
                let target = args.get(1)?;
                if args[0].src == Some(Src::Body) {
                    self.decode_body(
                        match name {
                            "DecodeJSON" => json,
                            "DecodeXML" => "application/xml",
                            _ => "application/x-www-form-urlencoded",
                        },
                        target,
                    );
                }
                error()
            }
            _ => return None,
        })
    }

    /// What a server is started with may be a handler around the router, and
    /// that runs before every route of it.
    pub fn outermost(&mut self, handler: &Val) {
        if self.rec.is_some() {
            return;
        }
        for one in handler.options() {
            let Some((router, wraps)) = inner_router(&one, 0) else {
                self.serve_function(&one, 0);
                continue;
            };
            if wraps.is_empty() || self.log.outer.iter().any(|(app, _)| *app == router.app) {
                continue;
            }
            self.log.outer.push((router.app, wraps));
        }
    }

    /// A server without a router: its handler tells the addresses apart itself.
    fn serve_function(&mut self, handler: &Val, depth: u8) {
        let given = match &handler.k {
            // `h2c.NewHandler(handler, settings)` and the like.
            K::Extern(made) if depth < 4 => {
                let key = Rc::as_ptr(made) as usize;
                self.made.get(&key).map(|(_, args)| args.clone())
            }
            _ => None,
        };
        for inner in given.iter().flatten() {
            match inner_router(inner, 0) {
                Some(_) => self.outermost(inner),
                None => self.serve_function(inner, depth + 1),
            }
        }
        let whole = handler.real();
        // `func (s *server) ServeHTTP(w, r)`
        let own = match handler.func() {
            Some(_) => Some(handler.clone()),
            None => self.method_value(handler, "ServeHTTP"),
        };
        let Some(handler) = &own else {
            return;
        };
        let Some(f) = handler.func().cloned() else {
            return;
        };
        let node = f.node.clone();
        let writes = GoRepo::params(&node).into_iter().any(|(_, ty, _)| {
            let ty = ty.map_or(Ty::Unknown, |t| self.repo.ty(&t, &f.binds));
            stdlib::ctx_type(&ty) == Some(Fw::Writer)
        });
        let known = self.log.regs.iter().any(|r| {
            let last = r.handlers.last().and_then(|(h, _)| h.func());
            last.is_some_and(|f| f.node.id() == node.id())
        });
        if known || !writes {
            return;
        }
        if node.f.external {
            // A library's handler around this repository's one.
            if let (K::Struct { fields, .. }, true) = (&whole.k, depth < 4) {
                for (_, inner) in fields.iter() {
                    if inner_router(inner, 0).is_some() {
                        self.outermost(inner);
                    } else {
                        self.serve_function(inner, depth + 1);
                    }
                }
            }
            return;
        }
        let router = self.log.new_router("go-net-http");
        let mut paths = self.compared_paths(handler);
        if paths.is_empty() {
            paths.push(Val::str("/{path...}").at(&node));
        }
        for path in paths {
            let stated = Stated {
                own_path: true,
                ..Stated::default()
            };
            let handlers = vec![(handler.clone(), String::new())];
            self.register(&router, Some(Vec::new()), &path, handlers, stated, &node);
        }
    }

    /// The addresses a handler compares `r.URL.Path` with.
    pub fn compared_paths(&mut self, handler: &Val) -> Vec<Val> {
        let Some(f) = handler.func().cloned() else {
            return Vec::new();
        };
        let body = f.node.clone();
        // `path := r.URL.Path`
        let mut names: Vec<String> = Vec::new();
        for one in body.all("short_var_declaration") {
            if one.field_text("right").ends_with(".URL.Path") {
                names.push(one.field_text("left"));
            }
        }
        let is_path = |n: &Nd| {
            let text = n.text();
            text.ends_with(".URL.Path") || names.iter().any(|name| name == text)
        };
        let mut found: Vec<(Nd, bool)> = Vec::new();
        for one in body.all("expression_switch_statement") {
            if !one.field("value").is_some_and(|v| is_path(&v)) {
                continue;
            }
            for case in one.kids().iter().filter(|k| k.is("expression_case")) {
                let values = case.field("value").map(|v| v.kids()).unwrap_or_default();
                found.extend(values.into_iter().map(|v| (v, false)));
            }
        }
        for one in body.all("binary_expression") {
            if one.field_text("operator") != "==" {
                continue;
            }
            if let (Some(a), Some(b)) = (one.field("left"), one.field("right")) {
                if is_path(&a) {
                    found.push((b, false));
                } else if is_path(&b) {
                    found.push((a, false));
                }
            }
        }
        for one in body.all("call_expression") {
            let args = one.field("arguments").map(|a| a.kids()).unwrap_or_default();
            if let ("strings.HasPrefix", [first, second]) =
                (one.field_text("function").as_str(), args.as_slice())
            {
                if is_path(first) {
                    found.push((second.clone(), true));
                }
            }
        }
        found.sort_by_key(|(n, _)| n.i);
        let mut env = Env::new(&body.f, Rc::clone(&f.binds));
        let captured = f.captured.iter();
        env.vars
            .extend(captured.map(|(n, v)| (n.clone(), v.clone())));
        let mut out: Vec<Val> = Vec::new();
        for (node, prefix) in found {
            let val = self.eval(&mut env, &node);
            let Some(text) = val.as_str().filter(|t| t.starts_with('/')) else {
                self.need(
                    Some(&val),
                    &node,
                    "The path of this route is put together while the service runs.",
                );
                continue;
            };
            let path = if prefix {
                format!("{}/*", text.trim_end_matches('/'))
            } else {
                text.to_owned()
            };
            if !out.iter().any(|v| v.as_str() == Some(&path)) {
                out.push(Val::str(path).at(&node));
            }
        }
        out
    }
}
