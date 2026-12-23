//! Iris: controllers whose method names are their routes, and problems.

use std::rc::Rc;

use super::ctx::ReplyBody;
use super::eval::{component, Env, Interp};
use super::routes::{router_val, verb, Stated};
use super::stdlib;
use super::types::Ty;
use super::value::{RouterVal, Src, Val, K};
use super::GoRepo;
use crate::ast::Nd;
use crate::model::Place;

const JSON: &str = "application/json";
const TEXT: &str = "text/plain";

/// Methods of a controller that Iris calls itself.
const HOOKS: &[&str] = &[
    "BeforeActivation",
    "AfterActivation",
    "BeginRequest",
    "EndRequest",
];

/// `PutByNightsBy` to its method and path.
fn named_route(name: &str) -> Option<(Vec<String>, String)> {
    let mut words: Vec<String> = Vec::new();
    for c in name.chars() {
        match words.last_mut() {
            Some(word) if !c.is_uppercase() => word.push(c),
            _ => words.push(c.to_string()),
        }
    }
    let mut words = words.into_iter().peekable();
    let first = words.next()?;
    let methods = match verb(&first) {
        Some(method) => vec![method.to_owned()],
        None if first == "Any" || first == "All" => Vec::new(),
        None => return None,
    };
    let mut path = String::new();
    let mut params = 0;
    while let Some(word) = words.next() {
        path.push('/');
        if word != "By" {
            path.push_str(&word.to_lowercase());
            continue;
        }
        params += 1;
        let rest = words.next_if(|w| w == "Wildcard").is_some();
        path.push_str(&format!(
            "{{param{params}{}}}",
            if rest { ":path" } else { "" }
        ));
    }
    Some((methods, path))
}

impl Interp<'_> {
    /// `mvc.New(party)` and `mvc.Configure(party, setup)`.
    pub fn mvc_function(
        &mut self,
        env: &mut Env,
        name: &str,
        args: &[Val],
        nodes: &[Nd],
        n: &Nd,
    ) -> Option<Val> {
        if self.rec.is_some() || !matches!(name, "New" | "Configure") {
            return None;
        }
        let party = args.first()?;
        let router = match &party.k {
            K::Router(router) => Rc::clone(router),
            _ => self.log.implied_router(stdlib::router_type(&party.ty)?),
        };
        let app = router_val(router.as_ref().clone());
        for (setup, _) in self.handlers(args, nodes, 1) {
            self.apply(env, &setup, vec![app.clone()], n);
        }
        Some(app)
    }

    /// `app.Handle(new(Controller))`: a route for every method whose name
    /// starts with an HTTP method, and those the controller adds itself.
    pub fn mvc_controller(&mut self, env: &mut Env, router: &RouterVal, controller: &Val, n: &Nd) {
        let known = controller.ty.named().cloned();
        let methods = known.as_ref().and_then(|t| {
            let pkg = self.repo.pkg(&t.pkg)?;
            let mut all: Vec<_> = pkg.methods.get(&t.name)?.values().cloned().collect();
            all.sort_by_key(|d| d.nd.i);
            Some(all)
        });
        let Some(methods) = methods else {
            self.need(None, n, "The source of this controller is not available.");
            return;
        };
        let mut inner = router.clone();
        inner.controller = Some(Rc::new(controller.clone()));
        let before = self.log.regs.len();
        if let Some(setup) = self.method_value(controller, "BeforeActivation") {
            self.apply(env, &setup, vec![router_val(inner.clone())], n);
        }
        let by_hand: Vec<String> = self.log.regs[before..]
            .iter()
            .filter_map(|r| r.handlers.last()?.0.func().map(|f| f.name.clone()))
            .collect();
        for decl in methods {
            if HOOKS.contains(&decl.name.as_str()) || by_hand.contains(&decl.name) {
                continue;
            }
            let Some((methods, path)) = named_route(&decl.name) else {
                continue;
            };
            let path = Val::str(path).at(&decl.nd);
            let name = Val::str(decl.name.clone());
            let handlers = vec![(name, decl.name.clone())];
            self.register(&inner, Some(methods), &path, handlers, Stated::default(), n);
        }
    }

    /// Evaluate a controller method, whose arguments come from the request and
    /// whose results are the answer. `names` are the path parameters.
    pub fn run_action(&mut self, val: &Val, names: &[String]) -> (bool, Val) {
        let Some(f) = val
            .func()
            .filter(|f| f.node.field("body").is_some())
            .cloned()
        else {
            return (false, Val::unknown());
        };
        let mut names = names.iter();
        let mut args = Vec::new();
        for (_, node, _) in GoRepo::params(&f.node) {
            let ty = node.map_or(Ty::Unknown, |t| self.repo.ty(&t, &f.binds));
            if let Some(fw) = stdlib::ctx_type(&ty) {
                args.push(Val::with(ty, K::Ctx(fw)));
                continue;
            }
            let under = self.repo.underlying(ty.base());
            if let (Ty::Basic(_), Some(name)) = (&under, names.next()) {
                self.param(Place::Path, &Val::str(name.clone()), ty.clone(), None);
                args.push(Val::from_request(ty, Src::Path(name.clone())));
                continue;
            }
            // Other structs with tags are filled from the request; services are
            // handed over by the application.
            let arg = Val::of(ty);
            if matches!(under, Ty::Struct(..)) && self.is_tagged(&arg.ty) {
                if self.sends_body() {
                    self.decode_by_type(&arg);
                } else {
                    self.struct_params(&arg, "url", Place::Query);
                }
            }
            args.push(arg);
        }
        let result = self.call_fn(&f, args, None);
        let types = match self.repo.result_type(&f.node, &f.binds) {
            Ty::Tuple(types) => types.as_ref().clone(),
            Ty::Unknown => Vec::new(),
            one => vec![one],
        };
        for option in result.options() {
            if !types.is_empty() {
                self.action_result(&option, &types);
            }
        }
        (true, Val::unknown())
    }

    fn is_tagged(&self, ty: &Ty) -> bool {
        let Ty::Struct(body, binds) = self.repo.underlying(ty.base()) else {
            return false;
        };
        self.repo.struct_fields(&body, &binds).iter().any(|(f, _)| {
            ["json", "form", "url", "xml"]
                .iter()
                .any(|t| super::ctx::tag_value(&f.tag, t).is_some())
        })
    }

    /// The answer Iris makes of the results of one path through a method.
    fn action_result(&mut self, result: &Val, types: &[Ty]) {
        let mut status: Option<Val> = None;
        let mut texts: Vec<Val> = Vec::new();
        let mut body: Option<Val> = None;
        for (i, ty) in types.iter().enumerate() {
            let part = if types.len() == 1 {
                result.clone()
            } else {
                component(result, i)
            };
            if ty.is_error() {
                if !matches!(part.k, K::Nil) {
                    let text = ReplyBody::Value(Val::of(Ty::Basic("string")));
                    let code = status.clone().unwrap_or_else(|| Val::int(400));
                    self.reply(Some(&code), Some(TEXT), text);
                }
            } else if ty.is_int() {
                status = Some(part);
            } else if ty.is_string() {
                texts.push(part);
            } else if !matches!((ty, &part.k), (Ty::Basic("bool"), _) | (_, K::Nil)) {
                body = Some(if part.ty.is_unknown() {
                    part.typed(ty.clone())
                } else {
                    part
                });
            }
        }
        // A second text is the content type.
        let mime = texts
            .get(1)
            .and_then(Val::as_str)
            .map(super::ctx::plain_mime);
        let status = status.as_ref();
        match body {
            Some(response) if response.ty.is_named(stdlib::is_iris, &["Response"]) => {
                self.mvc_response(&response, status);
            }
            Some(view) if view.ty.is_named(stdlib::is_iris, &["View"]) => {
                let text = ReplyBody::Value(Val::of(Ty::Basic("string")));
                let own = view.known_field("Code").cloned();
                self.reply(own.as_ref().or(status), Some("text/html"), text);
            }
            Some(result)
                if result
                    .ty
                    .is_named(stdlib::is_iris, &["Result", "Preflight"]) =>
            {
                self.reply(status, None, ReplyBody::Unknown);
            }
            Some(body) if matches!(&body.ty, Ty::Slice(b) if **b == Ty::Basic("byte")) => {
                self.send_raw(status, Some(&body), TEXT);
            }
            Some(body) => {
                self.reply(
                    status,
                    Some(mime.as_deref().unwrap_or(JSON)),
                    ReplyBody::Value(body),
                );
            }
            None if !texts.is_empty() => {
                let text = ReplyBody::Value(Val::of(Ty::Basic("string")));
                self.reply(status, Some(mime.as_deref().unwrap_or(TEXT)), text);
            }
            None if status.is_some() => {
                self.reply(status, None, ReplyBody::None);
            }
            None => {}
        }
    }

    /// `mvc.Response{Code: 201, Object: created}`.
    fn mvc_response(&mut self, response: &Val, status: Option<&Val>) {
        let field = |name: &str| {
            let val = response.known_field(name).cloned();
            val.filter(|v| !matches!(v.k, K::Nil))
        };
        let code = field("Code");
        let status = code.as_ref().or(status);
        let mime = field("ContentType").and_then(|m| m.as_str().map(super::ctx::plain_mime));
        let string = || ReplyBody::Value(Val::of(Ty::Basic("string")));
        if field("Path").is_some() {
            let found = Val::int(302);
            self.reply(status.or(Some(&found)), None, ReplyBody::None);
        } else if let Some(object) = field("Object") {
            self.reply(
                status,
                Some(mime.as_deref().unwrap_or(JSON)),
                ReplyBody::Value(object),
            );
        } else if field("Text").is_some() {
            self.reply(status, Some(mime.as_deref().unwrap_or(TEXT)), string());
        } else if let Some(content) = field("Content") {
            self.st.mime = mime;
            self.send_raw(status, Some(&content), TEXT);
        } else if field("Err").is_some() {
            let bad = Val::int(400);
            self.reply(status.or(Some(&bad)), Some(TEXT), string());
        } else {
            self.reply(status, None, ReplyBody::None);
        }
    }
}

/// `iris.NewProblem()`, an object that is filled step by step.
pub(crate) fn new_problem() -> Val {
    Val::with(
        Ty::Other,
        K::Struct {
            fields: Rc::new(Vec::new()),
            complete: false,
        },
    )
}

/// `.Title("...")`, `.Status(400)` and the other parts of a problem.
pub(crate) fn problem_call(base: &Val, name: &str, args: &[Val]) -> Option<Val> {
    if !matches!((&base.ty, &base.k), (Ty::Other, K::Struct { .. })) {
        return None;
    }
    let first = args.first()?;
    let text = || Val::of(Ty::Basic("string"));
    Some(match name {
        "Type" | "Title" | "Detail" | "Instance" => base.set_field(&name.to_lowercase(), text()),
        "Status" => base.set_field("status", first.clone()),
        "Key" => base.set_field(first.as_str()?, args.get(1)?.clone()),
        "Cause" => base.set_field("cause", new_problem()),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_method_name_is_a_route() {
        let path = |name: &str| named_route(name).map(|(m, p)| (m.join(","), p));
        let route = |method: &str, path: &str| Some((method.to_owned(), path.to_owned()));
        assert_eq!(path("Get"), route("GET", ""));
        assert_eq!(path("PostOpenBox"), route("POST", "/open/box"));
        assert_eq!(path("GetByLidsBy"), route("GET", "/{param1}/lids/{param2}"));
        assert_eq!(
            path("GetFileByWildcard"),
            route("GET", "/file/{param1:path}")
        );
        assert_eq!(path("AnyThing"), route("", "/thing"));
        assert_eq!(path("Month"), None);
    }
}
