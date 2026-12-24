//! Evaluates Go expressions as far as the source tells.
//!
//! The same evaluator finds routes and reads handlers. It never runs anything:
//! a value that depends on run time stays a type, and code after a condition it
//! cannot decide is read both ways.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::ctx::Rec;
use super::routes::{is_register_name, RouteLog};
use super::stdlib;
use super::types::{named, no_binds, Binds, Method, Ty};
use super::value::{FnVal, Val, K};
use super::{GoRepo, ValueDecl};
use crate::ast::{self, Nd, SrcFile};

/// Evaluated nodes allowed per entry function or handler.
pub(crate) const STEP_BUDGET: u32 = 400_000;
/// Evaluated nodes that every route adds to that.
const ROUTE_STEPS: u32 = 10_000;
/// Evaluated nodes for all functions that seemed to lead to routes and did not.
const DRY_BUDGET: u32 = 4_000_000;
/// Evaluated nodes for each of them when that is used up.
const DRY_STEPS: u32 = 5_000;
/// Evaluated nodes allowed for one whole reading.
const TOTAL_BUDGET: u64 = 200_000_000;
/// Deepest nesting of expressions, functions called on the way included.
pub(super) const MAX_NESTED: u32 = 1_500;
/// Longest text that is kept as a known value; no path comes near it.
const MAX_TEXT: usize = 64 * 1024;
/// Steps for a library function that is only followed for its result.
pub(crate) const LIBRARY_STEPS: u32 = 4_000;
/// The same for all such calls of an entry together.
const PURSE: u32 = 120_000;
/// Steps for such a call when that is used up.
pub(super) const SHORT_STEPS: u32 = 2_000;
/// Steps for a function of the service that surely registers nothing, while
/// finding routes.
pub(crate) const OWN_STEPS: u32 = 20_000;
/// Most items of a list or map that is built up step by step.
pub(crate) const MAX_ITEMS: usize = 5_000;

/// Variables in scope, the most recent last.
#[derive(Clone)]
pub(crate) struct Env {
    pub vars: Vec<(String, Val)>,
    pub binds: Binds,
    pub file: Rc<SrcFile>,
}

impl Env {
    pub fn new(file: &Rc<SrcFile>, binds: Binds) -> Self {
        Self {
            vars: Vec::new(),
            binds,
            file: Rc::clone(file),
        }
    }

    pub fn get(&self, name: &str) -> Option<&Val> {
        self.vars
            .iter()
            .rev()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v)
    }

    pub fn declare(&mut self, name: &str, val: Val) {
        if name != "_" && !name.is_empty() {
            self.vars.push((name.to_owned(), val));
        }
    }

    /// Replace the innermost variable of this name.
    pub fn assign(&mut self, name: &str, val: Val) -> bool {
        match self.vars.iter_mut().rev().find(|(n, _)| n == name) {
            Some(slot) => {
                slot.1 = val;
                true
            }
            None => false,
        }
    }

    /// The variables of two paths that meet again.
    pub fn merge(a: Env, b: Env) -> Env {
        let mut out = a;
        for (i, (_, val)) in b.vars.into_iter().enumerate() {
            if let Some(slot) = out.vars.get_mut(i) {
                if !slot.1.same(&val) {
                    slot.1 = Val::one_of(vec![slot.1.clone(), val]);
                }
            }
        }
        out
    }
}

/// Response state that a path of a handler has set but not sent yet.
#[derive(Clone, Default)]
pub(crate) struct State {
    pub status: Vec<Val>,
    pub mime: Option<String>,
    /// Values a Beego controller has put in `Data`.
    pub data: Vec<(String, Val)>,
}

impl State {
    pub fn merge(a: State, b: State) -> State {
        let mut status = a.status;
        for val in b.status {
            if !status.iter().any(|v| v.same(&val)) {
                status.push(val);
            }
        }
        let mut data = a.data;
        for (key, val) in b.data {
            match data.iter_mut().find(|(k, _)| *k == key) {
                Some(slot) if slot.1.same(&val) => {}
                Some(slot) => slot.1 = Val::one_of(vec![slot.1.clone(), val]),
                None => data.push((key, val)),
            }
        }
        State {
            status,
            mime: a.mime.or(b.mime),
            data,
        }
    }
}

/// A library function by package and name, and what it was called with.
type Made = (Rc<(String, String)>, Vec<Val>);

pub(crate) struct Interp<'r> {
    pub repo: &'r GoRepo,
    pub steps: u32,
    /// What is left of [`TOTAL_BUDGET`].
    pub total: u64,
    /// The first limit the current entry reached, and where.
    pub cut: Option<(&'static str, Option<Nd>)>,
    /// Functions being evaluated, to stop recursion.
    pub active: Vec<(usize, u32)>,
    /// How many registrations there were when each of them began.
    pub began: Vec<usize>,
    /// Call nodes being followed, outermost first.
    pub sites: Vec<Nd>,
    /// Return values of each active function.
    pub returns: Vec<Vec<Val>>,
    pub st: State,
    pub globals: HashMap<(String, String), Val>,
    evaluating: HashSet<(String, String)>,
    /// Packages whose `init` functions ran.
    started: HashSet<String>,
    /// Inside an `init` function, which may fill tables of other packages.
    pub(super) starting: bool,
    /// By function: whether it changes its receiver or what a parameter
    /// points to.
    pub(super) changing: HashMap<(usize, u32), bool>,
    pub chans: Vec<Vec<Val>>,
    /// Method of the operation being read; "" when it can be any.
    pub method: String,
    /// Address of the operation being read, for a handler that tells addresses
    /// apart itself.
    pub path: Option<String>,
    /// Kinds of entity the go-restful route being read takes and gives.
    pub consumes: Vec<String>,
    pub produces: Vec<String>,
    /// Path parameters of the controller method being read, whose results are
    /// the answer.
    pub action: Option<Vec<String>>,
    pub log: RouteLog,
    /// What the current handler takes and returns; `None` while finding routes.
    pub rec: Option<Rec>,
    /// Arguments of the library calls that made a value, by that value.
    pub made: HashMap<usize, Made>,
    /// Final value of the receiver of the last method followed.
    pub last_recv: Option<Val>,
    /// The same of its first parameter.
    pub last_param: Option<Val>,
    /// Steps left for all calls that are only followed for their result.
    pub purse: u32,
    /// Evaluated nodes that functions without a route may still take.
    pub dry: u32,
    /// Functions entered since the last call that got a share of the steps.
    pub entered: Vec<(usize, u32)>,
    /// Functions that took more than their share.
    pub costly: HashSet<(usize, u32)>,
    /// Functions that told nothing, and how often in a row.
    pub idle: HashMap<(usize, u32), u8>,
    /// Changes of shared structs and package variables so far.
    pub writes: u64,
    /// Whether a package imports a web framework.
    pub web_packages: HashMap<String, bool>,
    /// Set from outside to stop the whole reading.
    pub cancel: Option<Arc<AtomicBool>>,
    /// Expressions being evaluated inside each other.
    pub(super) nested: u32,
    /// Shared structs changed since a path began, with what they were before.
    pub(super) changes: Vec<(Shared, Val)>,
    /// Where the changes of each open path begin.
    pub(super) forks: Vec<usize>,
    /// Whether the last call was followed into its body.
    pub(super) followed: bool,
    /// Whether it went to a function of the repository, followed or not.
    pub(super) own_callee: bool,
}

pub(super) type Shared = Rc<RefCell<Val>>;

impl<'r> Interp<'r> {
    pub fn new(repo: &'r GoRepo) -> Self {
        Self {
            repo,
            steps: STEP_BUDGET,
            total: TOTAL_BUDGET,
            cut: None,
            active: Vec::new(),
            began: Vec::new(),
            sites: Vec::new(),
            returns: Vec::new(),
            st: State::default(),
            globals: HashMap::new(),
            evaluating: HashSet::new(),
            started: HashSet::new(),
            starting: false,
            changing: HashMap::new(),
            chans: Vec::new(),
            method: String::new(),
            path: None,
            consumes: Vec::new(),
            produces: Vec::new(),
            action: None,
            log: RouteLog::default(),
            rec: None,
            made: HashMap::new(),
            last_recv: None,
            last_param: None,
            purse: PURSE,
            dry: DRY_BUDGET,
            entered: Vec::new(),
            costly: HashSet::new(),
            idle: HashMap::new(),
            writes: 0,
            web_packages: HashMap::new(),
            cancel: None,
            nested: 0,
            changes: Vec::new(),
            forks: Vec::new(),
            followed: false,
            own_callee: false,
        }
    }

    /// Start a new entry with a full budget.
    pub fn refill(&mut self) {
        self.steps = u32::try_from(self.total).map_or(STEP_BUDGET, |t| t.min(STEP_BUDGET));
        self.cut = None;
        self.nested = 0;
        self.purse = PURSE;
        self.entered.clear();
        self.active.clear();
        self.began.clear();
        self.sites.clear();
        self.returns.clear();
        self.changes.clear();
        self.forks.clear();
        self.st = State::default();
    }

    /// Give an entry that adds no routes itself the steps that are left for its
    /// kind. In a large repository most of them only share a name with one.
    pub(super) fn limit_dry(&mut self) -> u32 {
        self.steps = self.steps.min(self.dry.max(DRY_STEPS));
        self.steps
    }

    /// Give a struct an identity, so that all names for it see its changes.
    pub(super) fn shared(&self, val: Val) -> Val {
        let known = matches!(val.k, K::Struct { .. } | K::None);
        let own = || {
            let named = val.ty.base().named();
            named.is_some_and(|t| {
                !stdlib::is_framework(&t.pkg)
                    && self.repo.pkg(&t.pkg).is_some()
                    && stdlib::router_type(&val.ty).is_none()
                    && stdlib::ctx_type(&val.ty).is_none()
                    && matches!(self.repo.underlying(val.ty.base()), Ty::Struct(..))
            })
        };
        if self.rec.is_some() || !known || !own() {
            return val;
        }
        let inside = Val {
            ty: val.ty.base().clone(),
            ..val.clone()
        };
        Val {
            k: K::Shared(Rc::new(RefCell::new(inside))),
            ..val
        }
    }

    /// Change a shared struct, so that a path can take it back.
    pub(super) fn write(&mut self, cell: &Shared, val: Val) {
        self.writes += 1;
        if let Some(mark) = self.forks.last() {
            let noted = self.changes[*mark..].iter();
            if !noted.map(|(c, _)| c).any(|c| Rc::ptr_eq(c, cell)) {
                let before = cell.borrow().clone();
                self.changes.push((Rc::clone(cell), before));
            }
        }
        // Dropped only when the cell is free again.
        let old = cell
            .try_borrow_mut()
            .map(|mut now| std::mem::replace(&mut *now, val));
        drop(old);
    }

    /// A route was found, so the function is worth more steps than one that
    /// adds none.
    pub fn earned(&mut self) {
        let left = self.steps.saturating_add(ROUTE_STEPS);
        self.steps = left.min(STEP_BUDGET.max(self.steps));
    }

    pub fn spend(&mut self) -> bool {
        let stopped = self.steps.is_multiple_of(1024)
            && self
                .cancel
                .as_ref()
                .is_some_and(|c| c.load(Ordering::Relaxed));
        if self.steps == 0 || stopped {
            self.steps = 0;
            self.reached("number of steps", None);
            return false;
        }
        self.steps -= 1;
        self.total = self.total.saturating_sub(1);
        true
    }

    /// Something was left out because of a limit. Whoever started the entry
    /// turns this into an entry of the list of things to look at.
    pub fn reached(&mut self, limit: &'static str, at: Option<&Nd>) {
        if self.cut.is_some() {
            return;
        }
        // Inside a library the call in the repository is the place to look at.
        let place = match at {
            Some(at) if at.f.external => self.sites.iter().rev().find(|s| !s.f.external),
            at => at,
        };
        self.cut = Some((limit, place.cloned()));
    }

    pub fn eval(&mut self, env: &mut Env, n: &Nd) -> Val {
        if self.nested >= MAX_NESTED {
            self.reached("depth of nested expressions", Some(n));
            return Val::unknown();
        }
        if !self.spend() {
            return Val::unknown();
        }
        self.nested += 1;
        let val = self.expression(env, n);
        self.nested -= 1;
        // Text that keeps doubling would fill the memory long before the steps
        // run out. As a path it is reported where it is registered.
        let long = matches!(&val.k, K::Str(s) if s.len() > MAX_TEXT);
        if long && (n.is("binary_expression") || n.is("call_expression")) {
            return Val {
                k: K::None,
                at: None,
                ..val
            };
        }
        val
    }

    fn expression(&mut self, env: &mut Env, n: &Nd) -> Val {
        match n.kind() {
            "parenthesized_expression" | "literal_element" | "expression_list" => {
                match n.kids().first() {
                    Some(inner) if inner.is("literal_value") => Val::unknown(),
                    Some(inner) => self.eval(env, inner),
                    None => Val::unknown(),
                }
            }
            "interpreted_string_literal" | "raw_string_literal" => {
                Val::str(ast::string_value(n).unwrap_or_default()).at(n)
            }
            "int_literal" => parse_int(n.text())
                .map_or_else(|| Val::of(Ty::Basic("int")), Val::int)
                .at(n),
            "float_literal" => Val::of(Ty::Basic("float64")),
            "rune_literal" => Val::of(Ty::Basic("rune")),
            "true" => Val::bool(true),
            "false" => Val::bool(false),
            "nil" => Val::with(Ty::Unknown, K::Nil),
            "iota" => env.get("iota").cloned().unwrap_or_else(Val::unknown),
            "identifier" | "type_identifier" => self.name(env, n),
            "selector_expression" => self.selector(env, n),
            "call_expression" => self.eval_call(env, n),
            "func_literal" => {
                let val = self.closure(env, n);
                self.note_closure(&val);
                val
            }
            "composite_literal" => {
                let ty = n
                    .field("type")
                    .map_or(Ty::Unknown, |t| self.repo.ty(&t, &env.binds));
                if let Some(router) = self.made_router(&ty) {
                    return router;
                }
                match n.field("body") {
                    Some(body) => self.composite(env, ty, &body).at(n),
                    None => Val::of(ty),
                }
            }
            "unary_expression" => self.unary(env, n),
            "binary_expression" => self.binary(env, n),
            "index_expression" => self.index(env, n),
            "slice_expression" => {
                let base = n
                    .field("operand")
                    .map_or_else(Val::unknown, |o| self.eval(env, &o));
                Val { k: K::None, ..base }
            }
            "type_assertion_expression" => {
                let base = n
                    .field("operand")
                    .map_or_else(Val::unknown, |o| self.eval(env, &o));
                let ty = n
                    .field("type")
                    .map_or(Ty::Unknown, |t| self.repo.ty(&t, &env.binds));
                if ty.is_unknown() {
                    base
                } else {
                    base.typed(ty)
                }
            }
            "type_conversion_expression" => {
                if let Some(val) = self.generic_call(env, n) {
                    return val;
                }
                if let Some(val) = self.indexed_call(env, n) {
                    return val;
                }
                let ty = n
                    .field("type")
                    .map_or(Ty::Unknown, |t| self.repo.ty(&t, &env.binds));
                match n.field("operand") {
                    Some(o) => self.eval(env, &o).typed(ty),
                    None => Val::of(ty),
                }
            }
            "type_instantiation_expression" => match n.field("type") {
                Some(inner) => {
                    let args = n
                        .kids()
                        .iter()
                        .skip(1)
                        .map(|t| self.repo.ty(t, &env.binds))
                        .collect();
                    let val = self.eval(env, &inner);
                    instantiate(val, args)
                }
                None => Val::unknown(),
            },
            _ => Val::unknown(),
        }
    }

    fn name(&mut self, env: &mut Env, n: &Nd) -> Val {
        let name = n.text();
        if let Some(val) = env.get(name) {
            return val.clone();
        }
        match name {
            "true" => return Val::bool(true),
            "false" => return Val::bool(false),
            "nil" => return Val::with(Ty::Unknown, K::Nil),
            _ => {}
        }
        let pkg = env.file.pkg.clone();
        self.member(&pkg, name, n)
            .or_else(|| self.dot_import(env, name, n))
            .unwrap_or_else(Val::unknown)
    }

    /// Names brought in by `import . "pkg"`.
    fn dot_import(&mut self, env: &Env, name: &str, n: &Nd) -> Option<Val> {
        let dotted: Vec<String> = GoRepo::imports(&env.file)
            .into_iter()
            .filter(|s| s.field("name").is_some_and(|a| a.text() == "."))
            .filter_map(|s| s.field("path").and_then(|p| ast::string_value(&p)))
            .collect();
        dotted.iter().find_map(|pkg| self.member(pkg, name, n))
    }

    /// A constant, variable or function of a package.
    pub fn member(&mut self, pkg: &str, name: &str, at: &Nd) -> Option<Val> {
        if let Some(val) = stdlib::constant(pkg, name) {
            return Some(val.at(at));
        }
        let package = self.repo.pkg(pkg)?;
        if let Some(decl) = package.funcs.get(name) {
            return Some(self.function(&decl.nd, name));
        }
        let decl = package.values.get(name)?.clone();
        Some(self.global(pkg, name, &decl).at(at))
    }

    pub fn function(&self, node: &Nd, name: &str) -> Val {
        Val::with(
            Ty::Func(node.clone(), no_binds()),
            K::Func(Rc::new(FnVal {
                node: node.clone(),
                name: name.to_owned(),
                recv: None,
                targs: Vec::new(),
                binds: no_binds(),
                captured: Rc::new(HashMap::new()),
            })),
        )
    }

    fn global(&mut self, pkg: &str, name: &str, decl: &ValueDecl) -> Val {
        let key = (pkg.to_owned(), name.to_owned());
        if let Some(val) = self.globals.get(&key) {
            return val.clone();
        }
        if !decl.is_const && self.rec.is_none() && self.start_package(pkg) {
            if let Some(val) = self.globals.get(&key) {
                return val.clone();
            }
        }
        if !self.evaluating.insert(key.clone()) {
            return Val::unknown();
        }
        let mut env = Env::new(&decl.spec.f, no_binds());
        env.declare("iota", Val::int(decl.iota));
        let ty = decl.ty.as_ref().map(|t| self.repo.ty(t, &env.binds));
        let mut val = match &decl.value {
            Some(value) => {
                // Reading a package value is not part of the handler.
                let rec = self.rec.take();
                let st = std::mem::take(&mut self.st);
                let all = self.eval(&mut env, value);
                self.rec = rec;
                self.st = st;
                if decl.names > 1 {
                    component(&all, decl.index)
                } else {
                    all
                }
            }
            None => ty.as_ref().map_or_else(Val::unknown, |t| self.zero(t)),
        };
        // A variable with no value is filled in later; its type is what counts.
        if !decl.is_const && decl.value.is_none() {
            val.k = K::None;
        }
        if let Some(ty) = ty {
            val = self.as_type(val, &ty);
        }
        self.evaluating.remove(&key);
        if self.cut.is_none() {
            self.globals.insert(key, val.clone());
        }
        val
    }

    /// Run the `init` functions of a package of this repository before its
    /// variables are used, as Go does. Says whether there were any.
    fn start_package(&mut self, pkg: &str) -> bool {
        if !self.repo.is_own(pkg) || !self.started.insert(pkg.to_owned()) {
            return false;
        }
        let Some(package) = self.repo.pkg(pkg) else {
            return false;
        };
        let mut inits: Vec<_> = package
            .funcs
            .values()
            .filter(|d| d.name == "init")
            .collect();
        inits.sort_by(|a, b| (&a.nd.f.rel, a.nd.i).cmp(&(&b.nd.f.rel, b.nd.i)));
        let mut ran = false;
        for decl in inits {
            if self.log.visited.contains(&decl.nd.id()) || self.active.contains(&decl.nd.id()) {
                continue;
            }
            ran = true;
            if let Some(f) = self.function(&decl.nd, "init").func().cloned() {
                let pending = std::mem::take(&mut self.log.pending);
                let before = std::mem::replace(&mut self.starting, true);
                self.call_aside(&f, Vec::new(), &decl.nd, Ty::Unknown, OWN_STEPS);
                self.starting = before;
                let kept = std::mem::replace(&mut self.log.pending, pending);
                self.log.kept.extend(kept);
            }
        }
        ran
    }

    /// `register[Book, Loan]("x")`, which reads like a conversion to a type.
    fn generic_call(&mut self, env: &mut Env, n: &Nd) -> Option<Val> {
        let (pkg, name, types) = self.repo.generic_callee(n)?;
        let types = types.iter().map(|t| self.repo.ty(t, &env.binds)).collect();
        let target = instantiate(self.member(&pkg, &name, n)?, types);
        let arg = self.eval(env, &n.field("operand")?);
        self.followed = false;
        self.own_callee = false;
        Some(self.apply(env, &target, vec![arg], n))
    }

    /// `parts[i](router)`, which reads like a conversion to a generic type.
    fn indexed_call(&mut self, env: &mut Env, n: &Nd) -> Option<Val> {
        let ty = n.field("type").filter(|t| t.is("generic_type"))?;
        let args = ty.field("type_arguments")?.kids();
        let [key] = args.as_slice() else {
            return None;
        };
        let list = self.named_value(env, &ty.field("type")?)?;
        let key = self.named_value(env, key).unwrap_or_else(Val::unknown);
        let target = self.item(&list, &key).0;
        let arg = self.eval(env, &n.field("operand")?);
        self.followed = false;
        self.own_callee = false;
        Some(self.apply(env, &target, vec![arg], n))
    }

    /// The value behind `name` or `owner.name`, where it is read as a type.
    fn named_value(&mut self, env: &mut Env, n: &Nd) -> Option<Val> {
        let pkg = env.file.pkg.clone();
        let mut names = n.text().split('.').map(str::trim);
        let first = names.next()?;
        let mut val = match env.get(first).cloned() {
            Some(val) => val,
            None => self.member(&pkg, first, n)?,
        };
        for name in names {
            val = self.field(&val, name);
        }
        Some(val.real())
    }

    fn closure(&mut self, env: &Env, n: &Nd) -> Val {
        let captured: HashMap<String, Val> = env.vars.iter().cloned().collect();
        Val::with(
            Ty::Func(n.clone(), Rc::clone(&env.binds)),
            K::Func(Rc::new(FnVal {
                node: n.clone(),
                name: String::new(),
                recv: None,
                targs: Vec::new(),
                binds: Rc::clone(&env.binds),
                captured: Rc::new(captured),
            })),
        )
        .at(n)
    }

    /// The import path when an expression is a package name.
    pub fn package_name(&self, env: &Env, n: &Nd) -> Option<String> {
        if !n.is("identifier") || env.get(n.text()).is_some() {
            return None;
        }
        self.repo.qualifier(&env.file, n.text())
    }

    fn selector(&mut self, env: &mut Env, n: &Nd) -> Val {
        let (Some(operand), Some(field)) = (n.field("operand"), n.field("field")) else {
            return Val::unknown();
        };
        let name = field.text().to_owned();
        if let Some(pkg) = self.package_name(env, &operand) {
            if let Some(router) = self.package_router(&pkg, &name) {
                return router;
            }
            return self
                .member(&pkg, &name, n)
                .unwrap_or_else(|| Val::with(Ty::Unknown, K::Extern(Rc::new((pkg, name)))).at(n));
        }
        // A framework name the file does not import, as in a partial checkout.
        if operand.is("identifier") && env.get(operand.text()).is_none() {
            let pkg = env.file.pkg.clone();
            let known = self
                .repo
                .pkg(&pkg)
                .is_some_and(|p| p.values.contains_key(operand.text()));
            if !known {
                let owner = operand.text().to_owned();
                if let Some(val) = stdlib::constant(&owner, &name) {
                    return val.at(n);
                }
                return Val::with(Ty::Unknown, K::Extern(Rc::new((owner, name)))).at(n);
            }
        }
        let base = self.eval(env, &operand);
        if self.rec.is_none() && matches!(base.k, K::Router(_)) && is_register_name(&name) {
            return Val::with(Ty::Unknown, K::Bound(Rc::new((base, name))));
        }
        self.field(&base, &name)
    }

    /// The router a library makes for everybody.
    fn package_router(&mut self, pkg: &str, name: &str) -> Option<Val> {
        let framework = match name {
            "DefaultServeMux" if stdlib::is_http(pkg) => "go-net-http",
            "DefaultContainer" if stdlib::is_restful(pkg) => "go-restful",
            _ => return None,
        };
        let router = self.log.default_router(framework);
        Some(Val::with(Ty::Unknown, K::Router(router)))
    }

    /// A field or method value.
    pub fn field(&mut self, base: &Val, name: &str) -> Val {
        if let K::OneOf(all) = &base.k {
            let vals = all
                .iter()
                .filter(|v| !matches!(v.k, K::Nil))
                .map(|v| self.field(v, name))
                .collect();
            return Val::one_of(vals);
        }
        if let Some(val) = self.part_field(base, name) {
            return val;
        }
        if matches!(base.k, K::Shared(_)) {
            let now = base.real();
            if let Some(val) = now.known_field(name) {
                return val.clone();
            }
            // When a request comes the service may have set the others.
            if let (true, Some(ty)) = (self.rec.is_some(), self.repo.field_type(&base.ty, name)) {
                return Val::of(ty);
            }
            return match self.method_value(base, name) {
                Some(method) if self.repo.field_type(&base.ty, name).is_none() => method,
                _ => self.field(&now, name),
            };
        }
        // `m.Router` of an Iris controller application is its party, and
        // `&engine.RouterGroup` the group that a Gin engine starts with.
        let itself = |val: &Val| {
            matches!(&val.k, K::Router(r) if match r.framework {
                "go-iris" => matches!(name, "Router" | "APIBuilder"),
                "go-gin" | "go-hertz" => matches!(name, "RouterGroup" | "Engine"),
                _ => false,
            })
        };
        if itself(base) {
            return base.clone();
        }
        if let K::Extern(owner) = &base.k {
            let path = (owner.0.clone(), format!("{}.{name}", owner.1));
            return Val::with(Ty::Unknown, K::Extern(Rc::new(path)));
        }
        if let Some(val) = base.known_field(name) {
            return val.clone();
        }
        let declared = self.repo.field_type(&base.ty, name);
        if let K::Struct { fields, complete } = &base.k {
            // Promoted through an embedded struct whose value is known.
            for (own, val) in fields.iter() {
                if own != name && itself(val) && declared.is_none() {
                    return val.clone();
                }
                if matches!(val.k, K::Struct { .. })
                    && self.repo.field_type(&val.ty, name).is_some()
                {
                    return self.field(&val.clone(), name);
                }
            }
            if *complete {
                if let Some(ty) = &declared {
                    return self.zero(ty);
                }
            }
        }
        if let Some(ty) = declared {
            let mut val = Val::of(ty);
            if base.src == Some(super::value::Src::Body) {
                val.src = base.src.clone();
            }
            return val;
        }
        self.method_value(base, name)
            .unwrap_or_else(|| Val::of(stdlib::method_result(&base.ty, name)))
    }

    /// A method bound to its receiver.
    pub fn method_value(&mut self, base: &Val, name: &str) -> Option<Val> {
        let (node, binds) = match self.repo.method(&base.ty, name)? {
            Method::Decl(decl, binds) => (decl.nd.clone(), binds),
            Method::Sig(sig, binds) => match self.repo.implementation(&sig) {
                Some(decl) => {
                    let (pkg, ty) = (decl.nd.f.pkg.clone(), decl.recv.clone()?.1);
                    let recv = Val::of(Ty::Ptr(Rc::new(named(&pkg, &ty))));
                    return Some(bound(&decl.nd, name, recv, no_binds()));
                }
                None => (sig, binds),
            },
        };
        Some(bound(&node, name, base.clone(), binds))
    }

    /// The zero value of a type.
    pub fn zero(&self, ty: &Ty) -> Val {
        let k = match self.repo.underlying(ty) {
            Ty::Basic("string") => K::Str(String::new()),
            Ty::Basic("bool") => K::Bool(false),
            Ty::Basic("error") => K::Nil,
            Ty::Basic(b) if Ty::Basic(b).is_int() => K::Int(0),
            Ty::Ptr(_) | Ty::Slice(_) | Ty::Map(..) | Ty::Any | Ty::Iface(..) | Ty::Func(..) => {
                K::Nil
            }
            Ty::Struct(..) => K::Struct {
                fields: Rc::new(Vec::new()),
                complete: true,
            },
            _ if stdlib::is_router_interface(ty) => K::Nil,
            _ => K::None,
        };
        Val::with(ty.clone(), k)
    }

    /// A composite literal, also with its type left out inside another one.
    pub fn composite(&mut self, env: &mut Env, ty: Ty, body: &Nd) -> Val {
        if !self.spend() {
            return Val::of(ty);
        }
        let shape = self.repo.underlying(ty.base());
        let mut keyed: Vec<(Nd, Nd)> = Vec::new();
        let mut plain: Vec<Nd> = Vec::new();
        for kid in body.kids() {
            if kid.is("keyed_element") {
                if let (Some(key), Some(value)) = (kid.field("key"), kid.field("value")) {
                    keyed.push((key, value));
                }
            } else {
                plain.push(kid);
            }
        }
        match shape {
            Ty::Slice(elem) => {
                let mut items = Vec::new();
                for item in plain.iter().chain(keyed.iter().map(|(_, v)| v)) {
                    items.push(self.element(env, &elem, item));
                }
                Val::with(ty, K::List(Rc::new(items)))
            }
            Ty::Map(key_ty, value_ty) => {
                let mut entries = Vec::new();
                for (key, value) in &keyed {
                    let key = self.element(env, &key_ty, key);
                    entries.push((key, self.element(env, &value_ty, value)));
                }
                Val::with(ty, K::Map(Rc::new(entries)))
            }
            Ty::Struct(node, binds) => {
                let declared = self.repo.struct_fields(&node, &binds);
                let mut fields = Vec::new();
                for (key, value) in &keyed {
                    let name = key.text().to_owned();
                    let field_ty = declared
                        .iter()
                        .find(|(f, _)| f.go_name == name)
                        .map_or(Ty::Unknown, |(f, _)| f.ty.clone());
                    fields.push((name, self.element(env, &field_ty, value)));
                }
                for (value, (field, _)) in plain.iter().zip(declared.iter()) {
                    fields.push((field.go_name.clone(), self.element(env, &field.ty, value)));
                }
                Val::with(
                    ty,
                    K::Struct {
                        fields: Rc::new(fields),
                        complete: true,
                    },
                )
            }
            // The keys of a map whose type cannot be read are values.
            _ if !keyed.is_empty() && keyed.iter().any(|(k, _)| is_text_key(k)) => {
                let mut entries = Vec::new();
                for (key, value) in &keyed {
                    let key = self.element(env, &Ty::Unknown, key);
                    entries.push((key, self.element(env, &Ty::Unknown, value)));
                }
                Val::with(ty, K::Map(Rc::new(entries)))
            }
            _ => {
                let mut fields = Vec::new();
                for (key, value) in &keyed {
                    fields.push((
                        key.text().to_owned(),
                        self.element(env, &Ty::Unknown, value),
                    ));
                }
                if stdlib::is_server(&ty) {
                    if let Some((_, handler)) = fields.iter().find(|(n, _)| n == "Handler") {
                        self.outermost(handler);
                    }
                }
                let k = if fields.is_empty() {
                    K::None
                } else {
                    K::Struct {
                        fields: Rc::new(fields),
                        complete: false,
                    }
                };
                Val::with(ty, k)
            }
        }
    }

    /// One value inside a composite literal, given its declared type.
    fn element(&mut self, env: &mut Env, ty: &Ty, n: &Nd) -> Val {
        let inner = if n.is("literal_element") {
            match n.kids().into_iter().next() {
                Some(inner) => inner,
                None => return Val::of(ty.clone()),
            }
        } else {
            n.clone()
        };
        if inner.is("literal_value") {
            return self.composite(env, ty.clone(), &inner).at(&inner);
        }
        let val = self.eval(env, &inner);
        self.as_type(val, ty)
    }

    /// Give a value the type it is stored as, unless that says less.
    pub fn as_type(&self, mut val: Val, ty: &Ty) -> Val {
        if ty.is_unknown() {
            return val;
        }
        // Behind an interface, or a type that cannot be read, the value's own
        // type says more.
        let loose = matches!(
            self.repo.underlying(ty),
            Ty::Any | Ty::Iface(..) | Ty::Named(_) | Ty::Unknown | Ty::Basic("error")
        );
        if val.ty.is_unknown() || !loose {
            // A pointer or a more exact type of the same thing is kept.
            let keeps = val.ty.named().is_some() && val.ty.named() == ty.named();
            if !keeps {
                val.ty = ty.clone();
            }
        }
        val
    }

    fn unary(&mut self, env: &mut Env, n: &Nd) -> Val {
        let Some(operand) = n.field("operand") else {
            return Val::unknown();
        };
        let val = self.eval(env, &operand);
        match n.field_text("operator").as_str() {
            "&" => {
                let ty = Ty::Ptr(Rc::new(val.ty.clone()));
                if operand.is("composite_literal") {
                    return self.shared(val.typed(ty));
                }
                if operand.is("identifier") && matches!(val.k, K::Struct { .. }) {
                    let val = self.shared(val);
                    if matches!(val.k, K::Shared(_)) {
                        env.assign(operand.text(), val.clone());
                    }
                    return val.typed(ty);
                }
                val.typed(ty)
            }
            "*" => match val.ty.clone() {
                Ty::Ptr(inner) => val.real().typed((*inner).clone()),
                _ => val,
            },
            "!" => match val.as_bool() {
                Some(b) => Val::bool(!b),
                None => Val::of(Ty::Basic("bool")),
            },
            "-" => match val.as_int() {
                Some(i) => Val::int(i.wrapping_neg()).typed(val.ty),
                None => Val { k: K::None, ..val },
            },
            "<-" => match val.k {
                K::Chan(id) => {
                    let sent = self.chans.get(id).cloned().unwrap_or_default();
                    Val::one_of(sent)
                }
                _ => Val::unknown(),
            },
            _ => Val { k: K::None, ..val },
        }
    }

    fn binary(&mut self, env: &mut Env, n: &Nd) -> Val {
        let (Some(left), Some(right)) = (n.field("left"), n.field("right")) else {
            return Val::unknown();
        };
        let op = n.field_text("operator");
        let a = self.eval(env, &left);
        // Go does not look at the right side either when the left decides.
        match (op.as_str(), a.as_bool()) {
            ("&&", Some(false)) => return Val::bool(false),
            ("||", Some(true)) => return Val::bool(true),
            _ => {}
        }
        let b = self.eval(env, &right);
        if matches!(a.k, K::OneOf(_)) || matches!(b.k, K::OneOf(_)) {
            let mut out = Vec::new();
            for x in a.options() {
                for y in b.options() {
                    out.push(combine(&op, &x, &y));
                }
            }
            // One undecided pair leaves the whole condition undecided.
            return Val::one_of(out);
        }
        combine(&op, &a, &b)
    }

    fn index(&mut self, env: &mut Env, n: &Nd) -> Val {
        let (Some(operand), Some(index)) = (n.field("operand"), n.field("index")) else {
            return Val::unknown();
        };
        let base = self.eval(env, &operand);
        if base.func().is_some() {
            let ty = self.repo.ty(&index, &env.binds);
            return instantiate(base, vec![ty]);
        }
        let key = self.eval(env, &index);
        self.item(&base, &key).0
    }

    /// An element of a list or map, and whether it is known to be present.
    pub fn item(&mut self, base: &Val, key: &Val) -> (Val, Option<bool>) {
        if let Some(val) = self.part_item(base, key) {
            return (val, None);
        }
        match (&base.k, &key.k) {
            (K::List(items), K::Int(i)) => {
                if let Some(val) = usize::try_from(*i).ok().and_then(|i| items.get(i)) {
                    return (val.clone(), Some(true));
                }
            }
            (K::Map(entries), K::Str(_) | K::Int(_)) => {
                if let Some((_, val)) = entries.iter().find(|(k, _)| k.same(key)) {
                    return (val.clone(), Some(true));
                }
                if entries
                    .iter()
                    .all(|(k, _)| k.as_str().is_some() || k.as_int().is_some())
                    && !entries.is_empty()
                {
                    // The key may differ in type only, so stay undecided.
                    let all: Vec<Val> = entries.iter().map(|(_, v)| v.clone()).collect();
                    if all.iter().all(|v| v.ty == all[0].ty) {
                        return (Val::of(all[0].ty.clone()), None);
                    }
                }
            }
            // An unknown key picks any of the known values.
            (K::Map(entries), _) if !entries.is_empty() => {
                let all = entries.iter().map(|(_, v)| v.clone()).collect();
                return (Val::one_of(all), None);
            }
            _ => {}
        }
        let mut val = Val::of(self.repo.underlying(&base.ty).elem());
        if base.src == Some(super::value::Src::Body) {
            val.src = base.src.clone();
        }
        (val, None)
    }
}

fn is_text_key(key: &Nd) -> bool {
    let inner = if key.is("literal_element") {
        key.kids().into_iter().next()
    } else {
        Some(key.clone())
    };
    inner.is_some_and(|k| k.kind().ends_with("string_literal"))
}

fn bound(node: &Nd, name: &str, recv: Val, binds: Binds) -> Val {
    Val::with(
        Ty::Func(node.clone(), Rc::clone(&binds)),
        K::Func(Rc::new(FnVal {
            node: node.clone(),
            name: name.to_owned(),
            recv: Some(recv),
            targs: Vec::new(),
            binds,
            captured: Rc::new(HashMap::new()),
        })),
    )
}

/// Attach explicit type arguments to a generic function.
fn instantiate(val: Val, targs: Vec<Ty>) -> Val {
    match &val.k {
        K::Func(f) => {
            let k = K::Func(Rc::new(FnVal {
                node: f.node.clone(),
                name: f.name.clone(),
                recv: f.recv.clone(),
                targs,
                binds: Rc::clone(&f.binds),
                captured: Rc::clone(&f.captured),
            }));
            Val { k, ..val }
        }
        _ => val,
    }
}

/// One result of a call that gives several.
pub(crate) fn component(val: &Val, index: usize) -> Val {
    match &val.k {
        K::OneOf(all) => {
            let last = |v: &Val| match &v.k {
                K::Tuple(parts) if index + 1 < parts.len() => parts.last().cloned(),
                _ => None,
            };
            let went_well = |v: &Val| {
                last(v).is_some_and(|l| {
                    l.as_bool() == Some(true) || (matches!(l.k, K::Nil) && l.ty.is_error())
                })
            };
            // `return Config{}, false` beside `return config, true` gives no
            // value: the caller looks at the flag or the error first.
            let some = all.iter().any(went_well);
            let given = all
                .iter()
                .filter(|v| !some || went_well(v) || last(v).is_none());
            let mut values: Vec<Val> = given.map(|v| component(v, index)).collect();
            let rest = all
                .iter()
                .filter(|v| some && !went_well(v) && last(v).is_some());
            values.extend(rest.map(|v| component(v, index)).filter(|v| !is_empty(v)));
            Val::one_of(values)
        }
        K::Tuple(parts) => parts.get(index).cloned().unwrap_or_else(Val::unknown),
        K::Ret(f, _) => {
            let ty = match &val.ty {
                Ty::Tuple(types) => types.get(index).cloned().unwrap_or(Ty::Unknown),
                other if index == 0 => other.clone(),
                _ => Ty::Unknown,
            };
            // Only a number is worth following later: it may be a status.
            if ty.is_int() {
                Val::with(ty, K::Ret(Rc::clone(f), index))
            } else {
                Val::of(ty)
            }
        }
        _ => match &val.ty {
            Ty::Tuple(types) => {
                let mut out = Val::of(types.get(index).cloned().unwrap_or(Ty::Unknown));
                out.src = val.src.clone();
                out
            }
            _ if index == 0 => val.clone(),
            _ => Val::unknown(),
        },
    }
}

/// The zero value that stands beside a failure.
fn is_empty(val: &Val) -> bool {
    match &val.k {
        K::Nil => true,
        K::Str(text) => text.is_empty(),
        K::Int(number) => *number == 0,
        K::Bool(flag) => !flag,
        K::Struct { fields, complete } => *complete && fields.is_empty(),
        _ => false,
    }
}

fn parse_int(text: &str) -> Option<i64> {
    let text = text.replace('_', "").to_ascii_lowercase();
    if let Some(hex) = text.strip_prefix("0x") {
        i64::from_str_radix(hex, 16).ok()
    } else if let Some(bin) = text.strip_prefix("0b") {
        i64::from_str_radix(bin, 2).ok()
    } else if let Some(oct) = text.strip_prefix("0o") {
        i64::from_str_radix(oct, 8).ok()
    } else {
        text.parse().ok()
    }
}

/// Whether a value is known to be, or not to be, nil.
fn is_nil(val: &Val) -> Option<bool> {
    match &val.k {
        K::Nil => Some(true),
        K::Shared(cell) if matches!(cell.borrow().k, K::None) => None,
        K::Shared(_) => Some(false),
        K::Struct { .. } | K::Func(_) | K::Ctx(_) | K::Router(_) | K::Part(..) => Some(false),
        K::List(items) if !items.is_empty() => Some(false),
        _ => None,
    }
}

fn combine(op: &str, a: &Val, b: &Val) -> Val {
    let boolean = |b: Option<bool>| b.map_or_else(|| Val::of(Ty::Basic("bool")), Val::bool);
    match op {
        "&&" => boolean(match (a.as_bool(), b.as_bool()) {
            (Some(x), Some(y)) => Some(x && y),
            (Some(false), _) | (_, Some(false)) => Some(false),
            _ => None,
        }),
        "||" => boolean(match (a.as_bool(), b.as_bool()) {
            (Some(x), Some(y)) => Some(x || y),
            (Some(true), _) | (_, Some(true)) => Some(true),
            _ => None,
        }),
        "==" | "!=" => {
            let equal = match (&a.k, &b.k) {
                (K::Str(x), K::Str(y)) => Some(x == y),
                (K::Int(x), K::Int(y)) => Some(x == y),
                (K::Bool(x), K::Bool(y)) => Some(x == y),
                (_, K::Nil) => is_nil(a),
                (K::Nil, _) => is_nil(b),
                _ => None,
            };
            boolean(equal.map(|e| if op == "==" { e } else { !e }))
        }
        "<" | "<=" | ">" | ">=" => boolean(match (a.as_int(), b.as_int()) {
            (Some(x), Some(y)) => Some(match op {
                "<" => x < y,
                "<=" => x <= y,
                ">" => x > y,
                _ => x >= y,
            }),
            _ => None,
        }),
        "+" => match (&a.k, &b.k) {
            (K::Str(x), K::Str(y)) => {
                // The line of the part that tells one path from another.
                let at = if y.trim_matches('/').is_empty() {
                    a.at.clone()
                } else {
                    b.at.clone()
                };
                Val {
                    ty: a.ty.clone(),
                    k: K::Str(format!("{x}{y}")),
                    at,
                    src: None,
                }
            }
            (K::Int(x), K::Int(y)) => Val::int(x.wrapping_add(*y)).typed(a.ty.clone()),
            _ => arithmetic(a, b),
        },
        _ => match (a.as_int(), b.as_int()) {
            (Some(x), Some(y)) => {
                let out = match op {
                    "-" => x.checked_sub(y),
                    "*" => x.checked_mul(y),
                    "/" => x.checked_div(y),
                    "%" => x.checked_rem(y),
                    "<<" => u32::try_from(y).ok().and_then(|y| x.checked_shl(y)),
                    ">>" => u32::try_from(y).ok().and_then(|y| x.checked_shr(y)),
                    "|" => Some(x | y),
                    "&" => Some(x & y),
                    "^" => Some(x ^ y),
                    _ => None,
                };
                out.map_or_else(|| Val::of(a.ty.clone()), Val::int)
                    .typed(a.ty.clone())
            }
            _ => arithmetic(a, b),
        },
    }
}

/// The type of an operation on values that are not both known.
fn arithmetic(a: &Val, b: &Val) -> Val {
    let untyped = |v: &Val| {
        v.at.as_ref()
            .is_some_and(|n| n.kind().ends_with("_literal"))
    };
    let ty = if a.ty.is_unknown() || (untyped(a) && !b.ty.is_unknown()) {
        &b.ty
    } else {
        &a.ty
    };
    let mut val = Val::of(ty.clone());
    val.at = b.at.clone().or_else(|| a.at.clone());
    val
}
