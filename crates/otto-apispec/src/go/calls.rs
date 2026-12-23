//! Calls: which are known, which are followed and which are taken by their type.

use std::rc::Rc;

use super::ctx::tuple;
use super::eval::{component, Env, Interp, LIBRARY_STEPS, MAX_ITEMS, OWN_STEPS, SHORT_STEPS};
use super::stdlib;
use super::types::{named, Ty};
use super::value::{FnVal, Fw, Src, Val, K};
use super::GoRepo;
use crate::ast::Nd;

/// The next handler, as middleware of the `func(next) handler` kind gets it.
pub(crate) const NEXT: &str = "next handler";

pub(crate) fn next_handler() -> Val {
    Val::with(
        Ty::Unknown,
        K::Extern(Rc::new((NEXT.to_owned(), String::new()))),
    )
}

/// How often a function may tell nothing before it is not followed any more.
const IDLE_CALLS: u8 = 8;

/// Whether a value says no more than its type.
fn tells_nothing(val: &Val) -> bool {
    match &val.k {
        K::None | K::Nil | K::Extern(_) => true,
        K::Tuple(items) | K::OneOf(items) => items.iter().all(tells_nothing),
        _ => false,
    }
}

fn is_next(val: &Val) -> bool {
    matches!(&val.k, K::Extern(e) if e.0 == NEXT)
}

impl Interp<'_> {
    pub fn eval_call(&mut self, env: &mut Env, n: &Nd) -> Val {
        let Some(f) = n.field("function") else {
            return Val::unknown();
        };
        let nodes = n.field("arguments").map(|a| a.kids()).unwrap_or_default();
        if f.is("identifier") && env.get(f.text()).is_none() {
            if let Some(val) = self.builtin(env, f.text(), &nodes) {
                return val;
            }
        }
        if let Some(ty) = self.conversion(env, &f) {
            return match nodes.first() {
                Some(arg) => {
                    let val = self.eval(env, arg);
                    self.convert(val, ty)
                }
                None => Val::of(ty),
            };
        }
        if let Some((pkg, name, types)) = self.typed_getter(env, &f) {
            let args = self.args(env, &nodes);
            if let Some(val) = self.generic_getter(&pkg, &name, &types, &args) {
                return val;
            }
            if stdlib::is_framework(&pkg) {
                return self.package_call(env, &pkg, &name, args, &nodes, n);
            }
        }
        let (callee, targs) = match f.kind() {
            "type_instantiation_expression" => (f.field("type").unwrap_or(f.clone()), true),
            _ => (f.clone(), false),
        };
        if callee.is("selector_expression") && !targs {
            let (Some(operand), Some(field)) = (callee.field("operand"), callee.field("field"))
            else {
                return Val::unknown();
            };
            let name = field.text().to_owned();
            if let Some(pkg) = self.package_or_unknown(env, &operand) {
                let args = self.args(env, &nodes);
                self.followed = false;
                self.own_callee = false;
                let val = self.package_call(env, &pkg, &name, args, &nodes, n);
                self.forget_pointers(env, &nodes);
                return val;
            }
            let base = self.eval(env, &operand);
            let args = self.args(env, &nodes);
            self.followed = false;
            self.own_callee = false;
            let val = self.method_call(env, &operand, &base, &name, args, &nodes, n);
            self.forget_pointers(env, &nodes);
            return val;
        }
        let target = self.eval(env, &f);
        let args = self.args(env, &nodes);
        self.followed = false;
        self.own_callee = false;
        let val = self.apply(env, &target, args, n);
        self.forget_pointers(env, &nodes);
        val
    }

    /// `pkg.Name[T]` as the function of a call.
    fn typed_getter(&self, env: &Env, f: &Nd) -> Option<(String, String, Vec<Ty>)> {
        let (function, types) = match f.kind() {
            "type_instantiation_expression" => {
                let types = f.kids().into_iter().skip(1).collect();
                (f.field("type")?, types)
            }
            "index_expression" => (f.field("operand")?, vec![f.field("index")?]),
            _ => return None,
        };
        if !function.is("selector_expression") {
            return None;
        }
        let pkg = self.package_or_unknown(env, &function.field("operand")?)?;
        let types = types.iter().map(|t| self.repo.ty(t, &env.binds)).collect();
        Some((pkg, function.field_text("field"), types))
    }

    /// The package an operand names, also when the file does not import it.
    fn package_or_unknown(&self, env: &Env, operand: &Nd) -> Option<String> {
        if let Some(pkg) = self.package_name(env, operand) {
            return Some(pkg);
        }
        if !operand.is("identifier") || env.get(operand.text()).is_some() {
            return None;
        }
        let name = operand.text();
        let own = self.repo.pkg(&env.file.pkg)?;
        let known = own.values.contains_key(name)
            || own.funcs.contains_key(name)
            || own.types.contains_key(name);
        (!known).then(|| name.to_owned())
    }

    /// Arguments in order. A spread list becomes one tuple of its items.
    fn args(&mut self, env: &mut Env, nodes: &[Nd]) -> Vec<Val> {
        nodes
            .iter()
            .map(|a| {
                if !a.is("variadic_argument") {
                    return self.eval(env, a);
                }
                let Some(inner) = a.kids().into_iter().next() else {
                    return Val::unknown();
                };
                let list = self.eval(env, &inner);
                match &list.k {
                    K::List(items) => Val::with(list.ty.clone(), K::Tuple(Rc::clone(items))).at(a),
                    K::Nil => Val::with(list.ty, K::Tuple(Rc::new(Vec::new()))).at(a),
                    _ => Val::of(Ty::Tuple(Rc::new(Vec::new()))).at(a),
                }
            })
            .collect()
    }

    /// Whether a callee is a type, as in `Status("x")`.
    fn conversion(&self, env: &Env, f: &Nd) -> Option<Ty> {
        match f.kind() {
            "identifier" => {
                if env.get(f.text()).is_some() {
                    return None;
                }
                let ty = self.repo.ty(f, &env.binds);
                (!ty.is_unknown()).then_some(ty)
            }
            "selector_expression" => {
                let pkg = self.package_name(env, &f.field("operand")?)?;
                let name = f.field_text("field");
                if stdlib::is_http(&pkg) && name == "HandlerFunc" {
                    return Some(named(&pkg, &name));
                }
                let known = self
                    .repo
                    .pkg(&pkg)
                    .is_some_and(|p| p.types.contains_key(&name));
                known.then(|| named(&pkg, &name))
            }
            "parenthesized_expression" => {
                let inner = f.kids().into_iter().next()?;
                let is_type = matches!(
                    inner.kind(),
                    "pointer_type" | "function_type" | "slice_type" | "interface_type"
                );
                is_type.then(|| self.repo.ty(&inner, &env.binds))
            }
            "slice_type" | "map_type" | "array_type" | "pointer_type" | "function_type" => {
                Some(self.repo.ty(f, &env.binds))
            }
            _ => None,
        }
    }

    fn convert(&mut self, val: Val, ty: Ty) -> Val {
        match (&val.k, &ty) {
            // A handler or a constant keeps what is known of it.
            (K::Func(_) | K::Extern(_) | K::Router(_), _) => val,
            (K::Encoded(..), _) => val,
            (K::Int(_), t) if t.is_string() => Val::of(ty),
            _ => val.typed(ty),
        }
    }

    fn builtin(&mut self, env: &mut Env, name: &str, nodes: &[Nd]) -> Option<Val> {
        if self.repo.pkg(&env.file.pkg).is_some_and(|p| {
            p.funcs.contains_key(name) || p.values.contains_key(name) || p.types.contains_key(name)
        }) {
            return None;
        }
        Some(match name {
            "len" => {
                let val = self.eval(env, nodes.first()?);
                match &val.k {
                    K::List(items) => Val::int(items.len() as i64),
                    K::Map(entries) => Val::int(entries.len() as i64),
                    K::Str(s) => Val::int(s.len() as i64),
                    K::Nil => Val::int(0),
                    _ => Val::of(Ty::Basic("int")),
                }
            }
            "make" => {
                let ty = self.repo.ty(nodes.first()?, &env.binds);
                match self.repo.underlying(&ty) {
                    Ty::Map(..) => Val::with(ty, K::Map(Rc::new(Vec::new()))),
                    Ty::Slice(_) => {
                        // `make([]T, n)` has items, just not ones that are known.
                        let len = nodes.get(1).map(|l| self.eval(env, l));
                        if len.is_none_or(|l| l.as_int() == Some(0)) {
                            Val::with(ty, K::List(Rc::new(Vec::new())))
                        } else {
                            Val::of(ty)
                        }
                    }
                    _ if nodes[0].is("channel_type") => {
                        self.chans.push(Vec::new());
                        Val::with(Ty::Other, K::Chan(self.chans.len() - 1))
                    }
                    _ => Val::of(ty),
                }
            }
            "new" => {
                let ty = self.repo.ty(nodes.first()?, &env.binds);
                if let Some(router) = self.made_router(&ty) {
                    return Some(router);
                }
                let zero = self.zero(&ty);
                self.shared(zero.typed(Ty::Ptr(Rc::new(ty))))
            }
            "append" => self.append(env, nodes),
            "min" | "max" => self.eval(env, nodes.first()?).typed(Ty::Basic("int")),
            "panic" | "close" | "delete" | "print" | "println" | "clear" => {
                for arg in nodes {
                    self.eval(env, arg);
                }
                Val::unknown()
            }
            "recover" => Val::of(Ty::Any),
            _ => Val::of(stdlib::builtin_result(name)?),
        })
    }

    fn append(&mut self, env: &mut Env, nodes: &[Nd]) -> Val {
        let vals = self.args(env, nodes);
        let mut vals = vals.into_iter();
        let Some(base) = vals.next() else {
            return Val::unknown();
        };
        let base = match nodes.first() {
            Some(node) if self.starts_empty(env, node, &base) => Val { k: K::Nil, ..base },
            _ => base,
        };
        let mut added: Vec<Val> = Vec::new();
        let mut known = true;
        for val in vals {
            match (&val.k, &val.ty) {
                (K::Tuple(items), _) => added.extend(items.iter().cloned()),
                (_, Ty::Tuple(_)) => known = false,
                _ => added.push(val),
            }
        }
        let elem = self.repo.underlying(&base.ty).elem();
        let added: Vec<Val> = added.into_iter().map(|v| self.as_type(v, &elem)).collect();
        let longest = base
            .options()
            .iter()
            .map(|o| match &o.k {
                K::List(items) => items.len(),
                _ => 0,
            })
            .max()
            .unwrap_or(0);
        if longest + added.len() > MAX_ITEMS {
            self.reached("size of a list", nodes.first());
            return Val::of(base.ty);
        }
        let with = |items: &[Val]| {
            let mut all = items.to_vec();
            all.extend(added.iter().cloned());
            Val::with(base.ty.clone(), K::List(Rc::new(all)))
        };
        if !known {
            return Val::of(base.ty.clone());
        }
        let options = base.options();
        let mut out = Vec::new();
        for option in &options {
            out.push(match &option.k {
                K::List(items) => with(items),
                K::Nil => with(&[]),
                // Items were there before that are not known.
                _ => Val::of(base.ty.clone()),
            });
        }
        Val::one_of(out)
    }

    /// Whether a list is a package variable that nothing was added to yet:
    /// `var parts []Part`.
    fn starts_empty(&mut self, env: &Env, node: &Nd, val: &Val) -> bool {
        if self.rec.is_some() || !matches!(val.k, K::None) {
            return false;
        }
        let (pkg, name) = match node.kind() {
            "identifier" if env.get(node.text()).is_none() => {
                (env.file.pkg.clone(), node.text().to_owned())
            }
            "selector_expression" => {
                let owner = node.field("operand");
                let Some(pkg) = owner.and_then(|o| self.package_name(env, &o)) else {
                    return false;
                };
                (pkg, node.field_text("field"))
            }
            _ => return false,
        };
        let known = self.repo.pkg(&pkg);
        let decl = known.as_ref().and_then(|p| p.values.get(&name));
        decl.is_some_and(|d| !d.is_const && d.value.is_none())
    }

    /// A value whose address was passed on may have changed.
    fn forget_pointers(&mut self, env: &mut Env, nodes: &[Nd]) {
        for node in nodes {
            let address = node.is("unary_expression") && node.field_text("operator") == "&";
            let target = if address {
                node.field("operand")
            } else {
                Some(node.clone())
            };
            let Some(target) = target.filter(|t| t.is("identifier")) else {
                continue;
            };
            let Some(val) = env.get(target.text()).cloned() else {
                continue;
            };
            // `in := &Order{}` is a pointer already.
            let pointer = matches!(
                (&val.ty, &val.k),
                (_, K::Shared(_)) | (Ty::Ptr(_), K::Struct { .. })
            );
            if !address && !pointer {
                continue;
            }
            if let K::Shared(cell) = &val.k {
                // One that was followed has told what it changes.
                let inside = cell.borrow().clone();
                let library = address || !self.own_callee;
                if matches!(inside.k, K::Struct { .. }) && !self.followed && library {
                    self.write(cell, opened(&inside));
                }
                continue;
            }
            let k = match &val.k {
                K::Struct { .. } => opened(&val).k,
                K::Str(_) | K::Int(_) | K::Bool(_) | K::Nil | K::List(_) | K::Map(_) => K::None,
                _ => continue,
            };
            env.assign(target.text(), Val { k, ..val });
        }
    }

    fn package_call(
        &mut self,
        env: &mut Env,
        pkg: &str,
        name: &str,
        args: Vec<Val>,
        nodes: &[Nd],
        n: &Nd,
    ) -> Val {
        let plain: Vec<Val> = args.iter().map(Val::real).collect();
        if let Some(val) = self.known_call(pkg, name, &plain) {
            return val;
        }
        if let Some(val) = self.framework_call(env, pkg, name, &plain, nodes, n) {
            return val;
        }
        if !stdlib::is_framework(pkg) {
            if let Some(target) = self.member(pkg, name, n) {
                return self.apply(env, &target, args, n);
            }
        }
        self.unread_call(env, pkg, name, &plain, n)
    }

    /// A function whose source is not available.
    fn unread_call(&mut self, env: &mut Env, pkg: &str, name: &str, args: &[Val], n: &Nd) -> Val {
        let ty = stdlib::result_of(pkg, name);
        if !ty.is_unknown() {
            let mut val = Val::of(ty);
            // Text made from request data is still request data.
            if matches!(pkg, "strings" | "path") {
                val.src = args.iter().find_map(|a| a.src.clone());
            }
            return val;
        }
        if !stdlib::is_plain_standard(pkg) {
            self.note_unread(env, pkg, name, args, n);
        }
        let made = Rc::new((pkg.to_owned(), name.to_owned()));
        if !args.is_empty() {
            let key = Rc::as_ptr(&made) as usize;
            self.made.insert(key, (Rc::clone(&made), args.to_vec()));
        }
        Val::with(Ty::Unknown, K::Extern(made)).at(n)
    }

    /// The request or a router went to a function that cannot be read.
    fn note_unread(&mut self, env: &mut Env, pkg: &str, name: &str, args: &[Val], n: &Nd) {
        if args.iter().any(Val::is_ctx) {
            if let Some(rec) = &mut self.rec {
                let lower = format!("{pkg}.{name}").to_ascii_lowercase();
                if lower.contains("proxy") || lower.contains("forward") {
                    rec.forwards = true;
                } else {
                    rec.unresolved.push(format!("{pkg}.{name}"));
                }
            }
        }
        self.unread_registration(env, name, args, n);
    }

    #[allow(clippy::too_many_arguments)]
    fn method_call(
        &mut self,
        env: &mut Env,
        operand: &Nd,
        base: &Val,
        name: &str,
        args: Vec<Val>,
        nodes: &[Nd],
        n: &Nd,
    ) -> Val {
        if let K::OneOf(all) = &base.k {
            let known: Vec<Val> = all
                .iter()
                .filter(|v| !matches!(v.k, K::Nil))
                .cloned()
                .collect();
            if known.len() > 1 {
                let vals = known
                    .iter()
                    .map(|b| self.method_call(env, operand, b, name, args.clone(), nodes, n))
                    .collect();
                return Val::one_of(vals);
            }
            if let Some(only) = known.into_iter().next() {
                return self.method_call(env, operand, &only, name, args, nodes, n);
            }
        }
        if is_next(base) && matches!(name, "ServeHTTP" | "Serve" | "Next" | "ProcessFilter") {
            return self.next();
        }
        let shared = self.shared_receiver(env, operand, base, name);
        let whole = shared.as_ref().unwrap_or(base);
        let seen = whole.real();
        let base = &seen;
        let given = args;
        let args: Vec<Val> = given.iter().map(Val::real).collect();
        if let K::Router(_) = &base.k {
            if name == "ServeHTTP" && args.iter().any(Val::is_ctx) {
                return self.next();
            }
        }
        if let Some(val) = self.route_call(env, operand, base, name, &args, nodes, n) {
            return val;
        }
        if base.ty.is_named(stdlib::is_echo, &["DefaultBinder"]) {
            if let Some(val) = self.echo_bind(name, &args) {
                return val;
            }
        }
        if let Some(val) = super::iris_mvc::problem_call(base, name, &args) {
            return val;
        }
        let context = match base.k {
            K::Ctx(fw) => Some(fw),
            _ => stdlib::ctx_type(&base.ty),
        };
        if let Some(fw) = context {
            // A service may add methods to its own context or controller type.
            let own = self.own_method(&base.ty, name);
            if !own {
                return self.ctx_call(fw, name, &args);
            }
        }
        if let K::Struct { fields, .. } = &base.k {
            if !self.own_method(&base.ty, name) {
                if let Some((_, inner)) = fields.iter().find(|(_, v)| v.is_ctx()) {
                    let inner = inner.clone();
                    return self.method_call(env, operand, &inner, name, args, nodes, n);
                }
            }
        }
        if let Some(val) = self.part_call(base, name, &args) {
            return val;
        }
        if let Some(val) = self.codec_call(base, name, &args) {
            return val;
        }
        if name == "ServeHTTP" && stdlib::is_file_server(base) {
            return self.send_file(Some(&Val::int(200)), None);
        }
        // A handler value: `h.ServeHTTP(w, r)`.
        if name == "ServeHTTP" && matches!(base.k, K::Func(_)) {
            return self.apply(env, base, given, n);
        }
        if let K::Extern(owner) = &base.k {
            let (pkg, first) = (owner.0.clone(), owner.1.clone());
            // What it was made with still counts.
            let options = self.made.get(&(Rc::as_ptr(owner) as usize));
            let options = options.map(|(_, a)| a.clone());
            self.note_unread(env, &pkg, name, &args, n);
            let made = Rc::new((pkg, format!("{first}.{name}")));
            if let Some(options) = options {
                let key = Rc::as_ptr(&made) as usize;
                self.made.insert(key, (Rc::clone(&made), options));
            }
            return Val::with(Ty::Unknown, K::Extern(made)).at(n);
        }
        // `echo.NewHTTPError(...).SetInternal(err)` is still that error.
        if base.known_field("Code").is_some()
            && matches!(name, "SetInternal" | "WithInternal" | "Wrap")
        {
            return base.clone();
        }
        // A function kept in a field, before a method of the same name.
        let stored = self.field(whole, name);
        if stored.func().is_none() && !matches!(stored.k, K::OneOf(_)) {
            let known = stdlib::method_result(&base.ty, name);
            if !known.is_unknown() {
                let mut val = Val::of(known);
                val.src.clone_from(&base.src);
                return val;
            }
            if base.src.is_some() && base.ty.is_string() {
                return base.clone();
            }
            if args.iter().any(Val::is_ctx) && !matches!(stored.ty, Ty::Func(..)) {
                let what = operand.text().to_owned();
                self.note_unread(env, &what, name, &args, n);
            }
        }
        // A method of the service is no route of a library.
        if stored
            .func()
            .is_some_and(|f| !f.node.f.external && f.node.field("body").is_some())
        {
            self.log.seen.insert(n.id());
        }
        let val = self.apply(env, &stored, given, n);
        // The method may have changed the value it was called on.
        if let Some(after) = self.last_recv.take() {
            let settled = matches!(after.k, K::Struct { .. });
            if settled
                && !after.same(base)
                && matches!(operand.kind(), "identifier" | "selector_expression")
            {
                self.store(env, operand, after);
            }
        }
        val
    }

    /// The receiver of a method of this repository that takes a pointer, as a
    /// struct all names for it share.
    fn shared_receiver(
        &mut self,
        env: &mut Env,
        operand: &Nd,
        base: &Val,
        name: &str,
    ) -> Option<Val> {
        if self.rec.is_some() || !matches!(base.k, K::Struct { .. } | K::None) {
            return None;
        }
        if !matches!(operand.kind(), "identifier" | "selector_expression") {
            return None;
        }
        let Some(super::types::Method::Decl(decl, _)) = self.repo.method(&base.ty, name) else {
            return None;
        };
        let param = decl.nd.field("receiver")?.kids().into_iter().next()?;
        if stdlib::is_framework(&decl.nd.f.pkg) || !param.field("type")?.is("pointer_type") {
            return None;
        }
        let shared = self.shared(base.clone());
        if !matches!(shared.k, K::Shared(_)) {
            return None;
        }
        self.store(env, operand, shared.clone());
        Some(shared)
    }

    /// `new(restful.WebService)`, `&http.ServeMux{}` and the like.
    pub fn made_router(&mut self, ty: &Ty) -> Option<Val> {
        if self.rec.is_some() || matches!(ty, Ty::Ptr(_)) {
            return None;
        }
        let framework = stdlib::router_type(ty)?;
        let router = self.log.new_router(framework);
        Some(super::routes::router_val(router).typed(ty.clone()))
    }

    /// Whether a type has a method of this name outside the frameworks.
    pub(super) fn own_method(&self, ty: &Ty, name: &str) -> bool {
        matches!(
            self.repo.method(ty, name),
            Some(super::types::Method::Decl(decl, _)) if !stdlib::is_framework(&decl.nd.f.pkg)
        )
    }

    /// Call a function value.
    pub fn apply(&mut self, env: &mut Env, target: &Val, args: Vec<Val>, n: &Nd) -> Val {
        self.last_recv = None;
        if is_next(target) {
            return self.next();
        }
        match &target.k {
            K::OneOf(all) => {
                let vals = all
                    .iter()
                    .filter(|v| !matches!(v.k, K::Nil))
                    .map(|v| self.apply(env, v, args.clone(), n))
                    .collect();
                Val::one_of(vals)
            }
            K::Func(f) => {
                self.own_callee = !f.node.f.external && f.node.field("body").is_some();
                let types: Vec<Ty> = args.iter().map(|a| a.ty.clone()).collect();
                let mut binds = f.binds.as_ref().clone();
                binds.extend(self.repo.infer(&f.node, &types, &f.targs).iter().cloned());
                let result = self.repo.result_type(&f.node, &Rc::new(binds));
                // A closure that adds routes, or what describes a route.
                let closure = f.node.is("func_literal") && self.registers(&f.node.clone());
                let described = result.base().named().map(|t| &t.pkg);
                let described = described.is_some_and(|pkg| stdlib::is_framework(pkg));
                let adds = self.rec.is_none() && (closure || described);
                if adds || self.follows(f, &args, &result) {
                    let share = if f.node.f.external {
                        Some(LIBRARY_STEPS)
                    } else {
                        // In a handler every function of the service counts.
                        let finding = self.rec.is_none();
                        (finding && !self.log.leads.contains(&f.node.id())).then_some(OWN_STEPS)
                    };
                    let share = share.filter(|_| !adds && !self.concerns_http(f, &args, &result));
                    if let Some(share) = share {
                        return self.call_aside(f, args, n, result, share);
                    }
                    let id = f.node.id();
                    let own = !f.node.f.external && self.rec.is_none();
                    if !own || adds || self.log.leads.contains(&id) {
                        return self.call_fn(f, args, Some(n));
                    }
                    if self.is_idle(id) {
                        return Val::of(result);
                    }
                    let before = (self.log.regs.len(), self.writes);
                    let val = self.call_fn(f, args, Some(n));
                    self.note_idle(&f.node, before, &val);
                    return val;
                }
                if f.node.field("body").is_none() {
                    if self.every_implementation(f, &args, n) {
                        return Val::of(result);
                    }
                    let name = f.name.clone();
                    let owner = f.node.f.pkg.clone();
                    self.note_unread(env, &owner, &name, &args, n);
                }
                let many = matches!(result, Ty::Tuple(_));
                if many || result.is_int() {
                    let whole = Val::with(result, K::Ret(Rc::clone(f), 0));
                    return if many { whole } else { component(&whole, 0) };
                }
                Val::of(result)
            }
            K::Bound(method) => {
                let plain: Vec<Val> = args.iter().map(Val::real).collect();
                let nodes = n.field("arguments").map(|a| a.kids()).unwrap_or_default();
                let (router, name) = (&method.0, &method.1);
                let val = self.route_call(env, n, router, name, &plain, &nodes, n);
                val.unwrap_or_else(Val::unknown)
            }
            K::Extern(e) => {
                let (pkg, name) = (e.0.clone(), e.1.clone());
                self.note_unread(env, &pkg, &name, &args, n);
                Val::with(Ty::Unknown, target.k.clone())
            }
            _ => {
                if args.iter().any(Val::is_ctx) {
                    let text = n.field_text("function");
                    self.note_unread(env, "", &text, &args, n);
                }
                match self.repo.underlying(&target.ty) {
                    Ty::Func(sig, binds) => Val::of(self.repo.result_type(&sig, &binds)),
                    _ => Val::unknown(),
                }
            }
        }
    }

    /// A router given to an interface goes to every type that can be behind it,
    /// as when modules are put together by a library.
    fn every_implementation(&mut self, sig: &Rc<FnVal>, args: &[Val], n: &Nd) -> bool {
        if self.rec.is_some() || !args.iter().any(super::exec::holds_router) {
            return false;
        }
        let all = self.repo.implementations(&sig.node);
        for decl in &all {
            // One that has got its router elsewhere is not added again.
            let Some((_, ty)) = &decl.recv else { continue };
            if self.log.visited.contains(&decl.nd.id()) {
                continue;
            }
            let recv = Val::of(Ty::Ptr(Rc::new(named(&decl.nd.f.pkg, ty))));
            let recv = self.shared(recv);
            let f = FnVal {
                node: decl.nd.clone(),
                name: decl.name.clone(),
                recv: Some(recv),
                targs: Vec::new(),
                binds: super::types::no_binds(),
                captured: Rc::new(std::collections::HashMap::new()),
            };
            self.call_fn(&Rc::new(f), args.to_vec(), Some(n));
        }
        !all.is_empty()
    }

    /// Whether a call is worth reading instead of trusting its declared result.
    fn follows(&mut self, f: &Rc<FnVal>, args: &[Val], result: &Ty) -> bool {
        if f.node.field("body").is_none() {
            return false;
        }
        if self.rec.is_none() && !f.node.f.external {
            let shared = |v: &Val| matches!(v.k, K::Shared(_));
            let given = args.iter().chain(f.recv.as_ref()).any(shared);
            if self.starting || (given && self.changes_given(&f.node)) {
                return true;
            }
        }
        let telling = |v: &Val| {
            v.src.is_some()
                || matches!(
                    v.k,
                    K::Ctx(_)
                        | K::Router(_)
                        | K::Bound(_)
                        | K::Part(..)
                        | K::Encoded(..)
                        | K::Func(_)
                        | K::Reg(_)
                )
                || matches!(&v.k, K::Extern(e) if e.0 == NEXT)
                || (self.rec.is_none() && stdlib::router_type(&v.ty).is_some())
                || stdlib::ctx_type(&v.ty).is_some()
        };
        let any = |v: &Val| match &v.k {
            K::Tuple(items) | K::OneOf(items) => items.iter().any(telling),
            _ => telling(v),
        };
        if args.iter().any(any) {
            return true;
        }
        if let Some(recv) = &f.recv {
            if matches!(recv.k, K::Struct { .. } | K::Shared(_)) && f.node.field("result").is_none()
            {
                return true;
            }
            if self.rec.is_some() && stdlib::ctx_type(&recv.ty).is_some() {
                return true;
            }
        }
        if self.rec.is_none() && self.log.leads.contains(&f.node.id()) {
            return true;
        }
        f.node.field("result").is_some() && self.is_loose(result, 0)
    }

    /// Whether a function changes its receiver or what a parameter points to.
    fn changes_given(&mut self, node: &Nd) -> bool {
        if let Some(known) = self.changing.get(&node.id()) {
            return *known;
        }
        let mut names: Vec<String> = GoRepo::params(node)
            .into_iter()
            .filter(|(_, ty, _)| ty.as_ref().is_some_and(|t| t.is("pointer_type")))
            .map(|(name, ..)| name)
            .collect();
        if let Some(param) = node
            .field("receiver")
            .and_then(|r| r.kids().into_iter().next())
        {
            if param.field("type").is_some_and(|t| t.is("pointer_type")) {
                names.push(param.field_text("name"));
            }
        }
        let changes = |target: Nd| {
            let mut at = target;
            while let Some(inner) = at.field("operand") {
                at = inner;
                if at.is("identifier") {
                    return names.iter().any(|n| n == at.text());
                }
            }
            false
        };
        let found = !names.is_empty()
            && node.all("assignment_statement").iter().any(|a| {
                let left = a.field("left").map(|l| l.kids()).unwrap_or_default();
                left.into_iter().any(changes)
            });
        self.changing.insert(node.id(), found);
        found
    }

    /// Whether a function can have to do with routes or answers: it gets or
    /// gives a router, a request or a function that registers something, or it
    /// is part of a library that works with them.
    fn concerns_http(&mut self, f: &Rc<FnVal>, args: &[Val], result: &Ty) -> bool {
        let is_web = |ty: &Ty| {
            stdlib::router_type(ty).is_some()
                || stdlib::ctx_type(ty).is_some()
                || stdlib::is_handler_type(ty)
        };
        let holds = |v: &Val| {
            matches!(
                v.k,
                K::Ctx(_) | K::Router(_) | K::Part(..) | K::Encoded(..) | K::Reg(_)
            ) || matches!(&v.k, K::Extern(e) if e.0 == NEXT)
                || is_web(&v.ty)
        };
        let real: Vec<Val> = args.iter().chain(f.recv.as_ref()).map(Val::real).collect();
        for one in args.iter().flat_map(Val::options) {
            if let Some(given) = one.func() {
                if !given.node.f.external && self.registers(&given.node.clone()) {
                    return true;
                }
            }
        }
        let given = real.iter().any(|v| match &v.k {
            K::Tuple(items) | K::OneOf(items) | K::List(items) => items.iter().any(holds),
            K::Struct { fields, .. } => is_web(&v.ty) || fields.iter().any(|(_, v)| holds(v)),
            _ => holds(v),
        });
        let gives = match result {
            Ty::Tuple(types) => types.iter().any(is_web),
            ty => is_web(ty),
        };
        if given || gives {
            return true;
        }
        if f.node.f.external {
            return self.imports_framework(&f.node.f.pkg);
        }
        // A list of routes to register.
        self.holds_functions(result, 0)
    }

    fn holds_functions(&self, ty: &Ty, depth: u8) -> bool {
        match ty {
            _ if depth > 3 => false,
            Ty::Func(..) => true,
            Ty::Ptr(inner) | Ty::Slice(inner) | Ty::Map(_, inner) => {
                self.holds_functions(inner, depth)
            }
            Ty::Tuple(types) => types.iter().any(|t| self.holds_functions(t, depth)),
            Ty::Struct(body, binds) => {
                let fields = self.repo.struct_fields(body, binds);
                let mut types = fields.iter().map(|(f, _)| &f.ty);
                types.any(|t| self.holds_functions(t, depth + 1))
            }
            _ if stdlib::is_handler_type(ty) || stdlib::router_type(ty).is_some() => true,
            Ty::Named(n) if n.pkg != "time" && n.pkg != "context" => {
                match self.repo.underlying(ty) {
                    Ty::Named(_) => false,
                    under => self.holds_functions(&under, depth + 1),
                }
            }
            _ => false,
        }
    }

    fn imports_framework(&mut self, name: &str) -> bool {
        if let Some(known) = self.web_packages.get(name) {
            return *known;
        }
        let found = self.repo.pkg(name).is_some_and(|pkg| {
            pkg.files.iter().any(|file| {
                // Imports stand before the first declaration.
                let lines = file.src.lines().map(str::trim);
                lines
                    .take_while(|l| !l.starts_with("func ") && !l.starts_with("type "))
                    .filter_map(|l| l.split('"').nth(1))
                    .any(stdlib::is_framework)
            })
        });
        self.web_packages.insert(name.to_owned(), found);
        found
    }

    /// Whether a function has told nothing several times in a row, as one for
    /// the log or for tracing does however often it is called.
    fn is_idle(&self, id: (usize, u32)) -> bool {
        self.rec.is_none() && self.idle.get(&id).is_some_and(|told| *told >= IDLE_CALLS)
    }

    /// Note whether a call told something. `before` is what was found and
    /// changed until then.
    fn note_idle(&mut self, node: &Nd, before: (usize, u64), val: &Val) {
        if self.rec.is_some() {
            return;
        }
        let same = before == (self.log.regs.len(), self.writes);
        let idle = same && tells_nothing(val) && !self.changes_given(node);
        let told = self.idle.entry(node.id()).or_default();
        *told = if idle { *told + 1 } else { 0 };
    }

    /// Follow a function that only matters for the value it returns. It gets a
    /// share of the steps: readers of settings, caches and loggers go through
    /// far more code than their result is worth.
    pub(super) fn call_aside(
        &mut self,
        f: &Rc<FnVal>,
        args: Vec<Val>,
        n: &Nd,
        result: Ty,
        share: u32,
    ) -> Val {
        let id = f.node.id();
        if self.costly.contains(&id) || self.is_idle(id) {
            return Val::of(result);
        }
        let writes = self.writes;
        // Inside such a function another one gets part of what is left.
        let purse = self.purse;
        // Short ones, as those that put a path together, are always read.
        let share = share.min(purse.max(SHORT_STEPS));
        let given = self.steps.min(share);
        let rest = self.steps - given;
        let cut = self.cut.take();
        let before = std::mem::take(&mut self.entered);
        let regs = self.log.regs.len();
        self.steps = given;
        let val = self.call_fn(f, args, Some(n));
        let ended = self.steps == 0 && given == share;
        self.purse = purse.saturating_sub(given.saturating_sub(self.steps));
        self.steps += rest;
        let entered = std::mem::replace(&mut self.entered, before);
        // Routes that were found on the way mean that there may be more.
        if !ended || self.log.regs.len() > regs {
            self.note_idle(&f.node, (regs, writes), &val);
            self.cut = cut.or(self.cut.take());
            self.entered.extend(entered);
            return val;
        }
        self.cut = cut;
        // What was read only in part is still to be read on its own.
        for id in entered {
            self.log.visited.remove(&id);
        }
        self.costly.insert(id);
        Val::of(result)
    }

    /// Whether a type leaves open what a value holds.
    fn is_loose(&self, ty: &Ty, depth: u8) -> bool {
        if depth > 3 {
            return false;
        }
        match ty {
            Ty::Unknown | Ty::Any | Ty::Func(..) => true,
            Ty::Basic("string") => self.rec.is_none(),
            Ty::Basic(_) | Ty::Other => false,
            Ty::Ptr(inner) | Ty::Slice(inner) => self.is_loose(inner, depth),
            Ty::Map(_, value) => self.is_loose(value, depth),
            Ty::Tuple(types) => types.iter().any(|t| self.is_loose(t, depth)),
            Ty::Iface(..) => true,
            Ty::Struct(body, binds) => self
                .repo
                .struct_fields(body, binds)
                .iter()
                .any(|(f, _)| self.is_loose(&f.ty, depth + 1)),
            Ty::Named(n) => {
                if stdlib::is_handler_type(ty) || stdlib::router_type(ty).is_some() {
                    return true;
                }
                if n.pkg == "time" || n.pkg == "context" {
                    return false;
                }
                match self.repo.underlying(ty) {
                    Ty::Named(_) => false,
                    // Lists of settings, as route tables are, are read in full.
                    Ty::Struct(..) if self.rec.is_none() && depth == 0 => true,
                    under => self.is_loose(&under, depth + 1),
                }
            }
        }
    }

    /// Standard library calls whose result can be worked out.
    fn known_call(&mut self, pkg: &str, name: &str, args: &[Val]) -> Option<Val> {
        let blank = Val::unknown();
        let first = args.first().unwrap_or(&blank);
        let second = args.get(1).unwrap_or(&blank);
        let error = || Val::of(Ty::Basic("error"));
        let is_json = is_codec(pkg, "json");
        let is_xml = is_codec(pkg, "xml");
        match (pkg, name) {
            ("fmt", "Sprintf") => return Some(sprintf(args)),
            ("fmt", "Fprint" | "Fprintf" | "Fprintln") | ("io", "WriteString" | "Copy") => {
                if matches!(
                    first.k,
                    K::Ctx(Fw::Writer | Fw::RestResponse | Fw::Fiber | Fw::Hertz | Fw::Iris)
                ) {
                    if name == "Copy" {
                        self.reply(None, None, super::ctx::ReplyBody::Unknown);
                    } else {
                        let text = Val::of(Ty::Basic("string"));
                        self.http_call(Fw::Writer, "Write", &[text]);
                    }
                    return Some(tuple(vec![Val::of(Ty::Basic("int")), error()]));
                }
                return None;
            }
            ("errors", "As") => {
                let wanted = second.ty.base().clone();
                let known = match (&first.k, first.ty.named(), wanted.named()) {
                    (K::Struct { .. }, Some(a), Some(b)) => Some(a.name == b.name),
                    (K::None | K::Struct { .. }, _, Some(b)) if b.name == "Error" => {
                        first.ty.is_error().then_some(false)
                    }
                    _ => None,
                };
                return Some(known.map_or_else(|| Val::of(Ty::Basic("bool")), Val::bool));
            }
            ("strconv", "Atoi" | "ParseInt" | "ParseUint") => {
                self.refine(first, Ty::Basic("int"), None);
                return Some(self.converted(first, Ty::Basic("int")));
            }
            ("strconv", "ParseFloat") => {
                self.refine(first, Ty::Basic("float64"), None);
                return Some(self.converted(first, Ty::Basic("float64")));
            }
            ("strconv", "ParseBool") => {
                self.refine(first, Ty::Basic("bool"), None);
                return Some(self.converted(first, Ty::Basic("bool")));
            }
            ("strconv", "Itoa" | "FormatInt") => {
                if let Some(i) = first.as_int() {
                    return Some(Val::str(i.to_string()));
                }
            }
            ("time", "Parse" | "ParseInLocation") => {
                let format = match first.as_str() {
                    Some("2006-01-02") => Some("date"),
                    _ => None,
                };
                self.refine(second, named("time", "Time"), format);
            }
            ("io" | "io/ioutil", "ReadAll") if first.src == Some(Src::Body) => {
                let body = Val::from_request(Ty::Slice(Rc::new(Ty::Basic("byte"))), Src::Body);
                return Some(tuple(vec![body, error()]));
            }
            (
                "bytes" | "bufio" | "strings" | "io",
                "NewReader" | "NewBuffer" | "NopCloser" | "LimitReader",
            ) => {
                return Some(Val {
                    ty: Ty::Unknown,
                    k: K::None,
                    at: None,
                    src: first.src.clone(),
                });
            }
            ("maps" | "slices" | "sort", _) => {
                if let Some(val) = collection_call(pkg, name, first) {
                    return Some(val);
                }
            }
            ("strings", _) => {
                if let Some(val) = strings_call(name, args) {
                    return Some(val);
                }
            }
            ("path" | "net/url", "Join" | "JoinPath") => {
                let parts: Option<Vec<&str>> = args.iter().map(Val::as_str).collect();
                if let Some(parts) = parts {
                    let mut out = String::new();
                    for part in parts.iter().filter(|p| !p.is_empty()) {
                        if !out.is_empty() && !out.ends_with('/') && !part.starts_with('/') {
                            out.push('/');
                        }
                        if out.ends_with('/') {
                            out.push_str(part.trim_start_matches('/'));
                        } else {
                            out.push_str(part);
                        }
                    }
                    let at = args.iter().rev().find_map(|a| a.at.clone());
                    return Some(Val {
                        at,
                        ..Val::str(out)
                    });
                }
            }
            _ => {}
        }
        if pkg.ends_with("google/uuid") && matches!(name, "Parse" | "MustParse") {
            self.refine(first, named("github.com/google/uuid", "UUID"), None);
        }
        if is_json || is_xml {
            let mime: &'static str = if is_json {
                "application/json"
            } else {
                "application/xml"
            };
            match name {
                "Marshal" | "MarshalIndent" | "MarshalString" => {
                    let bytes = Val::with(
                        Ty::Slice(Rc::new(Ty::Basic("byte"))),
                        K::Encoded(Rc::new(first.clone()), mime),
                    );
                    return Some(tuple(vec![bytes, error()]));
                }
                "Unmarshal" | "UnmarshalString" => {
                    if first.src == Some(Src::Body) {
                        self.decode_body(mime, second);
                    }
                    return Some(error());
                }
                "NewDecoder" => {
                    return Some(Val {
                        ty: named(pkg, "Decoder"),
                        k: K::Extern(Rc::new((mime.to_owned(), "Decoder".to_owned()))),
                        at: None,
                        src: first.src.clone(),
                    });
                }
                "NewEncoder" => {
                    let k = if matches!(first.k, K::Ctx(_) | K::Part(..)) {
                        K::Encoded(Rc::new(first.clone()), mime)
                    } else {
                        K::None
                    };
                    return Some(Val::with(named(pkg, "Encoder"), k));
                }
                _ => {}
            }
        }
        None
    }

    fn converted(&self, from: &Val, ty: Ty) -> Val {
        let mut val = Val::of(ty);
        val.src.clone_from(&from.src);
        tuple(vec![val, Val::of(Ty::Basic("error"))])
    }

    /// `decoder.Decode(&v)` and `encoder.Encode(v)`.
    fn codec_call(&mut self, base: &Val, name: &str, args: &[Val]) -> Option<Val> {
        let kind = base.ty.named().map(|n| n.name.clone())?;
        let first = args.first().cloned().unwrap_or_else(Val::unknown);
        match (kind.as_str(), name) {
            ("Decoder", "Decode") => {
                if base.src == Some(Src::Body) {
                    let xml = matches!(&base.k, K::Extern(e) if e.0.ends_with("xml"));
                    let mime = if xml {
                        "application/xml"
                    } else {
                        "application/json"
                    };
                    self.decode_body(mime, &first);
                }
                Some(Val::of(Ty::Basic("error")))
            }
            ("Decoder", _) => Some(Val::unknown()),
            ("Encoder", "Encode") => {
                if let K::Encoded(_, form) = &base.k {
                    self.send_encoded(None, first, form);
                }
                Some(Val::of(Ty::Basic("error")))
            }
            ("Encoder", _) => Some(Val::unknown()),
            _ => None,
        }
    }
}

/// Whether a package encodes and decodes `format` with the usual names.
fn is_codec(pkg: &str, format: &str) -> bool {
    let last = pkg.rsplit('/').next().unwrap_or(pkg);
    last == format
        || (format == "json"
            && (last.contains("json")
                || last == "sonic"
                || last == "jsoniter"
                || last == "easyjson"))
}

fn sprintf(args: &[Val]) -> Val {
    let text = Ty::Basic("string");
    let src = args.iter().skip(1).find_map(|a| a.src.clone());
    let unknown = || {
        let mut val = Val::of(text.clone());
        val.src.clone_from(&src);
        val
    };
    let Some(format) = args.first().and_then(Val::as_str) else {
        return unknown();
    };
    let mut out = String::new();
    let mut rest = args.iter().skip(1);
    let mut chars = format.chars().peekable();
    let mut at = args.first().and_then(|a| a.at.clone());
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        let Some(verb) = chars.next() else { break };
        if verb == '%' {
            out.push('%');
            continue;
        }
        let Some(arg) = rest.next() else {
            return unknown();
        };
        match (&arg.k, verb) {
            (K::Str(s), 's' | 'v') => {
                out.push_str(s);
                if format.trim_matches(['%', 's', 'v', '/']).is_empty() {
                    at = arg.at.clone().or(at);
                }
            }
            (K::Int(i), 'd' | 'v') => out.push_str(&i.to_string()),
            _ => return unknown(),
        }
    }
    Val {
        at,
        ..Val::str(out)
    }
}

/// Lists and maps turned into each other, as sorted keys are.
fn collection_call(pkg: &str, name: &str, first: &Val) -> Option<Val> {
    let sequence = || named("iter", "Seq");
    let items: Vec<Val> = match (&first.k, pkg, name) {
        (K::Map(entries), "maps", "Keys") => entries.iter().map(|(k, _)| k.clone()).collect(),
        (K::Map(entries), "maps", "Values") => entries.iter().map(|(_, v)| v.clone()).collect(),
        (K::List(items), "slices", "Values" | "Sorted" | "Collect" | "Clone") => {
            items.as_ref().clone()
        }
        _ => return None,
    };
    let ty = match (name, items.first()) {
        ("Keys" | "Values", _) => sequence(),
        ("Clone", _) => first.ty.clone(),
        (_, item) => Ty::Slice(Rc::new(item.map_or(Ty::Unknown, |i| i.ty.clone()))),
    };
    Some(Val::with(ty, K::List(Rc::new(items))))
}

fn strings_call(name: &str, args: &[Val]) -> Option<Val> {
    let first = args.first()?;
    if name == "Join" {
        let K::List(items) = &first.k else {
            return None;
        };
        let parts: Option<Vec<&str>> = items.iter().map(Val::as_str).collect();
        let text = parts?.join(args.get(1)?.as_str()?);
        return Some(Val {
            at: first.at.clone(),
            ..Val::str(text)
        });
    }
    let text = first.as_str()?;
    let second = args.get(1).and_then(Val::as_str);
    let out = match name {
        "ToLower" => text.to_lowercase(),
        "ToUpper" => text.to_uppercase(),
        "TrimSpace" => text.trim().to_owned(),
        "Repeat" => text.repeat(usize::try_from(args.get(1)?.as_int()?.min(20)).ok()?),
        "Replace" if args.get(3).and_then(Val::as_int) == Some(-1) => {
            text.replace(second?, args.get(2)?.as_str()?)
        }
        "Title" => {
            let mut out = String::new();
            for c in text.chars() {
                let starts = out.chars().last().is_none_or(char::is_whitespace);
                match starts {
                    true => out.extend(c.to_uppercase()),
                    false => out.push(c),
                }
            }
            out
        }
        "TrimSuffix" => text.strip_suffix(second?).unwrap_or(text).to_owned(),
        "TrimPrefix" => text.strip_prefix(second?).unwrap_or(text).to_owned(),
        "TrimRight" => text
            .trim_end_matches(|c| second.unwrap_or("").contains(c))
            .to_owned(),
        "TrimLeft" => text
            .trim_start_matches(|c| second.unwrap_or("").contains(c))
            .to_owned(),
        "Trim" => text
            .trim_matches(|c| second.unwrap_or("").contains(c))
            .to_owned(),
        "ReplaceAll" => text.replace(second?, args.get(2)?.as_str()?),
        "Split" | "Fields" | "SplitSeq" | "FieldsSeq" => {
            let parts: Vec<&str> = if name.starts_with("Fields") {
                text.split_whitespace().collect()
            } else {
                text.split(second?).collect()
            };
            let item = |p: &str| Val {
                at: first.at.clone(),
                ..Val::str(p)
            };
            let items = parts.into_iter().map(item).collect();
            let ty = if name.ends_with("Seq") {
                named("iter", "Seq")
            } else {
                Ty::Slice(Rc::new(Ty::Basic("string")))
            };
            return Some(Val::with(ty, K::List(Rc::new(items))));
        }
        "HasPrefix" => return Some(Val::bool(text.starts_with(second?))),
        "HasSuffix" => return Some(Val::bool(text.ends_with(second?))),
        "Contains" => return Some(Val::bool(text.contains(second?))),
        _ => return None,
    };
    Some(Val {
        at: first.at.clone(),
        ..Val::str(out)
    })
}

/// A struct that a decoder or a library may have filled: what is not known is
/// open, and a switch may be on or off. Texts and numbers stay as defaults.
fn opened(val: &Val) -> Val {
    let k = match &val.k {
        K::Struct { fields, .. } => {
            let fields = fields.iter().map(|(name, val)| (name.clone(), opened(val)));
            K::Struct {
                fields: Rc::new(fields.collect()),
                complete: false,
            }
        }
        K::Bool(_) | K::Nil => K::None,
        K::List(items) if items.is_empty() => K::None,
        K::Map(items) if items.is_empty() => K::None,
        known => known.clone(),
    };
    Val { k, ..val.clone() }
}
