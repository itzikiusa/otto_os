//! go-restful: web services whose routes are described by a chain of calls.

use std::rc::Rc;

use super::contexts::entity_kinds;
use super::ctx::{BodyUse, ParamUse, ReplyBody, ReplyUse, Style};
use super::eval::{Env, Interp};
use super::routes::{join, verb, Kind, Reg, Stated};
use super::types::Ty;
use super::value::{RouterVal, Val, K};
use crate::ast::Nd;
use crate::model::Place;

/// Name of the field that marks a value as a described parameter.
const PARAMETER: &str = "restful parameter";

/// `ws.PathParameter("id", "...")` and the other places.
fn parameter(name: &str, args: &[Val]) -> Option<Val> {
    let place = match name {
        "PathParameter" => "path",
        "QueryParameter" => "query",
        "HeaderParameter" => "header",
        "FormParameter" | "MultiPartFormParameter" => "form",
        "BodyParameter" => "body",
        _ => return None,
    };
    let text = |i: usize| args.get(i).cloned().unwrap_or_else(|| Val::str(""));
    Some(Val::with(
        Ty::Other,
        K::Struct {
            fields: Rc::new(vec![
                (PARAMETER.to_owned(), Val::str(place)),
                ("file".to_owned(), Val::bool(name.starts_with("Multi"))),
                ("name".to_owned(), text(0)),
                ("description".to_owned(), text(1)),
            ]),
            complete: false,
        },
    ))
}

/// A step in describing a parameter, such as `.DataType("integer")`.
pub(crate) fn parameter_call(base: &Val, name: &str, args: &[Val]) -> Option<Val> {
    base.known_field(PARAMETER)?;
    let first = args.first().cloned().unwrap_or_else(Val::unknown);
    Some(match name {
        "DataType" => base.set_field("type", first),
        "Required" => base.set_field("required", first),
        "DefaultValue" => base.set_field("default", first),
        "DataFormat" => base.set_field("format", first),
        "AllowMultiple" => base.set_field("many", first),
        _ => base.clone(),
    })
}

fn stated_parameter(param: &Val) -> Option<Result<ParamUse, BodyUse>> {
    let place = param.known_field(PARAMETER)?.as_str()?;
    let name = param.known_field("name")?.as_str()?.to_owned();
    let place = match place {
        "path" => Place::Path,
        "query" => Place::Query,
        "header" => Place::Header,
        "form" => Place::Cookie,
        // The body is described better by `Reads`.
        _ => return None,
    };
    let kind = param.known_field("type").and_then(Val::as_str);
    let ty = match kind {
        Some("integer" | "int" | "int64" | "int32") => Ty::Basic("int"),
        Some("number" | "float" | "float64" | "double") => Ty::Basic("float64"),
        Some("boolean" | "bool") => Ty::Basic("bool"),
        _ => Ty::Basic("string"),
    };
    let many = param.known_field("many").and_then(Val::as_bool) == Some(true);
    let required = param.known_field("required").and_then(Val::as_bool) == Some(true);
    // There are no cookie parameters here: it stood for a form field.
    if place == Place::Cookie {
        let parts = param.known_field("file").and_then(Val::as_bool) == Some(true);
        return Some(Err(BodyUse::Field {
            name,
            file: parts && kind == Some("file"),
            ty: if many { Ty::Slice(Rc::new(ty)) } else { ty },
            required,
        }));
    }
    let default = param
        .known_field("default")
        .and_then(Val::as_str)
        .filter(|d| !d.is_empty())
        .map(|d| serde_json::json!(d));
    Some(Ok(ParamUse {
        place,
        name,
        ty: if many { Ty::Slice(Rc::new(ty)) } else { ty },
        format: match param.known_field("format").and_then(Val::as_str) {
            Some("date-time") => Some("date-time"),
            Some("date") => Some("date"),
            Some("uuid") => Some("uuid"),
            _ => None,
        },
        default,
        rules: if required {
            "required".to_owned()
        } else {
            String::new()
        },
        description: param
            .known_field("description")
            .and_then(Val::as_str)
            .filter(|d| !d.is_empty())
            .map(str::to_owned),
    }))
}

impl Interp<'_> {
    pub fn restful_function(
        &mut self,
        name: &str,
        args: &[Val],
        nodes: &[Nd],
        n: &Nd,
    ) -> Option<Val> {
        if self.rec.is_some() {
            return None;
        }
        if let Some(param) = parameter(name, args) {
            return Some(param);
        }
        match name {
            "Add" | "Filter" => {
                let container = self.log.default_router("go-restful");
                Some(self.restful_router(&container, name, args, nodes, n))
            }
            _ => None,
        }
    }

    /// Methods of a web service or a container.
    pub fn restful_router(
        &mut self,
        router: &Rc<RouterVal>,
        name: &str,
        args: &[Val],
        nodes: &[Nd],
        n: &Nd,
    ) -> Val {
        let same = Val::with(Ty::Unknown, K::Router(Rc::clone(router)));
        let blank = Val::unknown();
        let first = args.first().unwrap_or(&blank);
        if let Some(param) = parameter(name, args) {
            return param;
        }
        let method = verb(name).map(str::to_owned);
        if method.is_some() || name == "Method" {
            let methods = match (method, first.as_str()) {
                (Some(method), _) => vec![method],
                (None, Some(method)) => vec![method.to_ascii_uppercase()],
                _ => Vec::new(),
            };
            let given = if name == "Method" { None } else { args.first() };
            let index = self.restful_draft(router, methods, given, n);
            return Val::with(Ty::Unknown, K::Reg(index));
        }
        match name {
            "Consumes" | "Produces" => {
                let kinds = self.kinds(args);
                let app = &mut self.log.apps[router.app as usize];
                if name == "Consumes" {
                    app.consumes = kinds;
                } else {
                    app.produces = kinds;
                }
            }
            "Path" => match first.as_str() {
                Some(path) => self.log.apps[router.app as usize].root = path.to_owned(),
                None => {
                    self.log.apps[router.app as usize].unknown_root = true;
                    self.need(
                        None,
                        n,
                        "The path of this service is put together while the service runs.",
                    );
                }
            },
            "Add" => {
                for service in args {
                    if let K::Router(child) = &service.k {
                        self.mount(router, "", &child.clone(), Vec::new());
                    }
                }
            }
            "Filter" => {
                let handlers = self.handlers(args, nodes, 0);
                self.add_use(router, "", handlers, n);
            }
            "Route" => {
                if let K::Reg(index) = first.k {
                    let known = self.log.regs[index].handlers.last().is_some();
                    if self.log.regs[index].kind == Kind::Dropped {
                        // Its path is not known, which is said already.
                    } else if known {
                        self.log.regs[index].kind = Kind::Route;
                        self.restful_entities(index);
                    } else {
                        self.need(None, n, "The handler of this route could not be found.");
                    }
                }
            }
            _ => {}
        }
        same
    }

    /// Media types given one by one or as a list.
    fn kinds(&self, args: &[Val]) -> Vec<String> {
        let all = self.handlers(args, &[], 0);
        all.iter()
            .filter_map(|(v, _)| v.as_str())
            .map(str::to_owned)
            .collect()
    }

    /// Say every entity of a route once for each kind the route names.
    fn restful_entities(&mut self, index: usize) {
        let stated = &mut self.log.regs[index].stated;
        let (takes, gives) = (
            entity_kinds(&stated.consumes),
            entity_kinds(&stated.produces),
        );
        for body in std::mem::take(&mut stated.bodies) {
            match body {
                BodyUse::Typed {
                    ty, skip, style, ..
                } => {
                    stated
                        .bodies
                        .extend(takes.iter().map(|&mime| BodyUse::Typed {
                            mime,
                            ty: ty.clone(),
                            skip: skip.clone(),
                            style,
                        }));
                }
                other => stated.bodies.push(other),
            }
        }
        for reply in std::mem::take(&mut stated.replies) {
            if matches!(reply.body, ReplyBody::Value(_)) {
                stated.replies.extend(gives.iter().map(|mime| ReplyUse {
                    mime: Some((*mime).to_owned()),
                    ..reply.clone()
                }));
            } else {
                stated.replies.push(reply);
            }
        }
    }

    fn restful_draft(
        &mut self,
        router: &RouterVal,
        methods: Vec<String>,
        path: Option<&Val>,
        n: &Nd,
    ) -> usize {
        let (file, line, library) = self.position(path, n);
        let root = self.log.apps[router.app as usize].root.clone();
        // Without the path of the service no route of it is known.
        let mut kind = match self.log.apps[router.app as usize].unknown_root {
            true => Kind::Dropped,
            false => Kind::Draft,
        };
        let own = match path {
            Some(path) => match path.as_str() {
                Some(text) => text.to_owned(),
                None => {
                    self.need(
                        Some(path),
                        n,
                        "The path of this route is put together while the service runs.",
                    );
                    kind = Kind::Dropped;
                    String::new()
                }
            },
            None => String::new(),
        };
        let app = &self.log.apps[router.app as usize];
        let stated = Stated {
            consumes: app.consumes.clone(),
            produces: app.produces.clone(),
            ..Stated::default()
        };
        self.log.regs.push(Reg {
            kind,
            methods,
            path: join("go-restful", &root, &own),
            router: router.clone(),
            handlers: Vec::new(),
            file,
            line,
            library,
            text: self.own_text(n),
            stated,
        });
        self.log.regs.len() - 1
    }

    /// A step in describing a route.
    pub fn restful_builder(
        &mut self,
        env: &mut Env,
        index: usize,
        name: &str,
        args: &[Val],
        nodes: &[Nd],
        n: &Nd,
    ) -> Val {
        let same = Val::with(Ty::Unknown, K::Reg(index));
        let text = |i: usize| args.get(i).and_then(Val::as_str).map(str::to_owned);
        let reply = |status: Option<i64>, val: Option<&Val>| ReplyUse {
            status,
            mime: Some("application/json".to_owned()),
            body: match val {
                Some(v) if !matches!(v.k, K::Nil) => {
                    // An example value stands for its type.
                    ReplyBody::Value(Val::of(v.ty.clone()))
                }
                _ => ReplyBody::None,
            },
            tentative: false,
            style: Style::Plain,
        };
        match name {
            "To" => {
                let mut handlers = self.handlers(args, nodes, 0);
                let reg = &mut self.log.regs[index];
                reg.handlers.append(&mut handlers);
            }
            "Filter" => {
                let filters = self.handlers(args, nodes, 0);
                let reg = &mut self.log.regs[index];
                // The handler stays last whatever the order of the chain.
                let at = reg.handlers.len().saturating_sub(1);
                for (i, filter) in filters.into_iter().enumerate() {
                    reg.handlers.insert(at + i, filter);
                }
            }
            "Path" => {
                if let Some(path) = text(0) {
                    let app = self.log.regs[index].router.app as usize;
                    let root = self.log.apps[app].root.clone();
                    self.log.regs[index].path = join("go-restful", &root, &path);
                } else {
                    self.need(
                        args.first(),
                        n,
                        "The path of this route is put together while the service runs.",
                    );
                    self.log.regs[index].kind = Kind::Dropped;
                }
            }
            "Consumes" => self.log.regs[index].stated.consumes = self.kinds(args),
            "Produces" => self.log.regs[index].stated.produces = self.kinds(args),
            "Method" => {
                if let Some(method) = text(0) {
                    self.log.regs[index].methods = vec![method.to_ascii_uppercase()];
                }
            }
            "Doc" => self.log.regs[index].stated.summary = text(0),
            "Notes" => self.log.regs[index].stated.description = text(0),
            "Operation" => self.log.regs[index].stated.operation_id = text(0),
            "Deprecate" => self.log.regs[index].stated.deprecated = true,
            "Param" => {
                let stated = &mut self.log.regs[index].stated;
                match args.first().and_then(stated_parameter) {
                    Some(Ok(param)) => stated.params.push(param),
                    Some(Err(field)) => stated.bodies.push(field),
                    None => {}
                }
            }
            "Reads" => {
                if let Some(sample) = args.first() {
                    self.log.regs[index].stated.bodies.push(BodyUse::Typed {
                        mime: "application/json",
                        ty: sample.ty.base().clone(),
                        skip: Vec::new(),
                        style: Style::Plain,
                    });
                }
            }
            "Writes" => {
                let reply = reply(Some(200), args.first());
                self.log.regs[index].stated.replies.push(reply);
            }
            "Returns" | "ReturnsWithHeaders" => {
                let status = args.first().and_then(Val::as_int);
                let reply = reply(status, args.get(2));
                let replies = &mut self.log.regs[index].stated.replies;
                // `Returns` says more than the `Writes` before it.
                replies
                    .retain(|r| r.status != status || !matches!(reply.body, ReplyBody::Value(_)));
                replies.push(reply);
            }
            "DefaultReturns" => {
                let reply = reply(None, args.get(1));
                self.log.regs[index].stated.replies.push(reply);
            }
            "Metadata" => {
                let key = nodes.first().map(|k| k.text().to_ascii_lowercase());
                if key.is_some_and(|k| k.contains("tag")) {
                    if let Some(K::List(tags)) = args.get(1).map(|v| &v.k) {
                        self.log.regs[index].stated.tags = tags
                            .iter()
                            .filter_map(Val::as_str)
                            .map(str::to_owned)
                            .collect();
                    }
                }
            }
            "Do" => {
                for (step, _) in self.handlers(args, nodes, 0) {
                    self.apply(env, &step, vec![same.clone()], n);
                }
            }
            _ => {}
        }
        same
    }
}
