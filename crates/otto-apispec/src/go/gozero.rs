//! go-zero: route tables given to a REST server, and its `httpx` helpers.

use std::rc::Rc;

use super::ctx::{ReplyBody, Style};
use super::eval::Interp;
use super::routes::Stated;
use super::stdlib;
use super::types::{named, Ty};
use super::value::{RouterVal, Val, K};
use crate::ast::Nd;
use crate::model::{Auth, Place, Scheme};

const JSON: &str = "application/json";
/// Name of the field that marks a value as a route option.
const OPTION: &str = "go-zero option";

const TAGS: &[(&str, Place)] = &[
    ("path", Place::Path),
    ("form", Place::Query),
    ("header", Place::Header),
];

fn option(name: &str, value: Val) -> Val {
    Val::with(
        Ty::Other,
        K::Struct {
            fields: Rc::new(vec![
                (OPTION.to_owned(), Val::str(name)),
                ("value".to_owned(), value),
            ]),
            complete: false,
        },
    )
}

impl Interp<'_> {
    pub fn gozero_function(&mut self, pkg: &str, name: &str, args: &[Val]) -> Option<Val> {
        if !stdlib::is_gozero(pkg) {
            return None;
        }
        let blank = Val::unknown();
        let error = || Val::of(Ty::Basic("error"));
        let arg = |i: usize| args.get(i).cloned().unwrap_or_else(Val::unknown);
        let second = args.get(1).unwrap_or(&blank);
        if !pkg.ends_with("httpx") {
            return match name {
                "WithPrefix" | "WithJwt" | "WithJwtTransition" | "WithSignature" => {
                    Some(option(name, arg(0)))
                }
                "WithMiddlewares" | "WithMiddleware" => {
                    // The routes with the middleware in front of each handler.
                    let mut wraps = Vec::new();
                    for item in args.iter().take(1) {
                        match &item.k {
                            K::List(items) | K::Tuple(items) => {
                                wraps.extend(items.iter().cloned());
                            }
                            _ => wraps.push(item.clone()),
                        }
                    }
                    let mut rows = Vec::new();
                    for (row, _) in self.handlers(args, &[], 1) {
                        rows.push(row.set_field(
                            "middlewares",
                            Val::with(Ty::Unknown, K::List(Rc::new(wraps.clone()))),
                        ));
                    }
                    Some(Val::with(
                        Ty::Slice(Rc::new(named(pkg, "Route"))),
                        K::List(Rc::new(rows)),
                    ))
                }
                "ToMiddleware" => Some(arg(0)),
                name if name.starts_with("With") => Some(option(name, Val::unknown())),
                _ => None,
            };
        }
        Some(match name {
            "Parse" => {
                self.bind_tagged(second, TAGS, &[], Style::GoZero);
                error()
            }
            "ParseJsonBody" => {
                self.decode_body(JSON, second);
                error()
            }
            "ParseForm" => {
                self.struct_params(second, "form", Place::Query);
                error()
            }
            "ParsePath" => {
                self.struct_params(second, "path", Place::Path);
                error()
            }
            "ParseHeaders" => {
                self.struct_params(second, "header", Place::Header);
                error()
            }
            "Ok" => self.reply(Some(&Val::int(200)), None, ReplyBody::None),
            "OkJson" => self.reply(
                Some(&Val::int(200)),
                Some(JSON),
                ReplyBody::Value(second.clone()),
            ),
            "OkJsonCtx" => self.reply(Some(&Val::int(200)), Some(JSON), ReplyBody::Value(arg(2))),
            "WriteJson" => self.reply(Some(second), Some(JSON), ReplyBody::Value(arg(2))),
            "WriteJsonCtx" => self.reply(args.get(2), Some(JSON), ReplyBody::Value(arg(3))),
            "Error" | "ErrorCtx" => {
                // The default answer; a service may install its own.
                self.reply(
                    Some(&Val::int(400)),
                    Some("text/plain"),
                    ReplyBody::Value(Val::of(Ty::Basic("string"))),
                )
            }
            _ => return None,
        })
    }

    pub fn gozero_router(
        &mut self,
        router: &Rc<RouterVal>,
        name: &str,
        args: &[Val],
        nodes: &[Nd],
        n: &Nd,
    ) -> Val {
        match name {
            "Use" => {
                let handlers = self.handlers(args, nodes, 0);
                self.add_use(router, "", handlers, n);
            }
            "AddRoute" | "AddRoutes" => {
                let first = args.first().cloned().unwrap_or_else(Val::unknown);
                let rows = match &first.k {
                    K::List(rows) => rows.as_ref().clone(),
                    K::Struct { .. } => vec![first.clone()],
                    _ => {
                        self.need(
                            None,
                            n,
                            "This list of routes is made while the service runs.",
                        );
                        return Val::unknown();
                    }
                };
                let mut prefix = String::new();
                let mut auth = None;
                for (option, _) in self.handlers(args, nodes, 1) {
                    let kind = option.known_field(OPTION).and_then(Val::as_str);
                    match kind {
                        Some("WithPrefix") => {
                            match option.known_field("value").and_then(Val::as_str) {
                                Some(text) => prefix = text.to_owned(),
                                None => {
                                    self.need(
                                        None,
                                        n,
                                        "The prefix of these routes is chosen while the service runs.",
                                    );
                                    return Val::unknown();
                                }
                            }
                        }
                        Some("WithJwt" | "WithJwtTransition") => {
                            auth = Some(Auth::Schemes {
                                any_of: vec![vec![Scheme::Bearer]],
                                optional: false,
                            });
                        }
                        Some("WithSignature") => auth = Some(Auth::Unknown),
                        _ => {}
                    }
                }
                let inner = self.log.inner(router, &prefix, Vec::new());
                for row in rows {
                    let path = row
                        .known_field("Path")
                        .cloned()
                        .unwrap_or_else(Val::unknown);
                    let methods = row.known_field("Method").and_then(|m| self.methods_of(m));
                    let mut handlers = Vec::new();
                    if let Some(K::List(wraps)) = row.known_field("middlewares").map(|m| &m.k) {
                        for wrap in wraps.iter() {
                            handlers.push((wrap.clone(), String::new()));
                        }
                    }
                    let handler = row.known_field("Handler").cloned();
                    handlers.push((handler.unwrap_or_else(Val::unknown), String::new()));
                    let stated = Stated {
                        auth: auth.clone(),
                        ..Stated::default()
                    };
                    self.register(&inner, methods, &path, handlers, stated, n);
                }
            }
            _ => {}
        }
        Val::unknown()
    }
}
