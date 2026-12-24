//! Beego: controllers with method mappings, comment routes, namespaces and
//! automatic routes.

use std::rc::Rc;

use super::eval::Interp;
use super::routes::{router_val, verb, Kind, Reg, Stated};
use super::types::{Method, Ty};
use super::value::{Fw, RouterVal, Val, K};
use crate::ast::Nd;

const CONTROLLER_METHODS: &[(&str, &str)] = &[
    ("Get", "GET"),
    ("Post", "POST"),
    ("Put", "PUT"),
    ("Delete", "DELETE"),
    ("Patch", "PATCH"),
    ("Head", "HEAD"),
    ("Options", "OPTIONS"),
];

/// Methods every controller has that are not actions.
const HOOKS: &[&str] = &[
    "Init",
    "Prepare",
    "Finish",
    "URLMapping",
    "Render",
    "HandlerFunc",
    "Mapping",
];

impl Interp<'_> {
    /// Package-level functions of Beego.
    pub fn beego_function(
        &mut self,
        name: &str,
        args: &[Val],
        nodes: &[Nd],
        n: &Nd,
    ) -> Option<Val> {
        if self.rec.is_some() {
            return None;
        }
        if name == "NewNamespace" {
            let router = self.log.new_router("go-beego");
            let prefix = args.first().and_then(Val::as_str).unwrap_or("").to_owned();
            let inner = self.log.inner(&router, &prefix, Vec::new());
            self.namespace_items(&inner, &args[1.min(args.len())..]);
            return Some(router_val(inner));
        }
        if let Some(rest) = name.strip_prefix("NS") {
            // Belongs to a namespace that is still being put together.
            let item = vec![
                ("ns".to_owned(), Val::str(rest)),
                (
                    "args".to_owned(),
                    Val::with(Ty::Unknown, K::List(Rc::new(args.to_vec()))),
                ),
            ];
            return Some(
                Val::with(
                    Ty::Other,
                    K::Struct {
                        fields: Rc::new(item),
                        complete: false,
                    },
                )
                .at(n),
            );
        }
        let known = verb(name).is_some()
            || matches!(
                name,
                "Any"
                    | "Router"
                    | "RESTRouter"
                    | "Include"
                    | "AutoRouter"
                    | "AutoPrefix"
                    | "Handler"
                    | "AddNamespace"
                    | "InsertFilter"
                    | "InsertFilterChain"
                    | "SetStaticPath"
            )
            || name.starts_with("Ctrl");
        if !known {
            return None;
        }
        let router = self.log.default_router("go-beego");
        Some(self.beego_router(&router, name, args, nodes, n))
    }

    fn namespace_items(&mut self, router: &RouterVal, items: &[Val]) {
        for item in items {
            let (Some(kind), Some(list)) = (
                item.known_field("ns").and_then(Val::as_str),
                item.known_field("args"),
            ) else {
                continue;
            };
            let (K::List(args), Some(at)) = (&list.k, item.at.clone()) else {
                continue;
            };
            let nodes = at.field("arguments").map(|a| a.kids()).unwrap_or_default();
            match kind {
                "Namespace" => {
                    let prefix = args.first().and_then(Val::as_str).unwrap_or("").to_owned();
                    let inner = self.log.inner(router, &prefix, Vec::new());
                    self.namespace_items(&inner, &args[1.min(args.len())..]);
                }
                "Before" => {
                    let handlers = self.handlers(args, &nodes, 0);
                    self.add_use(router, "", handlers, &at);
                }
                "After" | "Cond" => {}
                _ => {
                    let router = Rc::new(router.clone());
                    self.beego_router(&router, kind, args, &nodes, &at);
                }
            }
        }
    }

    /// A method of a Beego server or namespace, or the function of that name.
    pub fn beego_router(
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
        if let Some(rest) = name.strip_prefix("Ctrl") {
            // `web.CtrlGet("/x", (*Ctrl).Method)`
            let methods = match verb(rest) {
                Some(method) => vec![method.to_owned()],
                None => Vec::new(),
            };
            let handler = nodes.get(1).and_then(|m| self.method_expression(m));
            let handlers = match handler {
                Some(val) => self.controller_chain(val),
                None => self.handlers(args, nodes, 1),
            };
            self.register(router, Some(methods), first, handlers, Stated::default(), n);
            return same;
        }
        if verb(name).is_some() || matches!(name, "Any" | "Handler") {
            let methods = verb(name).map(|m| vec![m.to_owned()]).unwrap_or_default();
            let handlers = self.handlers(args, nodes, 1);
            self.register(router, Some(methods), first, handlers, Stated::default(), n);
            return same;
        }
        match name {
            "Router" => {
                let controller = args.get(1).cloned().unwrap_or_else(Val::unknown);
                let mapping: Vec<&str> = args.iter().skip(2).filter_map(Val::as_str).collect();
                if args.len() > 2 && mapping.len() + 2 != args.len() {
                    self.need(
                        Some(first),
                        n,
                        "Which methods this controller serves is decided while the service runs.",
                    );
                    return same;
                }
                self.controller_routes(router, first, &controller, &mapping.join(";"), n);
            }
            "RESTRouter" => {
                let controller = args.get(1).cloned().unwrap_or_else(Val::unknown);
                self.controller_routes(router, first, &controller, "", n);
                if let Some(path) = first.as_str() {
                    let item = Val {
                        at: first.at.clone(),
                        ..Val::str(format!("{}/:objectId", path.trim_end_matches('/')))
                    };
                    self.controller_routes(router, &item, &controller, "", n);
                }
            }
            "Include" => {
                for controller in args {
                    self.comment_routes(router, controller, n);
                }
            }
            "AutoRouter" => self.auto_routes(router, "", first, n),
            "AutoPrefix" => {
                let prefix = first.as_str().unwrap_or("").to_owned();
                if let Some(controller) = args.get(1) {
                    self.auto_routes(router, &prefix, controller, n);
                }
            }
            "AddNamespace" | "Namespace" => {
                for child in args {
                    if let K::Router(child) = &child.k {
                        self.mount(router, "", &child.clone(), Vec::new());
                    }
                }
            }
            "InsertFilter" | "InsertFilterChain" => {
                let position = nodes
                    .get(1)
                    .map(|p| p.text().to_owned())
                    .unwrap_or_default();
                let at = if name == "InsertFilter" { 2 } else { 1 };
                let after = position.ends_with("AfterExec") || position.ends_with("FinishRouter");
                if let (Some(path), Some(handler), false) = (first.as_str(), args.get(at), after) {
                    let text = nodes
                        .get(at)
                        .map(|t| t.text().to_owned())
                        .unwrap_or_default();
                    let (file, line, library) = self.position(Some(first), n);
                    let whole = path.ends_with('*');
                    self.log.regs.push(Reg {
                        kind: if whole { Kind::Use } else { Kind::Filter },
                        methods: Vec::new(),
                        path: path.trim_end_matches('*').to_owned(),
                        router: router.as_ref().clone(),
                        handlers: vec![(handler.clone(), text.clone())],
                        file,
                        line,
                        library,
                        text,
                        stated: Stated::default(),
                    });
                }
            }
            "Filter" => {
                if first.as_str() == Some("before") {
                    let handlers = self.handlers(args, nodes, 1);
                    self.add_use(router, "", handlers, n);
                }
            }
            "SetStaticPath" => {
                self.static_files(router, name, args, n);
            }
            _ => {}
        }
        same
    }

    /// A controller value as the receiver of its methods.
    fn as_controller(controller: &Val) -> Val {
        Val {
            k: K::Ctx(Fw::Controller),
            ..controller.clone()
        }
    }

    /// An action, with the controller's `Prepare` in front of it.
    fn controller_chain(&mut self, action: Val) -> Vec<(Val, String)> {
        let mut out = Vec::new();
        if let Some(recv) = action.func().and_then(|f| f.recv.clone()) {
            if self.declares(&recv.ty, "Prepare") {
                if let Some(prepare) = self.method_value(&recv, "Prepare") {
                    out.push((prepare, "Prepare".to_owned()));
                }
            }
        }
        let text = action.func().map(|f| f.name.clone()).unwrap_or_default();
        out.push((action, text));
        out
    }

    /// Whether the repository itself declares a method of a type.
    fn declares(&self, ty: &Ty, method: &str) -> bool {
        matches!(
            self.repo.method(ty, method),
            Some(Method::Decl(decl, _)) if !super::stdlib::is_framework(&decl.nd.f.pkg)
        )
    }

    /// `(*Ctrl).Method` or `Ctrl.Method`.
    fn method_expression(&mut self, n: &Nd) -> Option<Val> {
        let owner = n.field("operand")?;
        let mut inner = owner;
        while matches!(
            inner.kind(),
            "parenthesized_expression" | "unary_expression"
        ) {
            inner = inner
                .field("operand")
                .or_else(|| inner.kids().into_iter().next())?;
        }
        let ty = self.repo.ty(&inner, &super::types::no_binds());
        if ty.is_unknown() {
            return None;
        }
        let recv = Self::as_controller(&Val::of(Ty::Ptr(Rc::new(ty))));
        self.method_value(&recv, &n.field_text("field"))
    }

    fn controller_routes(
        &mut self,
        router: &RouterVal,
        path: &Val,
        controller: &Val,
        mapping: &str,
        n: &Nd,
    ) {
        let recv = Self::as_controller(controller);
        let mut actions: Vec<(Vec<String>, String)> = Vec::new();
        if mapping.trim().is_empty() {
            for (action, method) in CONTROLLER_METHODS {
                if self.declares(&recv.ty, action) {
                    actions.push((vec![(*method).to_owned()], (*action).to_owned()));
                }
            }
        } else {
            for part in mapping.split(';').filter(|p| !p.trim().is_empty()) {
                let Some((methods, action)) = part.split_once(':') else {
                    continue;
                };
                let methods: Vec<String> = methods
                    .split(',')
                    .map(|m| m.trim().to_ascii_uppercase())
                    .collect();
                let any = methods.iter().any(|m| m == "*");
                actions.push((
                    if any { Vec::new() } else { methods },
                    action.trim().to_owned(),
                ));
            }
        }
        if actions.is_empty() {
            self.need(
                Some(path),
                n,
                "The controller of this route has no method that could be found.",
            );
        }
        for (methods, action) in actions {
            let handlers = match self.method_value(&recv, &action) {
                Some(val) => self.controller_chain(val),
                None => vec![(Val::unknown(), action)],
            };
            self.register(router, Some(methods), path, handlers, Stated::default(), n);
        }
    }

    /// Routes written as `// @router /path [get]` above the actions.
    fn comment_routes(&mut self, router: &RouterVal, controller: &Val, n: &Nd) {
        let recv = Self::as_controller(controller);
        let Some(ty) = recv.ty.named().cloned() else {
            return;
        };
        let Some(pkg) = self.repo.pkg(&ty.pkg) else {
            self.need(None, n, "The source of this controller is not available.");
            return;
        };
        let mut actions: Vec<_> = pkg
            .methods
            .get(&ty.name)
            .map(|m| m.values().cloned().collect())
            .unwrap_or_default();
        actions.sort_by_key(|d: &Rc<super::FnDecl>| d.nd.i);
        for decl in actions {
            let Some(doc) = decl.nd.doc() else { continue };
            for line in doc.lines() {
                let Some(rest) = line.trim().strip_prefix("@router") else {
                    continue;
                };
                let rest = rest.trim();
                let (path, methods) = match rest.split_once('[') {
                    Some((path, methods)) => (
                        path.trim(),
                        methods
                            .trim_end_matches(']')
                            .split(',')
                            .map(|m| m.trim().to_ascii_uppercase())
                            .collect(),
                    ),
                    None => (rest, vec!["GET".to_owned()]),
                };
                let Some(action) = self.method_value(&recv, &decl.name) else {
                    continue;
                };
                let handlers = self.controller_chain(action);
                let path = Val::str(path).at(&decl.nd);
                let any = methods.iter().any(|m: &String| m == "*" || m == "ANY");
                let methods = if any { Vec::new() } else { methods };
                let stated = Stated {
                    comment: true,
                    ..Stated::default()
                };
                self.register(router, Some(methods), &path, handlers, stated, n);
            }
        }
    }

    /// `/controller/action` for every action, for any method.
    fn auto_routes(&mut self, router: &RouterVal, prefix: &str, controller: &Val, n: &Nd) {
        let recv = Self::as_controller(controller);
        let Some(ty) = recv.ty.named().cloned() else {
            return;
        };
        let Some(pkg) = self.repo.pkg(&ty.pkg) else {
            self.need(None, n, "The source of this controller is not available.");
            return;
        };
        let name = ty.name.trim_end_matches("Controller").to_lowercase();
        let mut actions: Vec<String> = pkg
            .methods
            .get(&ty.name)
            .map(|m| m.keys().cloned().collect())
            .unwrap_or_default();
        actions.retain(|a| a.starts_with(char::is_uppercase) && !HOOKS.contains(&a.as_str()));
        actions.sort();
        for action in actions {
            let Some(val) = self.method_value(&recv, &action) else {
                continue;
            };
            let base = format!(
                "{}/{name}/{}",
                prefix.trim_end_matches('/'),
                action.to_lowercase()
            );
            for path in [base.clone(), format!("{base}/*")] {
                let handlers = self.controller_chain(val.clone());
                let path = Val::str(path).at(n);
                self.register(
                    router,
                    Some(Vec::new()),
                    &path,
                    handlers,
                    Stated::default(),
                    n,
                );
            }
        }
    }
}
