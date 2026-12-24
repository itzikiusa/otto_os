//! Runs the code that registers routes, without the parts that only exist at
//! run time.
//!
//! Constants, lists, lambdas, helper functions, injected objects and builders are
//! followed; everything else keeps its type or stays symbolic. A framework reader
//! is a [`Host`]: it sees every call before the program's own functions do.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, Instant};

use super::builtin;
use super::collect;
use super::ir::*;
use super::program::{Program, Scope};
use super::reflect;
use super::room::{at, spent, too_deep, too_long};
use super::schema::{is_list, is_number, unwrap};
use crate::langs::script::out_of_stack;

const MAX_STEPS: u32 = 6_000_000;
/// Those of a statement that no other code runs, with all it calls.
const RUN_STEPS: u32 = 500_000;
/// The longest all runs may take together. What is left then stays unknown.
const MAX_TIME: Duration = Duration::from_secs(20);
/// Those of a call that has no part in adding routes: it is only run for the
/// value it gives, such as a path.
const ASIDE_STEPS: u32 = 10_000;
const MAX_DEPTH: usize = 40;
/// Most items of one list that are gone through.
const MAX_ITEMS: usize = 400;

/// Kind of a [`Val::Host`] that is one value read from the request.
pub(crate) const VALUE: &str = "value";
/// Such a value that is null when the request does not have it.
pub(crate) const MAYBE: &str = "maybe value";
/// Kind of the request body before it is turned into something.
pub(crate) const BODY: &str = "body";

pub(crate) type Args = Vec<(Option<String>, Val)>;

#[derive(Clone)]
pub(crate) enum Val {
    Unknown,
    Null,
    Bool(bool),
    Int(i64),
    Str(String),
    List(Vec<Val>),
    /// Named values: a map or an anonymous object.
    Map(Vec<(String, Val)>),
    /// A class used as a value.
    Type(Type),
    Obj(Rc<Obj>),
    /// One of several, after a branch or an injected interface.
    Any(Vec<Val>),
    Fn(Rc<Closure>),
    /// Something from a library, as the code names it.
    Sym(Rc<Sym>),
    /// A value of which only the type is known.
    Typed(Type),
    /// Something the framework reader made, with its number there.
    Host(&'static str, usize),
}

pub(crate) struct Sym {
    pub name: String,
    pub recv: Option<Val>,
    pub args: Args,
    pub types: Vec<Type>,
    pub is_call: bool,
    pub line: u32,
}

pub(crate) struct Obj {
    pub class: Rc<Class>,
    pub ty: Type,
    pub fields: RefCell<HashMap<String, Val>>,
}

#[derive(Clone)]
pub(crate) enum Code {
    Lambda(Rc<Lambda>),
    Func(Rc<Func>),
}

/// The code that takes part in adding routes.
#[derive(Default)]
pub(crate) struct Adding {
    pub funcs: HashSet<*const Func>,
    /// Classes whose fields or first statements do.
    pub classes: HashSet<String>,
}

pub(crate) struct Closure {
    pub code: Code,
    pub frame: Frame,
}

impl Closure {
    pub fn params(&self) -> &[Param] {
        match &self.code {
            Code::Lambda(l) => &l.params,
            Code::Func(f) => &f.params,
        }
    }

    pub fn line(&self) -> u32 {
        match &self.code {
            Code::Lambda(l) => l.line,
            Code::Func(f) => f.line,
        }
    }

    pub fn func(&self) -> Option<&Rc<Func>> {
        match &self.code {
            Code::Func(f) => Some(f),
            Code::Lambda(_) => None,
        }
    }
}

#[derive(Default)]
pub(crate) struct Env {
    vars: RefCell<HashMap<String, Val>>,
    up: Option<Rc<Env>>,
    /// How many undecided branches were open when it was made.
    level: u32,
}

impl Env {
    fn below(up: &Rc<Env>, level: u32) -> Rc<Env> {
        Rc::new(Env {
            vars: RefCell::new(HashMap::new()),
            up: Some(Rc::clone(up)),
            level,
        })
    }

    pub fn get(&self, name: &str) -> Option<Val> {
        let mut at = self;
        loop {
            if let Some(v) = at.vars.borrow().get(name) {
                return Some(v.clone());
            }
            at = at.up.as_ref()?;
        }
    }

    pub fn put(&self, name: &str, val: Val) {
        self.vars.borrow_mut().insert(name.to_owned(), val);
    }

    /// Change a variable where it was declared. In a branch that may not run the
    /// value from before stays possible.
    fn set(&self, name: &str, val: Val, level: u32) -> bool {
        let mut at = self;
        loop {
            let old = at.vars.borrow().get(name).cloned();
            match (old, &at.up) {
                (Some(old), _) => {
                    let open = level > at.level && !matches!(old, Val::Null);
                    let val = if open { Val::any(vec![old, val]) } else { val };
                    at.put(name, val);
                    return true;
                }
                (None, Some(up)) => at = up,
                (None, None) => return false,
            }
        }
    }
}

/// Values that are let go later. A value may hold another one that holds the next,
/// as many as the code had steps, and each would need stack of its own.
enum Held {
    Val(Val),
    Env(Rc<Env>),
    Rets(Rc<RefCell<Vec<Val>>>),
}

thread_local! {
    static HELD: RefCell<Vec<Held>> = const { RefCell::new(Vec::new()) };
}

/// Keep what something held for later when the stack is used up, else let go what
/// was kept.
fn let_go(held: impl FnOnce() -> Vec<Held>) {
    if out_of_stack() {
        let held = held();
        HELD.with_borrow_mut(|all| all.extend(held));
    } else {
        let_all_go();
    }
}

/// Let go every value that was kept for later.
pub(super) fn let_all_go() {
    while let Some(next) = HELD.with_borrow_mut(Vec::pop) {
        match next {
            Held::Val(val) => drop(val),
            Held::Env(env) => drop(env),
            Held::Rets(rets) => drop(rets),
        }
    }
}

impl Drop for Sym {
    fn drop(&mut self) {
        let_go(|| {
            let args = std::mem::take(&mut self.args).into_iter().map(|(_, v)| v);
            self.recv
                .take()
                .into_iter()
                .chain(args)
                .map(Held::Val)
                .collect()
        });
    }
}

impl Drop for Obj {
    fn drop(&mut self) {
        let_go(|| {
            let fields = std::mem::take(self.fields.get_mut());
            fields.into_values().map(Held::Val).collect()
        });
    }
}

impl Drop for Env {
    fn drop(&mut self) {
        let_go(|| {
            let vars = std::mem::take(self.vars.get_mut()).into_values();
            let up = self.up.take().map(Held::Env);
            vars.map(Held::Val).chain(up).collect()
        });
    }
}

impl Drop for Closure {
    fn drop(&mut self) {
        let_go(|| {
            let this = std::mem::take(&mut self.frame.this).into_iter();
            let env = std::mem::take(&mut self.frame.env);
            let rets = std::mem::take(&mut self.frame.rets);
            this.map(Held::Val)
                .chain([Held::Env(env), Held::Rets(rets)])
                .collect()
        });
    }
}

#[derive(Clone)]
pub(crate) struct Frame {
    pub env: Rc<Env>,
    /// Receivers in reach, the innermost last.
    pub this: Vec<Val>,
    pub scope: Scope,
    rets: Rc<RefCell<Vec<Val>>>,
}

impl Frame {
    pub fn new(scope: Scope, this: Vec<Val>) -> Self {
        Self {
            env: Rc::new(Env::default()),
            this,
            scope,
            rets: Rc::new(RefCell::new(Vec::new())),
        }
    }

    pub fn file(&self) -> Rc<str> {
        Rc::clone(&self.scope.unit.file)
    }

    /// The innermost framework value among the receivers.
    pub fn host(&self) -> Option<(&'static str, usize)> {
        self.this.iter().rev().find_map(|v| match v {
            Val::Host(kind, id) => Some((*kind, *id)),
            _ => None,
        })
    }

    fn with_this(&self, val: Val) -> Self {
        let mut out = self.clone();
        out.this.push(val);
        out
    }
}

/// A call with its values worked out.
pub(crate) struct CallIn<'a> {
    pub recv: Option<&'a Val>,
    pub name: &'a str,
    pub types: &'a [Type],
    pub args: &'a Args,
    pub line: u32,
}

impl CallIn<'_> {
    pub fn arg(&self, i: usize) -> Option<&Val> {
        self.args.get(i).map(|(_, v)| v)
    }

    pub fn named(&self, name: &str) -> Option<&Val> {
        self.args
            .iter()
            .find(|(n, _)| n.as_deref() == Some(name))
            .map(|(_, v)| v)
    }

    pub fn str(&self, i: usize) -> Option<&str> {
        self.arg(i).and_then(Val::as_str)
    }

    pub fn last(&self) -> Option<&Val> {
        self.args.last().map(|(_, v)| v)
    }

    /// A type given as `<T>`, `T.class` or `typeof(T)`.
    pub fn given_type(&self) -> Option<Type> {
        self.types.first().cloned().or_else(|| {
            self.args.iter().find_map(|(_, v)| match v {
                Val::Type(t) => Some(t.clone()),
                // `new TypeReference<List<Order>>() {}` and its relatives.
                Val::Sym(s) if !s.types.is_empty() => s.types.first().cloned(),
                Val::Obj(o) => {
                    let known = matches!(
                        o.class.name.as_str(),
                        "TypeReference"
                            | "TypeToken"
                            | "GenericType"
                            | "ParameterizedTypeReference"
                            | "TypeRef"
                            | "Reified"
                    );
                    known.then(|| o.ty.args.first().cloned()).flatten()
                }
                _ => None,
            })
        })
    }
}

/// A framework reader's view of the running code. Everything it does not know
/// it leaves alone by answering `None`.
pub(crate) trait Host {
    fn call(&mut self, vm: &Vm<'_>, frame: &Frame, call: &CallIn<'_>) -> Option<Val>;
    fn member(&mut self, _vm: &Vm<'_>, _recv: &Val, _name: &str, _line: u32) -> Option<Val> {
        None
    }
    fn index(&mut self, _vm: &Vm<'_>, _recv: &Val, _at: &[Val], _line: u32) -> Option<Val> {
        None
    }
    fn infix(
        &mut self,
        _vm: &Vm<'_>,
        _frame: &Frame,
        _left: &Val,
        _op: &str,
        _right: &Val,
        _line: u32,
    ) -> Option<Val> {
        None
    }
    fn set(&mut self, _vm: &Vm<'_>, _frame: &Frame, _to: &Target, _val: &Val, _line: u32) -> bool {
        false
    }
    /// `(int)value`, when the value came from the request.
    fn cast(&mut self, _val: &Val, _ty: &Type) -> Option<Val> {
        None
    }
    /// `new X(...)` of a class outside the repository, or an anonymous one.
    fn create(
        &mut self,
        _vm: &Vm<'_>,
        _frame: &Frame,
        _ty: &Type,
        _args: &Args,
        _line: u32,
    ) -> Option<Val> {
        None
    }
    /// A value of a library type nobody passed: `injected` for one the program
    /// gets handed at run time, else a parameter of a function run on its own.
    fn given(&mut self, _vm: &Vm<'_>, _ty: &Type, _injected: bool) -> Option<Val> {
        None
    }
    /// A class of the program hands these arguments to its library parent.
    fn based(&mut self, _vm: &Vm<'_>, _frame: &Frame, _parent: &Type, _args: &Args) {}
    /// A value went where it cannot be followed.
    fn lost(&mut self, _val: &Val) {}
    fn thrown(&mut self, _vm: &Vm<'_>, _val: &Val, _line: u32) {}
    /// A function was not run because it does not see the request.
    fn skipped(&mut self, _vm: &Vm<'_>, _func: &Rc<Func>, _on: &Type) {}
    /// Several ways to go on start here; `conditional` when none is certain.
    fn fork(&mut self, _conditional: bool) {}
    /// The body of a `try` ended; `caught` when something handles its errors.
    fn tried(&mut self, _caught: bool) {}
    /// One of the ways ended.
    fn branch(&mut self) {}
    /// All of them ended; without `covers_all` none of them may have run.
    fn join(&mut self, _covers_all: bool) {}
    /// Around the body of a function or lambda, and where it returns.
    fn enter(&mut self) {}
    fn returned(&mut self) {}
    fn leave(&mut self) {}
}

fn is_text(ty: &Type) -> bool {
    matches!(ty.simple(), "String" | "string")
}

/// What an assignment writes to.
pub(crate) enum Target {
    Member(Val, String),
    Index(Val, Vec<Val>),
}

pub(crate) struct Vm<'p> {
    pub prog: &'p Program,
    steps: Cell<u32>,
    /// Where the steps of the current run end, and those of all runs.
    limit: Cell<u32>,
    total: Cell<u32>,
    began: Instant,
    /// Whether a run is going on.
    busy: Cell<bool>,
    /// While routes are set up: the functions that may add some.
    pub adding: RefCell<Option<Adding>>,
    /// Whether what runs has no part in that.
    aside: Cell<bool>,
    stack: RefCell<Vec<*const Func>>,
    /// Functions that ran, so that a root is not run on its own again.
    pub ran: RefCell<HashSet<*const Func>>,
    /// Classes an object was made of.
    pub made: RefCell<HashSet<String>>,
    /// Fields whose first value was worked out.
    pub worked_out: RefCell<HashSet<*const Field>>,
    pub(super) statics: RefCell<HashMap<String, Val>>,
    level: Cell<u32>,
    /// Inside a handler: a function that does not see the request is not run,
    /// its declared result is enough.
    pub shallow: Cell<bool>,
}

impl Val {
    pub fn str(text: &str) -> Self {
        Val::Str(text.to_owned())
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Val::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn is_fn(&self) -> bool {
        matches!(self, Val::Fn(_))
    }

    /// Every alternative of a value.
    pub fn each(&self) -> Vec<Val> {
        match self {
            Val::Any(list) => list.iter().flat_map(Val::each).collect(),
            other => vec![other.clone()],
        }
    }

    /// Every element of a list, or of a value given in its place.
    pub fn items(&self) -> Vec<Val> {
        match self {
            Val::List(list) => list.iter().flat_map(Val::items).collect(),
            Val::Any(list) => list.iter().flat_map(Val::items).collect(),
            Val::Null | Val::Unknown => Vec::new(),
            other => vec![other.clone()],
        }
    }

    /// Text of a string, a number or the last name of a library constant.
    pub fn word(&self) -> Option<String> {
        if spent() {
            return None;
        }
        match self {
            Val::Str(s) => Some(s.clone()),
            Val::Int(n) => Some(n.to_string()),
            Val::Sym(s) if !s.is_call => Some(s.name.clone()),
            // `HttpMethod.valueOf("X")`, `new HttpMethod("X")`.
            Val::Sym(s) if s.args.len() == 1 => s.args[0].1.word(),
            Val::Obj(o) => match o.fields.borrow().get("name") {
                Some(Val::Str(s)) => Some(s.clone()),
                _ => None,
            },
            _ => None,
        }
    }

    /// Whether a framework value or code is inside, so that a call must run.
    fn matters(&self) -> bool {
        match self {
            Val::Fn(_) => true,
            Val::List(v) | Val::Any(v) => v.iter().any(Val::matters),
            Val::Host(..) => self.has_host(),
            _ => false,
        }
    }

    pub fn has_host(&self) -> bool {
        match self {
            // One value of a request is data like any other.
            Val::Host(kind, _) => ![VALUE, MAYBE, BODY].contains(kind),
            Val::List(v) | Val::Any(v) => v.iter().any(Val::has_host),
            _ => false,
        }
    }

    /// The value where the code has made sure that it is not null.
    pub fn present(&self) -> Val {
        match self {
            Val::Host(MAYBE, id) => Val::Host(VALUE, *id),
            Val::Typed(t) if t.nullable => Val::Typed(Type {
                nullable: false,
                ..t.clone()
            }),
            Val::Any(list) => Val::any(
                list.iter()
                    .filter(|v| !matches!(v, Val::Null))
                    .map(Val::present)
                    .collect(),
            ),
            other => other.clone(),
        }
    }

    /// Lists and maps inside each other. Copying the value copies them all.
    fn inner_lists(&self) -> u32 {
        let of = |v: &Val| match v {
            Val::List(_) | Val::Any(_) | Val::Map(_) => v.inner_lists().saturating_add(1),
            _ => 0,
        };
        match self {
            Val::List(list) | Val::Any(list) => list.iter().map(of).fold(0, u32::saturating_add),
            Val::Map(map) => map.iter().map(|(_, v)| of(v)).fold(0, u32::saturating_add),
            _ => 0,
        }
    }

    /// Several possible values as one.
    pub fn any(list: Vec<Val>) -> Val {
        let mut list: Vec<Val> = list
            .into_iter()
            .flat_map(|v| match v {
                Val::Any(inner) => inner,
                other => vec![other],
            })
            .collect();
        if list.len() > MAX_ITEMS {
            return Val::Unknown;
        }
        let known: Vec<Val> = list
            .iter()
            .filter(|v| !matches!(v, Val::Unknown))
            .cloned()
            .collect();
        if !known.is_empty() {
            list = known;
        }
        match list.len() {
            0 => Val::Unknown,
            1 => list.remove(0),
            _ => Val::Any(list),
        }
    }
}

/// The constructor for so many arguments; the ones left out have a default.
fn constructor(class: &Class, count: usize) -> Option<Rc<Func>> {
    let fits = |c: &&Rc<Func>| {
        c.params.len() > count && c.params[count..].iter().all(|p| p.default.is_some())
    };
    let same = class.ctors.iter().find(|c| c.params.len() == count);
    same.or_else(|| class.ctors.iter().find(fits)).cloned()
}

impl<'p> Vm<'p> {
    pub fn new(prog: &'p Program) -> Self {
        Self {
            prog,
            steps: Cell::new(0),
            limit: Cell::new(RUN_STEPS),
            total: Cell::new(MAX_STEPS),
            began: Instant::now(),
            busy: Cell::new(false),
            adding: RefCell::new(None),
            aside: Cell::new(false),
            stack: RefCell::new(Vec::new()),
            ran: RefCell::new(HashSet::new()),
            made: RefCell::new(HashSet::new()),
            worked_out: RefCell::new(HashSet::new()),
            statics: RefCell::new(HashMap::new()),
            level: Cell::new(0),
            shallow: Cell::new(false),
        }
    }

    /// Whether the limit on the work of one run was reached.
    fn exhausted(&self) -> bool {
        self.steps.get() >= self.limit.get()
    }

    /// Whether a function may add routes, as far as that was found out.
    fn adds(&self, func: *const Func) -> bool {
        let adding = self.adding.borrow();
        adding.as_ref().is_none_or(|all| all.funcs.contains(&func))
    }

    /// The same for making an object of a class.
    fn makes(&self, ty: &Type) -> bool {
        let adding = self.adding.borrow();
        let Some(all) = adding.as_ref() else {
            return true;
        };
        self.prog.line(ty).iter().any(|(c, _)| {
            all.classes.contains(&c.fq)
                || c.ctors.iter().any(|f| all.funcs.contains(&Rc::as_ptr(f)))
        })
    }

    /// Run code that may have no part in adding routes: then it gets few steps.
    /// Gives whether they were not enough.
    fn beside(&self, takes_part: bool, work: impl FnOnce()) -> bool {
        if takes_part || self.aside.get() || !self.busy.get() {
            work();
            return false;
        }
        let limit = self.limit.get();
        let own = self.steps.get().saturating_add(ASIDE_STEPS);
        if own >= limit {
            work();
            return false;
        }
        self.limit.set(own);
        self.aside.set(true);
        work();
        self.aside.set(false);
        let cut = self.exhausted();
        self.limit.set(limit);
        cut
    }

    /// The code that sets routes up is done: what comes next has work of its own.
    pub fn refill(&self) {
        self.total.set(self.steps.get().saturating_add(MAX_STEPS));
    }

    pub fn resolve(&self, ty: &Type, frame: &Frame) -> Type {
        let bound = self.bound(frame);
        self.prog.resolve(ty, &frame.scope, &bound)
    }

    /// What the type parameters of the current object stand for.
    fn bound(&self, frame: &Frame) -> Vec<(String, Type)> {
        let mut out = Vec::new();
        for v in frame.this.iter().rev() {
            if let Val::Obj(o) = v {
                for (class, ty) in self.prog.line(&o.ty).iter() {
                    out.extend(Program::bind(class, ty));
                }
            }
        }
        for (name, val) in frame.env.vars.borrow().iter() {
            if let (Some(name), Val::Type(t)) = (name.strip_prefix("<"), val) {
                out.push((name.to_owned(), t.clone()));
            }
        }
        out
    }

    /// Work out the value of an expression that needs no surroundings.
    pub fn constant(&self, e: &Expr, scope: &Scope) -> Val {
        let mut nobody = Nobody;
        self.eval(&mut nobody, &Frame::new(scope.clone(), Vec::new()), e)
    }

    pub fn text(&self, e: &Expr, scope: &Scope) -> Option<String> {
        match self.constant(e, scope) {
            Val::Str(s) => Some(s),
            _ => None,
        }
    }

    /// The type of a value, as far as it is known.
    pub fn type_of(&self, val: &Val) -> Option<Type> {
        match val {
            Val::Bool(_) => Some(Type::plain("boolean")),
            Val::Int(_) => Some(Type::plain("int")),
            Val::Str(_) | Val::Host(VALUE | BODY, _) => Some(Type::plain("String")),
            Val::Host(MAYBE, _) => Some(Type {
                nullable: true,
                ..Type::plain("String")
            }),
            Val::List(list) => Some(Type::array(
                list.iter()
                    .find_map(|v| self.type_of(v))
                    .unwrap_or_default(),
            )),
            Val::Map(fields) => Some(Type {
                name: "{}".to_owned(),
                fields: fields
                    .iter()
                    .map(|(n, v)| (n.clone(), self.type_of(v).unwrap_or_default()))
                    .collect(),
                ..Type::default()
            }),
            Val::Obj(o) => Some(o.ty.clone()),
            Val::Typed(t) => Some(t.clone()),
            Val::Any(list) => {
                let mut known: Vec<Type> = list
                    .iter()
                    .filter(|v| !matches!(v, Val::Null | Val::Int(_)))
                    .filter_map(|v| self.type_of(v))
                    .collect();
                // A plain number has the type of the numbers beside it.
                let number = |t: &Type| is_number(t.simple());
                if list.iter().any(|v| matches!(v, Val::Int(_))) && !known.iter().any(number) {
                    known.push(Type::plain("int"));
                }
                let nullable =
                    known.iter().any(|t| t.nullable) || list.iter().any(|v| matches!(v, Val::Null));
                for t in &mut known {
                    t.nullable = false;
                }
                let mut first = known.first()?.clone();
                if known.iter().any(|t| *t != first) {
                    return None;
                }
                first.nullable = nullable;
                Some(first)
            }
            Val::Sym(s) => builtin::by_name(s).map(Type::plain),
            _ => None,
        }
    }

    // ---- running ----

    /// Run statements; the value of the last one, and whether the block always
    /// leaves the function.
    fn run(&self, host: &mut dyn Host, frame: &Frame, stmts: &[Stmt]) -> (Val, bool) {
        let mut last = Val::Unknown;
        // A local function may be used above its declaration.
        for stmt in stmts {
            if let Stmt::Func(func) = stmt {
                let val = Val::Fn(Rc::new(Closure {
                    code: Code::Func(Rc::clone(func)),
                    frame: frame.clone(),
                }));
                frame.env.put(&func.name, val);
            }
        }
        for stmt in stmts {
            match stmt {
                Stmt::Let { name, ty, value } => {
                    let mut val = match value {
                        Some(e) => self.eval(host, frame, e),
                        None => Val::Unknown,
                    };
                    if let Some(ty) = ty {
                        let ty = self.resolve(ty, frame);
                        val = match val {
                            Val::Unknown => Val::Typed(ty),
                            // `X x = new()`.
                            Val::Sym(s) if s.is_call && s.name.is_empty() => {
                                self.construct(host, frame, &ty, &s.args, s.line)
                            }
                            // A call into a library: its result has the declared type.
                            Val::Sym(ref s)
                                if s.is_call
                                    && (self.is_data(&ty)
                                        || self.prog.class(&ty.name).is_some()) =>
                            {
                                Val::Typed(ty)
                            }
                            other => other,
                        };
                    }
                    frame.env.put(name, val);
                    last = Val::Unknown;
                }
                Stmt::Unpack(names, value) => {
                    let val = self.eval(host, frame, value);
                    for (i, name) in names.iter().enumerate() {
                        let part = match &val {
                            Val::List(list) => list.get(i).cloned().unwrap_or(Val::Unknown),
                            other => self.component(host, other, i),
                        };
                        frame.env.put(name, part);
                    }
                }
                Stmt::Expr(e) => {
                    let (val, ended) = self.flow(host, frame, e);
                    if ended {
                        return (val, true);
                    }
                    last = val;
                }
                Stmt::For(name, ty, over, body) => {
                    let val = self.eval(host, frame, over);
                    let mut inner = frame.clone();
                    let given = ty.as_ref().map(|t| self.resolve(t, frame));
                    for item in self.loop_items(host, &val, given.as_ref()) {
                        inner.env = self.env_below(&frame.env);
                        inner.env.put(name, item);
                        self.run(host, &inner, body);
                    }
                    last = Val::Unknown;
                }
                Stmt::Loop(body) => {
                    self.branches(host, frame, vec![body], false);
                    last = Val::Unknown;
                }
                Stmt::Func(_) => {}
            }
        }
        (last, false)
    }

    /// Whether a declared type says more than the library call that made the value.
    fn is_data(&self, ty: &Type) -> bool {
        let inner = unwrap(ty);
        self.prog.class(&inner.name).is_some()
            || (is_list(inner.simple())
                && inner
                    .args
                    .last()
                    .is_some_and(|a| self.prog.class(&a.name).is_some()))
    }

    fn component(&self, host: &mut dyn Host, val: &Val, i: usize) -> Val {
        let Some(ty) = self.type_of(val) else {
            return Val::Unknown;
        };
        match self.prog.class(&ty.name).and_then(|c| c.fields.get(i)) {
            Some(field) => {
                let name = field.name.clone();
                self.field(host, val, &name, 0)
            }
            None => ty
                .fields
                .get(i)
                .map_or(Val::Unknown, |(_, t)| Val::Typed(t.clone())),
        }
    }

    /// The values a loop goes through.
    pub fn loop_items(&self, host: &mut dyn Host, val: &Val, ty: Option<&Type>) -> Vec<Val> {
        let mut out = match val {
            Val::List(list) => list.clone(),
            Val::Any(list) if list.iter().all(|v| matches!(v, Val::Obj(_))) => list.clone(),
            Val::Map(map) if !self.shallow.get() => collect::pairs_of(map),
            other => {
                let item = ty.cloned().or_else(|| {
                    self.type_of(other).and_then(|t| {
                        let t = unwrap(&t);
                        is_list(t.simple())
                            .then(|| t.args.last().cloned())
                            .flatten()
                    })
                });
                match item {
                    Some(t) => self.instance(host, &t).each(),
                    None => vec![Val::Unknown],
                }
            }
        };
        out.truncate(MAX_ITEMS);
        out
    }

    pub fn eval(&self, host: &mut dyn Host, frame: &Frame, e: &Expr) -> Val {
        self.flow(host, frame, e).0
    }

    /// The value of an expression and whether it always leaves the function.
    fn flow(&self, host: &mut dyn Host, frame: &Frame, e: &Expr) -> (Val, bool) {
        if self.busy.get() {
            return self.step(host, frame, e);
        }
        // One statement whose calls lead through half the program leaves the
        // others their share of the work.
        at(&frame.scope.unit.file, e.line);
        let start = self.steps.get();
        if start < self.total.get() && self.began.elapsed() > MAX_TIME {
            self.total.set(start);
            too_long(&frame.scope.unit.file, e.line);
        }
        self.limit
            .set(start.saturating_add(RUN_STEPS).min(self.total.get()));
        self.busy.set(true);
        let out = self.step(host, frame, e);
        self.busy.set(false);
        // Said once when there is no work left for anything.
        if start < self.total.get() && self.exhausted() {
            too_long(&frame.scope.unit.file, e.line);
        }
        out
    }

    fn step(&self, host: &mut dyn Host, frame: &Frame, e: &Expr) -> (Val, bool) {
        self.steps.set(self.steps.get() + 1);
        if self.exhausted() || too_deep(&frame.scope.unit.file, e.line) {
            return (Val::Unknown, false);
        }
        let val = match &*e.ex {
            Ex::Ret(value) => {
                let val = match value {
                    Some(v) => self.eval(host, frame, v),
                    None => Val::Null,
                };
                frame.rets.borrow_mut().push(val.clone());
                host.returned();
                return (val, true);
            }
            Ex::Throw(value) => {
                let val = self.eval(host, frame, value);
                host.thrown(self, &val, e.line);
                return (Val::Unknown, true);
            }
            Ex::If(test, then, other) => {
                let test = self.eval(host, frame, test);
                return self.branches(
                    host,
                    frame,
                    match test {
                        Val::Bool(true) => vec![then],
                        Val::Bool(false) => vec![other],
                        _ => vec![then, other],
                    },
                    matches!(test, Val::Bool(_)) || !other.is_empty(),
                );
            }
            Ex::Pick(subject, list) => {
                let on = subject.as_ref().map(|s| self.eval(host, frame, s));
                if let Some(one) = self.chosen(host, frame, on.as_ref(), list) {
                    return self.branches(host, frame, vec![&one.body], true);
                }
                let whole = subject.is_none();
                let list = list.iter().map(|b| &b.body).collect();
                return self.branches(host, frame, list, whole);
            }
            Ex::Else(left, right) => {
                let left = self.eval(host, frame, left).present();
                if matches!(
                    left,
                    Val::Str(_) | Val::Int(_) | Val::Bool(_) | Val::Type(_)
                ) {
                    return (left, false);
                }
                host.fork(true);
                self.level.set(self.level.get() + 1);
                let (right, ended) = self.flow(host, frame, right);
                self.level.set(self.level.get() - 1);
                host.branch();
                host.join(false);
                // `x ?: return y` goes on with `x`.
                return match left {
                    Val::Null => (right, ended),
                    _ if ended => (left, false),
                    _ => (Val::any(vec![left, right]), false),
                };
            }
            Ex::Try(body, catches) => {
                host.fork(false);
                let mut inner = frame.clone();
                inner.env = self.env_below(&frame.env);
                let (val, mut all_end) = self.run(host, &inner, body);
                host.tried(!catches.is_empty());
                host.branch();
                let mut vals = if all_end { Vec::new() } else { vec![val] };
                for catch in catches {
                    inner.env = self.env_below(&frame.env);
                    let (val, ended) = self.run(host, &inner, catch);
                    host.branch();
                    if !ended {
                        all_end = false;
                        vals.push(val);
                    }
                }
                host.join(true);
                return (Val::any(vals), all_end);
            }
            Ex::Do(stmts) => {
                let mut inner = frame.clone();
                inner.env = self.env_below(&frame.env);
                return self.run(host, &inner, stmts);
            }
            _ => self.value(host, frame, e),
        };
        // Each step may put a list around the last value: that is work as well.
        self.steps
            .set(self.steps.get().saturating_add(val.inner_lists()));
        (val, false)
    }

    /// The branch that is certainly taken. Only asked while routes are set up.
    fn chosen<'b>(
        &self,
        host: &mut dyn Host,
        frame: &Frame,
        on: Option<&Val>,
        list: &'b [Branch],
    ) -> Option<&'b Branch> {
        let known = on.is_none_or(|v| matches!(v, Val::Str(_) | Val::Int(_) | Val::Bool(_)));
        if self.shallow.get() || !known {
            return None;
        }
        let mut left = None;
        for branch in list {
            let labels = branch.labels.as_ref()?;
            if labels.is_empty() {
                left = Some(branch);
            }
            for label in labels {
                let fits = match (on, self.eval(host, frame, label)) {
                    (Some(Val::Str(a)), Val::Str(b)) => *a == b,
                    (Some(Val::Int(a)), Val::Int(b)) => *a == b,
                    (Some(Val::Bool(a)), Val::Bool(b)) => *a == b,
                    (None, Val::Bool(fits)) => fits,
                    _ => return None,
                };
                if fits {
                    return Some(branch);
                }
            }
        }
        left
    }

    fn branches(
        &self,
        host: &mut dyn Host,
        frame: &Frame,
        list: Vec<&Vec<Stmt>>,
        covers_all: bool,
    ) -> (Val, bool) {
        let mut vals = Vec::new();
        let mut all_end = covers_all && !list.is_empty();
        let several = list.len() > 1 || !covers_all;
        if several {
            host.fork(true);
            self.level.set(self.level.get() + 1);
        }
        for branch in list {
            let mut inner = frame.clone();
            inner.env = self.env_below(&frame.env);
            let (val, ended) = self.run(host, &inner, branch);
            if several {
                host.branch();
            }
            if !ended {
                all_end = false;
                vals.push(val);
            }
        }
        if several {
            self.level.set(self.level.get() - 1);
            host.join(covers_all);
        }
        (Val::any(vals), all_end)
    }

    fn env_below(&self, up: &Rc<Env>) -> Rc<Env> {
        Env::below(up, self.level.get())
    }

    fn args(&self, host: &mut dyn Host, frame: &Frame, args: &[Arg]) -> Args {
        args.iter()
            .map(|a| (a.name.clone(), self.eval(host, frame, &a.value)))
            .collect()
    }

    fn value(&self, host: &mut dyn Host, frame: &Frame, e: &Expr) -> Val {
        let line = e.line;
        match &*e.ex {
            Ex::Str(pieces) => {
                let mut out = String::new();
                let mut known = true;
                for piece in pieces {
                    match piece {
                        Piece::Text(t) => out.push_str(t),
                        Piece::Hole(h) => match self.eval(host, frame, h) {
                            Val::Str(s) => out.push_str(&s),
                            Val::Int(n) => out.push_str(&n.to_string()),
                            other => match self.said(host, &other) {
                                Some(w) => out.push_str(&w),
                                None => known = false,
                            },
                        },
                    }
                }
                if known {
                    Val::Str(out)
                } else {
                    Val::Typed(Type::plain("String"))
                }
            }
            Ex::Int(n) => Val::Int(*n),
            Ex::Float => Val::Typed(Type::plain("double")),
            Ex::Bool(b) => Val::Bool(*b),
            Ex::Null => Val::Null,
            Ex::Name(name) => self.name(host, frame, name, line),
            Ex::This => frame.this.last().cloned().unwrap_or(Val::Unknown),
            Ex::Member(target, name) => {
                let recv = self.eval(host, frame, target);
                self.member(host, &recv, name, line)
            }
            Ex::Call(call) => self.call(host, frame, call, line),
            Ex::Invoke(target, args) => {
                let target = self.eval(host, frame, target);
                let args = self.args(host, frame, args);
                let call = CallIn {
                    recv: Some(&target),
                    name: "invoke",
                    types: &[],
                    args: &args,
                    line,
                };
                match host.call(self, frame, &call) {
                    Some(v) => v,
                    None if frame.scope.unit.is_fsharp() => self.give(host, frame, &target, args),
                    None => self.invoke(host, &target, args),
                }
            }
            Ex::New(new) => self.create(host, frame, new, line),
            Ex::Lambda(l) => Val::Fn(Rc::new(Closure {
                code: Code::Lambda(Rc::clone(l)),
                frame: frame.clone(),
            })),
            Ex::Infix(l, op, r) => {
                let left = self.eval(host, frame, l);
                let right = self.eval(host, frame, r);
                if let Some(v) = host.infix(self, frame, &left, op, &right, line) {
                    return v;
                }
                self.infix(host, frame, left, op, right, line)
            }
            Ex::Index(target, at) => {
                let recv = self.eval(host, frame, target);
                let at: Vec<Val> = at.iter().map(|a| self.eval(host, frame, a)).collect();
                if let Some(v) = host.index(self, &recv, &at, line) {
                    return v;
                }
                match (&recv, at.first()) {
                    (Val::List(list), Some(Val::Int(n))) => usize::try_from(*n)
                        .ok()
                        .and_then(|n| list.get(n).cloned())
                        .unwrap_or(Val::Unknown),
                    (Val::Map(map), Some(Val::Str(key))) => map
                        .iter()
                        .find(|(k, _)| k == key)
                        .map_or(Val::Unknown, |(_, v)| v.clone()),
                    _ => self
                        .type_of(&recv)
                        .and_then(|t| unwrap(&t).args.last().cloned())
                        .map_or(Val::Unknown, Val::Typed),
                }
            }
            Ex::Ref(target, name) => self.reference(host, frame, target.as_ref(), name, line),
            Ex::TypeOf(ty) => {
                let ty = self.resolve(ty, frame);
                // A type parameter nobody has given yet.
                let mut letters = ty.name.chars();
                let open = letters.next() == Some('T')
                    && letters.next().is_none_or(char::is_uppercase)
                    && self.prog.class(&ty.name).is_none();
                if open {
                    Val::Typed(Type::plain("Type"))
                } else {
                    Val::Type(ty)
                }
            }
            Ex::List(list) => Val::List(list.iter().map(|v| self.eval(host, frame, v)).collect()),
            Ex::Object(fields) => {
                let fields: Vec<(String, Val)> = fields
                    .iter()
                    .map(|(n, v)| (n.clone(), self.eval(host, frame, v)))
                    .collect();
                let record = frame
                    .scope
                    .unit
                    .is_fsharp()
                    .then(|| self.record_of(frame, &fields))
                    .flatten();
                record.unwrap_or(Val::Map(fields))
            }
            Ex::Assign(target, op, value) => self.assign(host, frame, target, op, value, line),
            Ex::Cast(value, ty) => {
                let val = self.eval(host, frame, value);
                let mut ty = self.resolve(ty, frame);
                if let Some(v) = host.cast(&val, &ty) {
                    return v;
                }
                match val {
                    // `(int)HttpStatusCode.Created` still names the status.
                    Val::Sym(ref s) if !s.is_call => val,
                    // Text that may be missing stays so.
                    Val::Typed(ref from) if from.nullable && is_text(&ty) => {
                        ty.nullable = true;
                        Val::Typed(ty)
                    }
                    Val::Unknown | Val::Sym(_) | Val::Typed(_) => Val::Typed(ty),
                    other => other,
                }
            }
            Ex::Other(list) => {
                for v in list {
                    self.eval(host, frame, v);
                }
                Val::Unknown
            }
            Ex::If(..)
            | Ex::Pick(..)
            | Ex::Else(..)
            | Ex::Try(..)
            | Ex::Do(_)
            | Ex::Ret(_)
            | Ex::Throw(_) => self.eval(host, frame, e),
        }
    }

    fn infix(
        &self,
        host: &mut dyn Host,
        frame: &Frame,
        left: Val,
        op: &str,
        right: Val,
        line: u32,
    ) -> Val {
        if !self.shallow.get() {
            if let Some(sure) = reflect::decided(&left, op, &right) {
                return Val::Bool(sure);
            }
        }
        match (op, &left, &right) {
            ("+", Val::Str(a), Val::Str(b)) => Val::Str(format!("{a}{b}")),
            ("+", Val::Str(a), Val::Int(b)) => Val::Str(format!("{a}{b}")),
            ("+", Val::Int(a), Val::Str(b)) => Val::Str(format!("{a}{b}")),
            ("+", Val::Int(a), Val::Int(b)) => Val::Int(a.saturating_add(*b)),
            ("+", Val::List(a), Val::List(b)) => {
                Val::List(a.iter().chain(b.iter()).cloned().collect())
            }
            ("+", Val::List(a), b) => {
                let mut out = a.clone();
                out.push((*b).clone());
                Val::List(out)
            }
            ("+", Val::Str(a), Val::Obj(_)) => match self.said(host, &right) {
                Some(b) => Val::Str(format!("{a}{b}")),
                None => Val::Typed(Type::plain("String")),
            },
            ("+", Val::Obj(_), Val::Str(b)) => match self.said(host, &left) {
                Some(a) => Val::Str(format!("{a}{b}")),
                None => Val::Typed(Type::plain("String")),
            },
            ("to", _, _) => Val::List(vec![left, right]),
            ("==" | "!=", Val::Str(a), Val::Str(b)) => Val::Bool((a == b) == (op == "==")),
            (">>", _, _) if frame.scope.unit.is_fsharp() => {
                super::fs_core::composed(&frame.scope, left, right, line)
            }
            (
                "==" | "!=" | "===" | "!==" | "=" | "<>" | "<" | ">" | "<=" | ">=" | "&&" | "||",
                _,
                _,
            ) => Val::Typed(Type::plain("boolean")),
            ("+", Val::Str(_), _) | ("+", _, Val::Str(_)) => Val::Typed(Type::plain("String")),
            ("-" | "*" | "/" | "%" | "+", _, _) => {
                self.type_of(&left).map_or(Val::Unknown, Val::Typed)
            }
            _ => {
                // A Kotlin infix function of the program.
                let args = vec![(None, right)];
                let found = self
                    .prog
                    .functions(op, &frame.scope)
                    .into_iter()
                    .find(|f| f.is("infix"));
                match found {
                    Some(f) => self.call_func(host, &f, Some(left), args),
                    None => Val::Sym(Rc::new(Sym {
                        name: op.to_owned(),
                        recv: Some(left),
                        args,
                        types: Vec::new(),
                        is_call: true,
                        line,
                    })),
                }
            }
        }
    }

    fn assign(
        &self,
        host: &mut dyn Host,
        frame: &Frame,
        target: &Expr,
        op: &str,
        value: &Expr,
        line: u32,
    ) -> Val {
        if op != "=" {
            let left = self.eval(host, frame, target);
            let right = self.eval(host, frame, value);
            // Kotlin: `routes += route`.
            if op == "+=" && !matches!(left, Val::List(_)) {
                let args = vec![(None, right.clone())];
                let named = match right {
                    Val::List(_) => ("addAll", &args),
                    _ => ("add", &args),
                };
                if let Some(v) = self.grown(host, frame, (target, &left), named, line) {
                    return v;
                }
            }
            if let Some(v) = host.infix(self, frame, &left, op, &right, line) {
                return v;
            }
            let val = self.infix(host, frame, left, op.trim_end_matches('='), right, line);
            self.store(host, frame, target, val.clone(), line);
            return val;
        }
        let val = self.eval(host, frame, value);
        self.store(host, frame, target, val.clone(), line);
        val
    }

    pub(super) fn store(
        &self,
        host: &mut dyn Host,
        frame: &Frame,
        target: &Expr,
        val: Val,
        line: u32,
    ) {
        match &*target.ex {
            Ex::Name(name) => {
                if frame.env.set(name, val.clone(), self.level.get()) {
                    return;
                }
                let owner = frame.this.iter().rev().find_map(|v| match v {
                    Val::Obj(o) if self.prog.find_field(&o.ty, name).is_some() => {
                        Some(Rc::clone(o))
                    }
                    _ => None,
                });
                if let Some(o) = owner {
                    o.fields.borrow_mut().insert(name.clone(), val);
                    return;
                }
                let on = frame.this.last().cloned().unwrap_or(Val::Unknown);
                let taken = host.set(self, frame, &Target::Member(on, name.clone()), &val, line);
                if !taken && !self.kept(host, frame, target, &val, line) {
                    frame.env.put(name, val);
                }
            }
            Ex::Member(on, name) => {
                let on = self.eval(host, frame, on);
                if let Val::Obj(o) = &on {
                    o.fields.borrow_mut().insert(name.clone(), val);
                    return;
                }
                if self.keep_static(&on, name, &val) {
                    return;
                }
                host.set(self, frame, &Target::Member(on, name.clone()), &val, line);
            }
            Ex::Index(on, at) => {
                let on = self.eval(host, frame, on);
                let at: Vec<Val> = at.iter().map(|a| self.eval(host, frame, a)).collect();
                if !host.set(self, frame, &Target::Index(on, at), &val, line) {
                    self.kept(host, frame, target, &val, line);
                }
            }
            Ex::Call(_) => {
                self.kept(host, frame, target, &val, line);
            }
            _ => {}
        }
    }

    // ---- names ----

    fn name(&self, host: &mut dyn Host, frame: &Frame, name: &str, line: u32) -> Val {
        if let Some(v) = frame.env.get(name) {
            return v;
        }
        // C#: `T.Map(app)` with a type parameter of the function.
        if frame.scope.unit.tongue == Tongue::CSharp {
            if let Some(v) = frame.env.get(&format!("<{name}")) {
                return v;
            }
        }
        for this in frame.this.iter().rev() {
            match this {
                Val::Obj(o) => {
                    if o.fields.borrow().contains_key(name)
                        || self.prog.find_field(&o.ty, name).is_some()
                    {
                        return self.field(host, this, name, line);
                    }
                }
                Val::Host(..) => {
                    if let Some(v) = host.member(self, this, name, line) {
                        return v;
                    }
                }
                Val::Typed(t) if self.prog.find_field(t, name).is_some() => {
                    return self.field(host, this, name, line);
                }
                _ => {}
            }
        }
        // Constants of the class and of the ones around it.
        let mut around = frame.scope.class.clone();
        while let Some(class) = around {
            if let Some(v) = self.static_member(host, &class, name) {
                return v;
            }
            around = class
                .outer
                .as_ref()
                .and_then(|o| self.prog.class(o))
                .cloned();
        }
        if let Some((unit, _)) = self.prog.top_value(name, &frame.scope) {
            return self.top(host, &unit, name);
        }
        if let Some(class) = self.prog.find_class(name, &frame.scope) {
            return Val::Type(Type::plain(&class.fq));
        }
        if frame.scope.unit.tongue == Tongue::CSharp {
            if let Some(v) = self.method_group(frame, name) {
                return v;
            }
        }
        // `import static a.B.NAME`, `import a.B.Companion.NAME`.
        for import in &frame.scope.unit.imports {
            let owner = if import.all {
                Some(import.path.as_str())
            } else {
                import
                    .path
                    .rsplit_once('.')
                    .filter(|(_, last)| *last == name)
                    .map(|(owner, _)| owner)
            };
            if let Some(class) = owner.and_then(|o| self.prog.class(o)).cloned() {
                if let Some(v) = self.static_member(host, &class, name) {
                    return v;
                }
            }
        }
        // A property that comes from a library parent of the class. F# always
        // names its object.
        if !frame.scope.unit.is_fsharp() {
            for this in frame.this.iter().rev().filter(|v| matches!(v, Val::Obj(_))) {
                if let Some(v) = host.member(self, this, name, line) {
                    return v;
                }
            }
        }
        Val::Sym(Rc::new(Sym {
            name: name.to_owned(),
            recv: None,
            args: Vec::new(),
            types: Vec::new(),
            is_call: false,
            line,
        }))
    }

    /// The value of a top-level field.
    pub fn top(&self, host: &mut dyn Host, unit: &Rc<Unit>, name: &str) -> Val {
        let key = format!("{}#{name}", unit.file);
        if let Some(v) = self.statics.borrow().get(&key) {
            return v.clone();
        }
        let Some(field) = unit.fields.iter().find(|f| f.name == name) else {
            return Val::Unknown;
        };
        self.statics.borrow_mut().insert(key.clone(), Val::Unknown);
        let scope = Scope {
            unit: Rc::clone(unit),
            class: None,
        };
        let before = self.shallow.replace(false);
        let val = self.field_value(host, &Frame::new(scope, Vec::new()), field);
        self.shallow.set(before);
        self.statics.borrow_mut().insert(key, val.clone());
        val
    }

    /// What a plain name stands for in a place.
    pub fn named(&self, host: &mut dyn Host, frame: &Frame, name: &str) -> Val {
        self.name(host, frame, name, 0)
    }

    /// C#: a method named without calling it.
    fn method_group(&self, frame: &Frame, name: &str) -> Option<Val> {
        for this in frame.this.iter().rev() {
            if let Val::Obj(o) = this {
                if let Some((m, _)) = self.prog.find_method(&o.ty, name, 1) {
                    return Some(self.method_value(this, &m));
                }
            }
        }
        let mut at = frame.scope.class.clone();
        while let Some(class) = at {
            let ty = Type::plain(&class.fq);
            if let Some((m, _)) = self.prog.find_method(&ty, name, 1) {
                return Some(self.method_value(&Val::Type(ty), &m));
            }
            at = class
                .outer
                .as_ref()
                .and_then(|o| self.prog.class(o))
                .cloned();
        }
        None
    }

    /// The value a field starts with, or one of its type.
    fn field_value(&self, host: &mut dyn Host, frame: &Frame, field: &Field) -> Val {
        self.worked_out
            .borrow_mut()
            .insert(std::ptr::from_ref(field));
        let mut val = match &field.init {
            Some(e) => self.eval(host, frame, e),
            None => Val::Unknown,
        };
        if let Some(ty) = &field.ty {
            let ty = self.resolve(ty, frame);
            val = match val {
                // A field that starts empty gets its value later.
                Val::Unknown | Val::Null => self.value_of(host, &ty, true),
                Val::Sym(s) if s.is_call && s.name.is_empty() => {
                    self.construct(host, frame, &ty, &s.args, s.line)
                }
                Val::Sym(ref s) if s.is_call && self.is_data(&ty) => Val::Typed(ty),
                other => other,
            };
        }
        val
    }

    /// A static field, an enum constant or a nested class or object.
    fn static_member(&self, host: &mut dyn Host, class: &Rc<Class>, name: &str) -> Option<Val> {
        let key = format!("{}::{name}", class.fq);
        if let Some(v) = self.statics.borrow().get(&key) {
            return Some(v.clone());
        }
        let scope = self.prog.scope_of(class)?;
        let val = if let Some(item) = class.items.iter().find(|i| i.name == name) {
            self.enum_item(host, class, item)
        } else if let Some((at, i, _)) =
            self.prog
                .find_field(&Type::plain(&class.fq), name)
                .filter(|(at, i, _)| {
                    let f = &at.fields[*i];
                    f.is("static") || f.is("const") || at.kind == Kind::Object
                })
        {
            // Held while it is worked out, so that it cannot need itself.
            self.statics.borrow_mut().insert(key.clone(), Val::Unknown);
            let inner = Frame::new(self.prog.scope_of(&at)?, Vec::new());
            self.field_value(host, &inner, &at.fields[i])
        } else if let Some(nested) = self.prog.class(&format!("{}.{name}", class.fq)) {
            Val::Type(Type::plain(&nested.fq))
        } else {
            // A companion's members are used through its class.
            let companion = scope
                .unit
                .classes
                .iter()
                .find(|c| {
                    c.kind == Kind::Object
                        && c.outer.as_deref() == Some(&class.fq)
                        && c.line >= class.line
                        && (c.name == "Companion" || c.field(name).is_some())
                })
                .cloned()?;
            if companion.fq == class.fq || companion.field(name).is_none() {
                return None;
            }
            return self.static_member(host, &companion, name);
        };
        self.statics.borrow_mut().insert(key, val.clone());
        Some(val)
    }

    fn enum_item(&self, host: &mut dyn Host, class: &Rc<Class>, item: &EnumItem) -> Val {
        let obj = Rc::new(Obj {
            class: Rc::clone(class),
            ty: Type::plain(&class.fq),
            fields: RefCell::new(HashMap::new()),
        });
        if let Some(scope) = self.prog.scope_of(class) {
            let frame = Frame::new(scope, Vec::new());
            let args = self.args(host, &frame, &item.args);
            self.fill(host, &obj, args);
        }
        let mut fields = obj.fields.borrow_mut();
        fields
            .entry("name".to_owned())
            .or_insert_with(|| Val::str(&item.name));
        drop(fields);
        Val::Obj(obj)
    }

    /// Read `recv.name`.
    pub fn member(&self, host: &mut dyn Host, recv: &Val, name: &str, line: u32) -> Val {
        if let Some(v) = host.member(self, recv, name, line) {
            return v;
        }
        match recv {
            Val::Type(t) => {
                let class = self.prog.class(&t.name).cloned();
                match class {
                    Some(class) => match name {
                        "entries" if class.kind == Kind::Enum => self.enum_values(host, &class),
                        "INSTANCE" => Val::Type(t.clone()),
                        "java" | "javaObjectType" => recv.clone(),
                        "packageName" => Val::str(&class.pkg),
                        _ => self
                            .static_member(host, &class, name)
                            .or_else(|| {
                                let (m, _) = self
                                    .prog
                                    .find_method(t, name, 1)
                                    .filter(|_| class.tongue == Tongue::CSharp)?;
                                Some(self.method_value(recv, &m))
                            })
                            .or_else(|| reflect::of_type(self, t, name))
                            .unwrap_or(Val::Unknown),
                    },
                    None if matches!(name, "java" | "javaObjectType" | "kotlin") => recv.clone(),
                    None if matches!(name, "Name" | "simpleName") => Val::str(t.simple()),
                    // The class around the statements of a C# program.
                    None if name == "Assembly" && t.name == "Program" => {
                        Val::Host(reflect::ASSEMBLY, 0)
                    }
                    None => self.symbol(recv, name, line),
                }
            }
            Val::Obj(_) | Val::Typed(_) => self.field(host, recv, name, line),
            Val::Map(map) => {
                let part = map.iter().find(|(n, _)| n == name).map(|(_, v)| v.clone());
                let own = || {
                    let known = !self.shallow.get();
                    known.then(|| collect::property(recv, name)).flatten()
                };
                part.or_else(own).unwrap_or(Val::Unknown)
            }
            Val::List(_) if !self.shallow.get() => {
                collect::property(recv, name).unwrap_or(Val::Unknown)
            }
            Val::Any(list) => Val::any(
                list.iter()
                    .map(|v| self.member(host, v, name, line))
                    .collect(),
            ),
            Val::Sym(_) => self.symbol(recv, name, line),
            Val::List(_) if matches!(name, "size" | "Count" | "Length") => {
                Val::Typed(Type::plain("int"))
            }
            Val::Str(_) if matches!(name, "length" | "Length") => Val::Typed(Type::plain("int")),
            Val::Fn(_) | Val::Host(..) => reflect::member(self, recv, name).unwrap_or(Val::Unknown),
            _ => Val::Unknown,
        }
    }

    /// What the class below hands to a parameter of a parent's constructor, for an
    /// object that injection made: no constructor ran.
    fn handed(
        &self,
        host: &mut dyn Host,
        this: &Val,
        parent: &Rc<Class>,
        name: &str,
    ) -> Option<Val> {
        let Val::Obj(o) = this else { return None };
        let line = self.prog.line(&o.ty);
        let at = line.iter().position(|(c, _)| c.fq == parent.fq)?;
        let below = line[..at].iter().rev().find(|(c, _)| {
            let scope = self.prog.scope_of(c);
            scope.is_some_and(|s| {
                let mut all = c.parents.iter();
                all.any(|p| {
                    self.prog
                        .parent_class(c, p, &s)
                        .is_some_and(|p| p.fq == parent.fq)
                })
            })
        });
        let (below, _) = below?;
        let place = |params: &[Param]| params.iter().position(|p| p.name == name);
        let i = parent.ctors.iter().find_map(|c| place(&c.params));
        let i = i.or_else(|| {
            let mut given = parent.fields.iter().filter(|f| f.param);
            given.position(|f| f.name == name)
        })?;
        let args = &below.super_args;
        let arg = args
            .iter()
            .find(|a| a.name.as_deref() == Some(name))
            .or_else(|| args.get(i).filter(|a| a.name.is_none()))?;
        let frame = Frame::new(self.prog.scope_of(below)?, vec![this.clone()]);
        Some(self.eval(host, &frame, &arg.value))
    }

    fn symbol(&self, recv: &Val, name: &str, line: u32) -> Val {
        Val::Sym(Rc::new(Sym {
            name: name.to_owned(),
            recv: Some(recv.clone()),
            args: Vec::new(),
            types: Vec::new(),
            is_call: false,
            line,
        }))
    }

    fn enum_values(&self, host: &mut dyn Host, class: &Rc<Class>) -> Val {
        Val::List(
            class
                .items
                .iter()
                .map(|i| {
                    self.static_member(host, class, &i.name)
                        .unwrap_or(Val::Unknown)
                })
                .collect(),
        )
    }

    /// A field or property of an object or of a value known by its type.
    pub fn field(&self, host: &mut dyn Host, recv: &Val, name: &str, _line: u32) -> Val {
        let ty = match recv {
            Val::Obj(o) => {
                if let Some(v) = o.fields.borrow().get(name) {
                    return v.clone();
                }
                o.ty.clone()
            }
            Val::Typed(t) => t.clone(),
            _ => return Val::Unknown,
        };
        if let Some((class, i, at)) = self.prog.find_field(&ty, name) {
            let field = &class.fields[i];
            if let Val::Obj(o) = recv {
                let Some(scope) = self.prog.scope_of(&class) else {
                    return Val::Unknown;
                };
                o.fields.borrow_mut().insert(name.to_owned(), Val::Unknown);
                let frame = Frame::new(scope, vec![recv.clone()]);
                let handed = match field.param && field.init.is_none() {
                    true => self.handed(host, recv, &class, name),
                    false => None,
                };
                let val = match handed {
                    Some(val) => val,
                    None => self.field_value(host, &frame, field),
                };
                o.fields.borrow_mut().insert(name.to_owned(), val.clone());
                return val;
            }
            let Some(of) = &field.ty else {
                return Val::Unknown;
            };
            let Some(scope) = self.prog.scope_of(&class) else {
                return Val::Unknown;
            };
            return Val::Typed(self.prog.resolve(of, &scope, &Program::bind(&class, &at)));
        }
        if let Some((_, t)) = ty.fields.iter().find(|(n, _)| n == name) {
            return Val::Typed(t.clone());
        }
        // Kotlin reads a Java getter as a property.
        let mut chars = name.chars();
        let getter: String = match chars.next() {
            Some(c) => format!("get{}{}", c.to_uppercase(), chars.as_str()),
            None => return Val::Unknown,
        };
        if let Some((m, at)) = self.prog.find_method(&ty, &getter, 0) {
            return self.result_type(&m, &at).map_or(Val::Unknown, Val::Typed);
        }
        if let Some((m, _)) = self.prog.find_method(&ty, name, 1) {
            if self
                .prog
                .class(&ty.name)
                .is_some_and(|c| c.tongue == Tongue::CSharp)
            {
                return self.method_value(recv, &m);
            }
        }
        builtin::member(self, &ty, name)
    }

    /// The declared result of a method, resolved for the object it is called on.
    pub fn result_type(&self, func: &Func, on: &Type) -> Option<Type> {
        let scope = self.prog.func_scope(func)?;
        let bound = match self.prog.class(&on.name) {
            Some(class) => Program::bind(class, on),
            None => Vec::new(),
        };
        func.ret
            .as_ref()
            .map(|t| self.prog.resolve(t, &scope, &bound))
    }

    fn reference(
        &self,
        host: &mut dyn Host,
        frame: &Frame,
        target: Option<&Expr>,
        name: &str,
        line: u32,
    ) -> Val {
        let Some(target) = target else {
            for this in frame.this.iter().rev() {
                if let Val::Obj(o) = this {
                    if let Some((m, _)) = self.prog.find_method(&o.ty, name, 1) {
                        return self.method_value(this, &m);
                    }
                }
            }
            return match self.prog.functions(name, &frame.scope).first() {
                Some(f) => self.func_value(f),
                None => match self.prog.find_class(name, &frame.scope) {
                    Some(c) => Val::Type(Type::plain(&c.fq)),
                    None => self.symbol(&Val::Unknown, name, line),
                },
            };
        };
        let on = self.eval(host, frame, target);
        let mut out = Vec::new();
        for v in on.each() {
            let ty = match &v {
                Val::Type(t) => {
                    if name == "new" {
                        out.push(v.clone());
                        continue;
                    }
                    t.clone()
                }
                Val::Obj(o) => o.ty.clone(),
                Val::Typed(t) => t.clone(),
                _ => {
                    out.push(self.symbol(&v, name, line));
                    continue;
                }
            };
            match self.prog.find_method(&ty, name, 1) {
                Some((m, _)) => {
                    let this = match &v {
                        Val::Type(_) if m.is("static") => v.clone(),
                        Val::Type(_) | Val::Typed(_) => self.instance(host, &ty),
                        _ => v.clone(),
                    };
                    out.push(self.method_value(&this, &m));
                }
                None => {
                    // A property reference, or a method of a library parent.
                    let val = self.member(host, &v, name, line);
                    out.push(match val {
                        Val::Unknown => self.symbol(&v, name, line),
                        other => other,
                    });
                }
            }
        }
        Val::any(out)
    }

    /// A method bound to its object.
    pub fn method_value(&self, on: &Val, func: &Rc<Func>) -> Val {
        match self.prog.func_scope(func) {
            Some(scope) => Val::Fn(Rc::new(Closure {
                code: Code::Func(Rc::clone(func)),
                frame: Frame::new(scope, vec![on.clone()]),
            })),
            None => Val::Unknown,
        }
    }

    pub fn func_value(&self, func: &Rc<Func>) -> Val {
        match self.prog.func_scope(func) {
            Some(scope) => Val::Fn(Rc::new(Closure {
                code: Code::Func(Rc::clone(func)),
                frame: Frame::new(scope, Vec::new()),
            })),
            None => Val::Unknown,
        }
    }

    // ---- calls ----

    fn call(&self, host: &mut dyn Host, frame: &Frame, call: &Call, line: u32) -> Val {
        let recv = call.recv.as_ref().map(|r| self.eval(host, frame, r));
        // Alternatives of the receiver each get the call.
        if let Some(Val::Any(list)) = &recv {
            if list.len() <= 60 {
                let args = self.args(host, frame, &call.args);
                let vals = list
                    .iter()
                    .map(|v| self.call_on(host, frame, Some(v), call, &args, line))
                    .collect();
                return Val::any(vals);
            }
        }
        let args = self.args(host, frame, &call.args);
        if let (Some(target), Some(on)) = (&call.recv, &recv) {
            let named = (call.name.as_str(), &args);
            if let Some(v) = self.grown(host, frame, (target, on), named, line) {
                return v;
            }
        }
        self.call_on(host, frame, recv.as_ref(), call, &args, line)
    }

    fn call_on(
        &self,
        host: &mut dyn Host,
        frame: &Frame,
        recv: Option<&Val>,
        call: &Call,
        args: &Args,
        line: u32,
    ) -> Val {
        let name = call.name.as_str();
        let types: Vec<Type> = call.types.iter().map(|t| self.resolve(t, frame)).collect();
        let fsharp = frame.scope.unit.is_fsharp();
        if fsharp {
            let seen = CallIn {
                recv,
                name,
                types: &types,
                args,
                line,
            };
            if let Some(v) = self.own_call(host, frame, &seen) {
                return v;
            }
        }
        // A lambda held in a variable or parameter.
        if recv.is_none() {
            match frame.env.get(name) {
                Some(v @ (Val::Fn(_) | Val::Any(_))) => {
                    return self.invoke_here(host, frame, &v, args.clone());
                }
                Some(v @ Val::Obj(_)) => return self.invoke(host, &v, args.clone()),
                _ => {}
            }
        }
        let seen = CallIn {
            recv,
            name,
            types: &types,
            args,
            line,
        };
        if let Some(v) = host.call(self, frame, &seen) {
            return v;
        }
        match recv {
            None => {
                for this in frame.this.iter().rev() {
                    let ty = match this {
                        Val::Obj(o) => o.ty.clone(),
                        Val::Type(t) | Val::Typed(t) => t.clone(),
                        _ => continue,
                    };
                    if let Some((m, at)) = self.prog.find_method(&ty, name, args.len()) {
                        // `with(boats) { register() }` where the class has
                        // `fun Route.register()`: the route is further out.
                        let is_other = |v: &&Val| match (*v, this) {
                            (Val::Obj(a), Val::Obj(b)) => !Rc::ptr_eq(a, b),
                            (v, this) => !std::ptr::eq(v, this),
                        };
                        let outer = m
                            .receiver
                            .as_ref()
                            .and_then(|_| frame.this.iter().rev().find(is_other));
                        if let Some(outer) = outer {
                            let on = vec![this.clone(), outer.clone()];
                            let declared = self.result_type(&m, &at);
                            return self.apply(host, &m, on, args.clone(), &types, declared);
                        }
                        return self.call_method(host, &m, this, &at, args.clone(), &types);
                    }
                    if let Some((v, on)) = self.held(host, this, name, args) {
                        return match on {
                            true => self.invoke_with(host, &v, args.clone()),
                            false => self.invoke_here(host, frame, &v, args.clone()),
                        };
                    }
                }
                if let Some(class) = &frame.scope.class {
                    let mut at = Some(Rc::clone(class));
                    while let Some(c) = at {
                        let ty = Type::plain(&c.fq);
                        if let Some((m, on)) = self.prog.find_method(&ty, name, args.len()) {
                            return self.call_method(
                                host,
                                &m,
                                &Val::Type(ty),
                                &on,
                                args.clone(),
                                &types,
                            );
                        }
                        at = c.outer.as_ref().and_then(|o| self.prog.class(o)).cloned();
                    }
                }
                let found = self.pick(
                    self.prog.functions(name, &frame.scope),
                    args.len(),
                    None,
                    frame,
                );
                if let Some(f) = found {
                    let this = f.receiver.as_ref().and_then(|_| frame.this.last().cloned());
                    return self.call_func_typed(host, &f, this, args.clone(), &types);
                }
                let called = Type::of(name, types.clone());
                if let Some(class) = self.prog.type_class(&called, &frame.scope) {
                    let ty = Type::of(&class.fq, types);
                    return self.construct(host, frame, &ty, args, line);
                }
                if let Some(v) = self.imported_static(host, frame, name, args, &types) {
                    return v;
                }
            }
            Some(on) => {
                let ty = match on {
                    Val::Obj(o) => Some(o.ty.clone()),
                    Val::Type(t) | Val::Typed(t) => Some(t.clone()),
                    _ => None,
                };
                if let Some(ty) = &ty {
                    if let (Val::Type(_), Some(class)) = (on, self.prog.class(&ty.name).cloned()) {
                        if class.kind == Kind::Enum && name == "values" {
                            return self.enum_values(host, &class);
                        }
                        // A method of the companion object.
                        if class.method(name).is_none() {
                            let inner = format!("{}.Companion", class.fq);
                            if let Some(c) = self.prog.class(&inner).cloned() {
                                let at = Type::plain(&c.fq);
                                if let Some((m, at)) = self.prog.find_method(&at, name, args.len())
                                {
                                    let this = Val::Type(at.clone());
                                    return self.call_method(
                                        host,
                                        &m,
                                        &this,
                                        &at,
                                        args.clone(),
                                        &types,
                                    );
                                }
                            }
                        }
                    }
                    if let Some((m, at)) = self.prog.find_method(ty, name, args.len()) {
                        return self.dispatch(host, &m, on, &at, args, &types);
                    }
                    if let Some((v, on)) = self.held(host, on, name, args) {
                        return match on {
                            true => self.invoke_with(host, &v, args.clone()),
                            false => self.invoke(host, &v, args.clone()),
                        };
                    }
                }
                let found = self.pick(
                    self.prog
                        .functions(name, &frame.scope)
                        .into_iter()
                        .filter(|f| {
                            f.receiver.is_some()
                                || f.params
                                    .first()
                                    .is_some_and(|p| p.mods.iter().any(|m| m == "this"))
                        })
                        .collect(),
                    args.len(),
                    Some(on),
                    frame,
                );
                if let Some(f) = found {
                    return self.call_func_typed(host, &f, Some(on.clone()), args.clone(), &types);
                }
            }
        }
        // `fun Context.boatId() = pathParam("id")`: a method of the receiver.
        if recv.is_none() {
            for this in frame.this.iter().rev() {
                if !matches!(this, Val::Host(..)) {
                    continue;
                }
                let on = CallIn {
                    recv: Some(this),
                    name,
                    types: &types,
                    args,
                    line,
                };
                if let Some(v) = host.call(self, frame, &on) {
                    return v;
                }
            }
        }
        if fsharp {
            if let Some(v) = self.library(host, frame, &seen) {
                return v;
            }
        }
        if let Some(v) = builtin::call(self, host, frame, &seen) {
            return v;
        }
        if let Some(v) = self.callbacks(host, &seen) {
            return v;
        }
        Val::Sym(Rc::new(Sym {
            name: name.to_owned(),
            recv: recv.cloned(),
            args: args.clone(),
            types,
            is_call: true,
            line,
        }))
    }

    /// Code an object holds in a field, and whether the first argument is its
    /// receiver: `val routes: Router.() -> Unit` is called as `routes(router)` too.
    fn held(
        &self,
        host: &mut dyn Host,
        this: &Val,
        name: &str,
        args: &Args,
    ) -> Option<(Val, bool)> {
        let Val::Obj(o) = this else { return None };
        let known = o.fields.borrow().get(name).cloned();
        let ty = self
            .prog
            .find_field(&o.ty, name)
            .and_then(|(class, i, _)| class.fields[i].ty.clone());
        let ty = ty.filter(|t| t.name.starts_with("fn"));
        let val = match known {
            Some(v) => v,
            None if ty.is_some() => self.field(host, this, name, 0),
            None => return None,
        };
        // The receiver and the result are among the parts of the type.
        let on = ty.is_some_and(|t| t.name == "fn." && args.len() + 1 == t.args.len());
        matches!(val, Val::Fn(_)).then_some((val, on))
    }

    fn invoke_with(&self, host: &mut dyn Host, target: &Val, mut args: Args) -> Val {
        let (_, on) = args.remove(0);
        self.invoke_on(host, target, on, args)
    }

    /// A library function that takes code runs it, some time and perhaps never.
    fn callbacks(&self, host: &mut dyn Host, call: &CallIn<'_>) -> Option<Val> {
        const GIVES: &[&str] = &[
            "map",
            "flatMap",
            "thenApply",
            "thenApplyAsync",
            "thenCompose",
            "thenComposeAsync",
            "compose",
            "chain",
            "transform",
            "transformToUni",
            "let",
            "run",
            "fold",
            "mapCatching",
            "then",
            "use",
            "Select",
            "Match",
            "Map",
            "Bind",
            "ContinueWith",
            "flatMapCompletable",
            "executeBlocking",
            "supplyAsync",
            "Run",
            "call",
            "handle",
            "mapNotNull",
            "andThen",
            "concatMap",
            "switchMap",
            "submit",
            "executeAsync",
            "ExecuteAsync",
            "inTransaction",
            "withTransaction",
            "useTransaction",
            "execute",
            "defer",
            "fromCallable",
            "bracket",
        ];
        const INSTEAD: &[&str] = &[
            "switchIfEmpty",
            "orElse",
            "orElseGet",
            "onErrorResume",
            "defaultIfEmpty",
            "onErrorReturn",
            "getOrElse",
            "recover",
            "recoverCatching",
            "or",
            "exceptionally",
            "onFailure",
            "otherwise",
            "onErrorMap",
            "ifEmpty",
            "recoverWithItem",
            "recoverWithUni",
        ];
        let runs = |v: &Val| {
            v.is_fn()
                || matches!(v, Val::Sym(s) if !s.is_call && matches!(s.recv, Some(Val::Host(..))))
        };
        if !call.args.iter().any(|(_, v)| runs(v)) {
            if INSTEAD.contains(&call.name) && call.args.len() == 1 {
                return Some(Val::any(vec![call.recv?.clone(), call.arg(0)?.clone()]));
            }
            return None;
        }
        let mut given = Vec::new();
        let gives = GIVES.contains(&call.name);
        for (_, v) in call.args.iter().filter(|(_, v)| runs(v)) {
            host.fork(true);
            self.level.set(self.level.get() + 1);
            // `mono.flatMap(order -> ...)` hands on what is inside.
            let inner = match call.recv {
                Some(Val::Typed(t)) if gives => Val::Typed(unwrap(t)),
                Some(v @ Val::Host(VALUE | MAYBE | BODY, _)) if gives => v.present(),
                _ => Val::Unknown,
            };
            given.push(self.invoke(host, v, vec![(None, inner)]));
            self.level.set(self.level.get() - 1);
            host.branch();
            host.join(false);
        }
        if gives {
            Some(Val::any(given))
        } else if INSTEAD.contains(&call.name) {
            given.insert(0, call.recv.cloned().unwrap_or(Val::Unknown));
            Some(Val::any(given))
        } else {
            None
        }
    }

    /// Functions whose parameters fit the arguments; a receiver has to fit too.
    fn pick(
        &self,
        list: Vec<Rc<Func>>,
        args: usize,
        on: Option<&Val>,
        frame: &Frame,
    ) -> Option<Rc<Func>> {
        let extra = |f: &Func| {
            usize::from(
                on.is_some()
                    && f.receiver.is_none()
                    && f.params
                        .first()
                        .is_some_and(|p| p.mods.iter().any(|m| m == "this")),
            )
        };
        let fits = |f: &Rc<Func>| {
            let given = args + extra(f);
            let needed = f
                .params
                .iter()
                .filter(|p| {
                    p.default.is_none() && !p.mods.iter().any(|m| m == "vararg" || m == "params")
                })
                .count();
            let open = f
                .params
                .last()
                .is_some_and(|p| p.mods.iter().any(|m| m == "vararg" || m == "params"));
            given >= needed && (open || given <= f.params.len())
        };
        let on_type = on.and_then(|v| self.type_of(v));
        let suits = |f: &Rc<Func>| {
            let wanted = f.receiver.clone().or_else(|| {
                f.params
                    .first()
                    .filter(|_| on.is_some())
                    .and_then(|p| p.ty.clone())
            });
            match (&wanted, &on_type) {
                (Some(w), Some(t)) => {
                    let w = match self.prog.func_scope(f) {
                        Some(s) => self.prog.resolve(w, &s, &[]),
                        None => w.clone(),
                    };
                    w.simple() == t.simple()
                        || f.generics.contains(&w.name)
                        || self.prog.line(t).iter().any(|(c, _)| c.fq == w.name)
                        || matches!(w.simple(), "Any" | "object")
                }
                _ => true,
            }
        };
        let own = |f: &Rc<Func>| *f.file == *frame.scope.unit.file;
        let good: Vec<Rc<Func>> = list.into_iter().filter(|f| fits(f) && suits(f)).collect();
        good.iter()
            .find(|f| own(f))
            .or_else(|| good.first())
            .cloned()
    }

    fn imported_static(
        &self,
        host: &mut dyn Host,
        frame: &Frame,
        name: &str,
        args: &Args,
        types: &[Type],
    ) -> Option<Val> {
        for import in &frame.scope.unit.imports {
            let owner = if import.all {
                import.path.as_str()
            } else {
                match import.path.rsplit_once('.') {
                    Some((owner, last)) if last == name => owner,
                    _ => continue,
                }
            };
            if self.prog.class(owner).is_none() {
                continue;
            }
            let ty = Type::plain(owner);
            if let Some((m, at)) = self.prog.find_method(&ty, name, args.len()) {
                return Some(self.call_method(host, &m, &Val::Type(ty), &at, args.clone(), types));
            }
        }
        None
    }

    /// Call a method, on every implementation when it is abstract.
    fn dispatch(
        &self,
        host: &mut dyn Host,
        func: &Rc<Func>,
        on: &Val,
        at: &Type,
        args: &Args,
        types: &[Type],
    ) -> Val {
        if func.body.is_none() {
            let must = args.iter().any(|(_, v)| v.matters()) || on.matters();
            if !must {
                for class in self.prog.subclasses(&at.name) {
                    if let Some(m) = class.method(&func.name).filter(|m| m.body.is_some()) {
                        host.skipped(self, m, &Type::plain(&class.fq));
                    }
                }
                return self.result_type(func, at).map_or(Val::Unknown, Val::Typed);
            }
            let made: Vec<Val> = self
                .prog
                .subclasses(&at.name)
                .iter()
                .filter(|c| !c.is_abstract())
                .map(|c| Val::Obj(self.injected(c, Type::plain(&c.fq))))
                .collect();
            let vals = made
                .iter()
                .filter_map(|v| {
                    let ty = self.type_of(v)?;
                    let (m, at) = self.prog.find_method(&ty, &func.name, args.len())?;
                    m.body.as_ref()?;
                    Some(self.call_method(host, &m, v, &at, args.clone(), types))
                })
                .collect();
            return Val::any(vals);
        }
        self.call_method(host, func, on, at, args.clone(), types)
    }

    pub(super) fn call_method(
        &self,
        host: &mut dyn Host,
        func: &Rc<Func>,
        on: &Val,
        at: &Type,
        args: Args,
        types: &[Type],
    ) -> Val {
        // A value of a known type still has the fields of its class.
        let this = match on {
            Val::Typed(t) => match self.prog.class(&t.name) {
                Some(c) => Val::Obj(self.injected(&Rc::clone(c), t.clone())),
                None => on.clone(),
            },
            _ => on.clone(),
        };
        let declared = self.result_type(func, at);
        self.apply(host, func, vec![this], args, types, declared)
    }

    pub fn call_func(
        &self,
        host: &mut dyn Host,
        func: &Rc<Func>,
        on: Option<Val>,
        args: Args,
    ) -> Val {
        self.call_func_typed(host, func, on, args, &[])
    }

    fn call_func_typed(
        &self,
        host: &mut dyn Host,
        func: &Rc<Func>,
        on: Option<Val>,
        mut args: Args,
        types: &[Type],
    ) -> Val {
        let mut this = Vec::new();
        if let Some(on) = on {
            let extends = func
                .params
                .first()
                .is_some_and(|p| p.mods.iter().any(|m| m == "this"));
            if func.receiver.is_some() || !extends {
                this.push(on);
            } else {
                // C#: the receiver is the first parameter.
                args.insert(0, (None, on));
            }
        }
        let declared = self.result_type(func, &Type::default());
        self.apply(host, func, this, args, types, declared)
    }

    fn apply(
        &self,
        host: &mut dyn Host,
        func: &Rc<Func>,
        this: Vec<Val>,
        args: Args,
        types: &[Type],
        declared: Option<Type>,
    ) -> Val {
        let typed = |d: &Option<Type>| declared_value(d.as_ref());
        let sees_host = args.iter().any(|(_, v)| v.matters()) || this.iter().any(Val::has_host);
        if self.shallow.get() && !sees_host && declared.is_some() {
            if func.body.is_some() {
                let on = this
                    .first()
                    .and_then(|v| self.type_of(v))
                    .unwrap_or_default();
                host.skipped(self, func, &on);
            }
            return typed(&declared);
        }
        self.execute(host, func, this, args, types, declared)
    }

    /// Run a function whatever its arguments are.
    pub fn execute(
        &self,
        host: &mut dyn Host,
        func: &Rc<Func>,
        this: Vec<Val>,
        args: Args,
        types: &[Type],
        declared: Option<Type>,
    ) -> Val {
        let typed = |d: &Option<Type>| declared_value(d.as_ref());
        let Some(body) = &func.body else {
            return typed(&declared);
        };
        let key = Rc::as_ptr(func);
        let again = self.stack.borrow().iter().filter(|f| **f == key).count();
        if again > 1 || self.stack.borrow().len() > MAX_DEPTH {
            return typed(&declared);
        }
        let Some(scope) = self.prog.func_scope(func) else {
            return typed(&declared);
        };
        let mut frame = Frame::new(scope, this);
        frame.env = Rc::new(Env {
            vars: RefCell::default(),
            up: None,
            level: self.level.get(),
        });
        for (name, ty) in func.generics.iter().zip(types) {
            frame.env.put(&format!("<{name}"), Val::Type(ty.clone()));
        }
        self.bind(host, &frame, &func.params, args);
        self.ran.borrow_mut().insert(key);
        self.stack.borrow_mut().push(key);
        host.enter();
        let sees = frame.this.iter().any(Val::has_host)
            || frame.env.vars.borrow().values().any(Val::matters);
        let cut = self.beside(sees || self.adds(key), || {
            self.run(host, &frame, body);
        });
        host.leave();
        self.stack.borrow_mut().pop();
        if cut {
            return typed(&declared);
        }
        let rets = frame.rets.take();
        let val = Val::any(rets);
        match val {
            Val::Unknown | Val::Null => typed(&declared),
            // A library call: what the method says it returns is more useful.
            Val::Sym(ref s) if s.is_call && declared.as_ref().is_some_and(|d| self.is_data(d)) => {
                typed(&declared)
            }
            other => other,
        }
    }

    /// Give parameters their arguments, by name, by position or from a default.
    fn bind(&self, host: &mut dyn Host, frame: &Frame, params: &[Param], args: Args) {
        let mut placed: Vec<Option<Val>> = vec![None; params.len()];
        let mut rest = Vec::new();
        for (name, val) in args {
            let at = name
                .as_ref()
                .and_then(|n| params.iter().position(|p| p.name == *n));
            match at {
                Some(i) => placed[i] = Some(val),
                None => rest.push(val),
            }
        }
        let count = rest.len();
        let mut rest = rest.into_iter().peekable();
        let last = params.len().saturating_sub(1);
        // A trailing lambda goes to the last parameter although others are left out.
        let open: usize = placed.iter().filter(|p| p.is_none()).count();
        for (i, param) in params.iter().enumerate() {
            if placed[i].is_some() {
                continue;
            }
            if param.mods.iter().any(|m| m == "vararg" || m == "params") {
                let mut all: Vec<Val> = rest.by_ref().collect();
                if let [Val::List(list)] = all.as_slice() {
                    all = list.clone();
                }
                placed[i] = Some(Val::List(all));
                continue;
            }
            let hold = i < last
                && param.default.is_some()
                && count < open
                && rest.peek().is_some_and(Val::is_fn)
                && !param.ty.as_ref().is_some_and(|t| t.name.starts_with("fn"));
            if !hold {
                placed[i] = rest.next();
            }
        }
        for (param, val) in params.iter().zip(placed) {
            let ty = param.ty.as_ref().map(|t| self.resolve(t, frame));
            let val = match (val, &param.default) {
                (Some(Val::Unknown), _) | (None, None) => match &ty {
                    Some(t) => self.instance(host, t),
                    None => Val::Unknown,
                },
                (Some(Val::Sym(s)), _)
                    if s.is_call && ty.as_ref().is_some_and(|t| self.is_data(t)) =>
                {
                    ty.map_or(Val::Unknown, Val::Typed)
                }
                (Some(v), _) => v,
                (None, Some(default)) => self.eval(host, frame, default),
            };
            frame.env.put(&param.name, val);
        }
    }

    /// Call a value: a lambda, a method reference, a class or an object with one
    /// obvious method.
    pub fn invoke(&self, host: &mut dyn Host, target: &Val, args: Args) -> Val {
        match target {
            Val::Fn(c) => self.enter(host, c, args, None),
            Val::Any(list) => Val::any(
                list.iter()
                    .map(|v| self.invoke(host, v, args.clone()))
                    .collect(),
            ),
            Val::Type(t) => {
                let unit = self.prog.class(&t.name).and_then(|c| self.prog.scope_of(c));
                match unit {
                    Some(scope) => {
                        self.construct(host, &Frame::new(scope, Vec::new()), t, &args, 0)
                    }
                    None => Val::Typed(t.clone()),
                }
            }
            Val::Obj(o) => {
                const NAMES: &[&str] = &[
                    "handle", "invoke", "apply", "accept", "call", "execute", "Invoke", "run",
                    "get",
                ];
                let found = NAMES
                    .iter()
                    .find_map(|n| self.prog.find_method(&o.ty, n, args.len()))
                    .or_else(|| {
                        let own: Vec<_> = o
                            .class
                            .methods
                            .iter()
                            .filter(|m| !m.is("private"))
                            .collect();
                        match own.as_slice() {
                            [only] => Some((Rc::clone(only), o.ty.clone())),
                            _ => None,
                        }
                    });
                match found {
                    Some((m, at)) => self.call_method(host, &m, target, &at, args, &[]),
                    None => Val::Unknown,
                }
            }
            // `ctx::json`: a method of something the framework reader made.
            Val::Sym(s) if !s.is_call => {
                if let Some(v) = self.unbound(host, s, &args) {
                    return v;
                }
                let (Some(recv), Some(unit)) = (&s.recv, self.prog.units.first()) else {
                    return Val::Unknown;
                };
                let frame = Frame::new(
                    Scope {
                        unit: Rc::clone(unit),
                        class: None,
                    },
                    Vec::new(),
                );
                let call = CallIn {
                    recv: Some(recv),
                    name: &s.name,
                    types: &[],
                    args: &args,
                    line: s.line,
                };
                host.call(self, &frame, &call)
                    .or_else(|| reflect::call(self, host, &call))
                    .unwrap_or(Val::Unknown)
            }
            _ => Val::Unknown,
        }
    }

    /// Call a lambda from code whose receivers it should see as well: Kotlin's
    /// `block()` inside a builder function.
    fn invoke_here(&self, host: &mut dyn Host, frame: &Frame, target: &Val, args: Args) -> Val {
        match target {
            Val::Fn(c) if matches!(c.code, Code::Lambda(_)) => {
                let on = frame
                    .this
                    .last()
                    .filter(|v| matches!(v, Val::Host(..)))
                    .cloned();
                self.enter(host, c, args, on)
            }
            _ => self.invoke(host, target, args),
        }
    }

    /// Call a lambda with a receiver.
    pub fn invoke_on(&self, host: &mut dyn Host, target: &Val, on: Val, args: Args) -> Val {
        match target {
            Val::Fn(c) => match &c.code {
                Code::Lambda(_) => self.enter(host, c, args, Some(on)),
                // `install(Module::configure)`: the receiver of an extension.
                Code::Func(f) if f.receiver.is_some() => self.call_func(host, f, Some(on), args),
                Code::Func(f) => {
                    let mut args = args;
                    if args.is_empty() && !f.params.is_empty() {
                        args.push((None, on));
                    }
                    self.enter(host, c, args, None)
                }
            },
            Val::Any(list) => Val::any(
                list.iter()
                    .map(|v| self.invoke_on(host, v, on.clone(), args.clone()))
                    .collect(),
            ),
            other => self.invoke(host, other, args),
        }
    }

    fn is_handed_its_object(&self, func: &Func, args: &Args) -> bool {
        let Some((_, Val::Obj(on))) = args.first() else {
            return false;
        };
        let fits = func.owner.is_some() && !func.is("static") && args.len() > func.params.len();
        fits && args.len() == func.params.len() + 1
            && self.prog.line(&on.ty).iter().any(|(c, _)| {
                let own = func.owner.as_deref() == Some(&c.fq);
                own || c.methods.iter().any(|m| std::ptr::eq(&**m, func))
            })
    }

    /// `RouterFunction::and`: a method of a library, called on the first argument.
    fn unbound(&self, host: &mut dyn Host, sym: &Sym, args: &Args) -> Option<Val> {
        let Some(Val::Sym(owner)) = &sym.recv else {
            return None;
        };
        let ours =
            !sym.is_call && !owner.is_call && matches!(args.first(), Some((_, Val::Host(..))));
        if !ours {
            return None;
        }
        // Read where the type is known.
        let end = format!(".{}", owner.name);
        let named = |u: &&Rc<Unit>| u.imports.iter().any(|i| i.path.ends_with(&end));
        let units = &self.prog.units;
        let unit = Rc::clone(units.iter().find(named).or(units.first())?);
        let frame = Frame::new(Scope { unit, class: None }, Vec::new());
        let mut args = args.clone();
        let (_, on) = args.remove(0);
        let call = CallIn {
            recv: Some(&on),
            name: &sym.name,
            types: &[],
            args: &args,
            line: sym.line,
        };
        host.call(self, &frame, &call)
    }

    fn enter(&self, host: &mut dyn Host, c: &Rc<Closure>, args: Args, on: Option<Val>) -> Val {
        let lambda = match &c.code {
            // `parts.map(Part::routes)`: the method of the object that is handed over.
            Code::Func(f) if self.is_handed_its_object(f, &args) => {
                let mut args = args;
                let (_, on) = args.remove(0);
                let ty = self.type_of(&on).unwrap_or_default();
                return match self.prog.find_method(&ty, &f.name, args.len()) {
                    Some((m, at)) => self.call_method(host, &m, &on, &at, args, &[]),
                    None => Val::Unknown,
                };
            }
            Code::Func(f) => {
                let ty = match c.frame.this.last() {
                    Some(Val::Obj(o)) => o.ty.clone(),
                    Some(Val::Type(t) | Val::Typed(t)) => t.clone(),
                    _ => Type::default(),
                };
                // A local function sees the variables around it.
                if f.owner.is_none() && self.prog.functions(&f.name, &c.frame.scope).is_empty() {
                    let mut frame = c.frame.clone();
                    frame.env = self.env_below(&c.frame.env);
                    frame.rets = Rc::new(RefCell::new(Vec::new()));
                    let Some(body) = &f.body else {
                        return Val::Unknown;
                    };
                    if self.stack.borrow().len() > MAX_DEPTH {
                        return Val::Unknown;
                    }
                    self.bind(host, &frame, &f.params, args);
                    let again = self
                        .stack
                        .borrow()
                        .iter()
                        .filter(|p| **p == Rc::as_ptr(f))
                        .count();
                    if again > 1 {
                        return Val::Unknown;
                    }
                    self.stack.borrow_mut().push(Rc::as_ptr(f));
                    host.enter();
                    self.run(host, &frame, body);
                    host.leave();
                    self.stack.borrow_mut().pop();
                    return Val::any(frame.rets.take());
                }
                let declared = self.result_type(f, &ty);
                return self.apply(host, f, c.frame.this.clone(), args, &[], declared);
            }
            Code::Lambda(l) => Rc::clone(l),
        };
        if self.stack.borrow().len() > MAX_DEPTH {
            return Val::Unknown;
        }
        let mut frame = c.frame.clone();
        frame.env = self.env_below(&c.frame.env);
        frame.rets = Rc::new(RefCell::new(Vec::new()));
        if let Some(on) = on {
            frame = frame.with_this(on);
        }
        if lambda.params.is_empty() {
            if let Some((_, v)) = args.into_iter().next() {
                frame.env.put("it", v);
            }
        } else {
            self.bind(host, &frame, &lambda.params, args);
        }
        self.stack.borrow_mut().push(std::ptr::null());
        host.enter();
        let (last, ended) = self.run(host, &frame, &lambda.body);
        host.leave();
        self.stack.borrow_mut().pop();
        let mut vals = frame.rets.take();
        // The last expression of a Kotlin lambda is its value.
        if !ended && lambda_has_value(&lambda, c) {
            vals.push(last);
        }
        Val::any(vals)
    }

    // ---- objects ----

    fn create(&self, host: &mut dyn Host, frame: &Frame, new: &New, line: u32) -> Val {
        let mut args = self.args(host, frame, &new.args);
        let ty = self.resolve(&new.ty, frame);
        for (name, e) in &new.init {
            let val = self.eval(host, frame, e);
            args.push((Some(name.clone()), val));
        }
        let items: Vec<Val> = new
            .items
            .iter()
            .map(|e| self.eval(host, frame, e))
            .collect();
        if new.ty.name == "ValueTuple" {
            return match self.shallow.get() {
                true => Val::Unknown,
                false => Val::List(items),
            };
        }
        if let Some(map) = collect::filled(self, host, &ty, &items) {
            return map;
        }
        if let Some(class) = &new.body {
            let obj = Rc::new(Obj {
                class: Rc::clone(class),
                ty: Type {
                    name: class.fq.clone(),
                    args: ty.args.clone(),
                    ..Type::default()
                },
                fields: RefCell::new(HashMap::new()),
            });
            // It sees the variables around it, so they become its fields.
            let mut env = Some(Rc::clone(&frame.env));
            while let Some(e) = env {
                for (k, v) in e.vars.borrow().iter() {
                    obj.fields
                        .borrow_mut()
                        .entry(k.clone())
                        .or_insert_with(|| v.clone());
                }
                env = e.up.clone();
            }
            let val = Val::Obj(obj);
            if let Some(v) = host.create(self, frame, &ty, &args, line) {
                // `new Jooby() {{ get(...); }}`.
                let mut this = frame.this.clone();
                this.push(val);
                this.push(v.clone());
                let mut inner = frame.clone();
                inner.this = this;
                inner.env = self.env_below(&frame.env);
                self.run(host, &inner, &class.inits);
                return v;
            }
            return val;
        }
        if !items.is_empty() {
            return Val::List(items);
        }
        if ty.name.is_empty() {
            return Val::Sym(Rc::new(Sym {
                name: String::new(),
                recv: None,
                args,
                types: Vec::new(),
                is_call: true,
                line,
            }));
        }
        self.construct(host, frame, &ty, &args, line)
    }

    /// Make an object of a class; one of a library stays symbolic.
    pub fn construct(
        &self,
        host: &mut dyn Host,
        frame: &Frame,
        ty: &Type,
        args: &Args,
        line: u32,
    ) -> Val {
        if let Some(v) = host.create(self, frame, ty, args, line) {
            return v;
        }
        let Some(class) = self.prog.class(&ty.name).cloned() else {
            if matches!(ty.simple(), "String") && args.len() == 1 {
                return args[0].1.clone();
            }
            if is_list(ty.simple()) {
                return match args.first() {
                    Some((_, v @ Val::List(_))) => v.clone(),
                    _ if ty.args.is_empty() => Val::List(Vec::new()),
                    _ => Val::Typed(ty.clone()),
                };
            }
            return Val::Sym(Rc::new(Sym {
                name: ty.simple().to_owned(),
                recv: None,
                args: args.clone(),
                types: ty.args.clone(),
                is_call: true,
                line,
            }));
        };
        self.made.borrow_mut().insert(class.fq.clone());
        let obj = Rc::new(Obj {
            class,
            ty: ty.clone(),
            fields: RefCell::new(HashMap::new()),
        });
        self.fill(host, &obj, args.clone());
        Val::Obj(obj)
    }

    /// Run the constructor of an object.
    fn fill(&self, host: &mut dyn Host, obj: &Rc<Obj>, args: Args) {
        let sees = args.iter().any(|(_, v)| v.matters());
        self.beside(sees || self.makes(&obj.ty), || {
            self.set_up(host, obj, args);
        });
    }

    fn set_up(&self, host: &mut dyn Host, obj: &Rc<Obj>, args: Args) {
        let class = Rc::clone(&obj.class);
        let Some(scope) = self.prog.scope_of(&class) else {
            return;
        };
        if self.stack.borrow().len() > MAX_DEPTH {
            return;
        }
        let this = Val::Obj(Rc::clone(obj));
        let frame = Frame::new(scope, vec![this]);
        self.stack.borrow_mut().push(std::ptr::null());
        let count = args.iter().filter(|(n, _)| n.is_none()).count();
        let ctor = class
            .ctors
            .iter()
            .find(|c| c.params.len() == count)
            .or_else(|| class.ctors.iter().find(|c| c.params.len() >= count))
            .cloned();
        match ctor {
            Some(ctor) => {
                self.ran.borrow_mut().insert(Rc::as_ptr(&ctor));
                let (own, set): (Args, Args) = args.into_iter().partition(|(n, _)| {
                    n.as_ref()
                        .is_none_or(|n| ctor.params.iter().any(|p| p.name == *n))
                });
                self.bind(host, &frame, &ctor.params, own);
                for (name, val) in set {
                    if let Some(name) = name {
                        obj.fields.borrow_mut().insert(name, val);
                    }
                }
                if ctor.is("primary") {
                    for p in &ctor.params {
                        if let Some(v) = frame.env.get(&p.name) {
                            obj.fields.borrow_mut().insert(p.name.clone(), v);
                        }
                    }
                }
                self.chained(host, (obj, &class), &frame, &ctor, &mut Vec::new());
            }
            None => {
                let fields = class.fields.iter().filter(|f| f.param);
                let mut names = fields.map(|f| f.name.clone());
                for (name, val) in args {
                    if let Some(name) = name.or_else(|| names.next()) {
                        obj.fields.borrow_mut().insert(name, val);
                    }
                }
                let given = &class.super_args;
                self.parent(host, (obj, &class), &frame, given, &mut Vec::new());
                self.run(host, &frame, &class.inits);
            }
        }
        self.stack.borrow_mut().pop();
    }

    /// A constructor whose parameters are bound: first the one it names, or the
    /// one of the parent, then its own body.
    fn chained(
        &self,
        host: &mut dyn Host,
        (obj, class): (&Rc<Obj>, &Rc<Class>),
        frame: &Frame,
        ctor: &Rc<Func>,
        seen: &mut Vec<String>,
    ) {
        // Two constructors of broken code may name each other.
        let mark = format!("{}#{:p}", class.fq, Rc::as_ptr(ctor));
        if seen.contains(&mark) {
            return;
        }
        seen.push(mark);
        let mut handed = false;
        if let Some(Chain::Own(given)) = &ctor.chain {
            let args = self.args(host, frame, given);
            let next = constructor(class, args.len());
            if let Some(next) = next.filter(|n| !Rc::ptr_eq(n, ctor)) {
                self.ran.borrow_mut().insert(Rc::as_ptr(&next));
                let inner = Frame::new(frame.scope.clone(), frame.this.clone());
                self.bind(host, &inner, &next.params, args);
                if next.is("primary") {
                    for p in &next.params {
                        if let Some(v) = inner.env.get(&p.name) {
                            obj.fields.borrow_mut().insert(p.name.clone(), v);
                        }
                    }
                }
                self.chained(host, (obj, class), &inner, &next, seen);
                handed = true;
            }
        }
        if !handed {
            let says = |c: &Rc<Func>| matches!(c.chain, Some(Chain::Parent(_)));
            let given: &[Arg] = match &ctor.chain {
                Some(Chain::Parent(given)) => given,
                // What another constructor hands over does not count here.
                _ if class.ctors.iter().any(says) => &[],
                _ => &class.super_args,
            };
            self.parent(host, (obj, class), frame, given, seen);
            self.run(host, frame, &class.inits);
        }
        if let Some(body) = &ctor.body {
            self.run(host, frame, body);
        }
    }

    /// The part of the constructor that belongs to a parent in the repository.
    fn parent(
        &self,
        host: &mut dyn Host,
        (obj, class): (&Rc<Obj>, &Rc<Class>),
        frame: &Frame,
        given: &[Arg],
        seen: &mut Vec<String>,
    ) {
        // Broken code may name a class among its own ancestors.
        if seen.contains(&class.fq) || too_deep(&class.file, class.line) {
            return;
        }
        seen.push(class.fq.clone());
        for parent in &class.parents {
            let Some(p) = self.prog.parent_class(class, parent, &frame.scope) else {
                if !given.is_empty() {
                    let args = self.args(host, frame, given);
                    host.based(self, frame, parent, &args);
                }
                continue;
            };
            if p.kind == Kind::Interface {
                continue;
            }
            let args = self.args(host, frame, given);
            let Some(scope) = self.prog.scope_of(&p) else {
                continue;
            };
            let inner = Frame::new(scope, frame.this.clone());
            if let Some(ctor) = constructor(&p, args.len()) {
                self.ran.borrow_mut().insert(Rc::as_ptr(&ctor));
                self.bind(host, &inner, &ctor.params, args);
                for param in &ctor.params {
                    if let Some(v) = inner.env.get(&param.name) {
                        obj.fields
                            .borrow_mut()
                            .entry(param.name.clone())
                            .or_insert(v);
                    }
                }
                self.chained(host, (obj, &p), &inner, &ctor, seen);
            } else {
                self.parent(host, (obj, &p), &inner, &p.super_args, seen);
                self.run(host, &inner, &p.inits);
            }
        }
    }

    /// An object as dependency injection would hand it over: its constructor's
    /// values are looked up when they are used.
    pub fn injected(&self, class: &Rc<Class>, ty: Type) -> Rc<Obj> {
        Rc::new(Obj {
            class: Rc::clone(class),
            ty,
            fields: RefCell::new(HashMap::new()),
        })
    }

    /// Run the top-level statements of a C# program.
    pub fn program(&self, host: &mut dyn Host, unit: &Rc<Unit>) {
        let scope = Scope {
            unit: Rc::clone(unit),
            class: None,
        };
        self.run(host, &Frame::new(scope, Vec::new()), &unit.stmts);
    }

    /// Make an object the way dependency injection does, running its constructor.
    pub fn make(&self, host: &mut dyn Host, class: &Rc<Class>) -> Val {
        let Some(scope) = self.prog.scope_of(class) else {
            return Val::Unknown;
        };
        let frame = Frame::new(scope, Vec::new());
        let args = match class.ctors.first() {
            Some(ctor) => self.injected_args(host, &frame, ctor),
            None => Vec::new(),
        };
        self.construct(host, &frame, &Type::plain(&class.fq), &args, class.line)
    }

    /// Values for the parameters of a function the framework calls.
    pub fn injected_args(&self, host: &mut dyn Host, frame: &Frame, func: &Func) -> Args {
        func.params
            .iter()
            .filter(|p| p.default.is_none())
            .map(|p| {
                let val = match &p.ty {
                    Some(ty) => {
                        let ty = self.resolve(ty, frame);
                        self.value_of(host, &ty, true)
                    }
                    None => Val::Unknown,
                };
                (Some(p.name.clone()), val)
            })
            .collect()
    }

    /// Some value of a resolved type, for a parameter or an injected field.
    pub fn instance(&self, host: &mut dyn Host, ty: &Type) -> Val {
        self.value_of(host, ty, false)
    }

    fn value_of(&self, host: &mut dyn Host, ty: &Type, injected: bool) -> Val {
        let ty = unwrap(ty);
        // A class of the program may have the name of one in a library.
        let own = |c: &Rc<Class>| c.parents.is_empty() && !c.is_abstract();
        if !self.prog.class(&ty.name).is_some_and(own) {
            if let Some(v) = host.given(self, &ty, injected) {
                return v;
            }
        }
        if ty.name == "Assembly" {
            return Val::Host(reflect::ASSEMBLY, 0);
        }
        let Some(class) = self.prog.class(&ty.name).cloned() else {
            // A list of services: one of each.
            if is_list(ty.simple()) {
                if let Some(item) = ty.args.last() {
                    let service = self
                        .prog
                        .class(&item.name)
                        .is_some_and(|c| c.kind == Kind::Interface || c.is("abstract"));
                    if service {
                        return Val::List(self.value_of(host, item, injected).each());
                    }
                }
            }
            return Val::Typed(ty);
        };
        if class.kind == Kind::Enum || class.kind == Kind::Record || class.is("data") {
            return Val::Typed(ty);
        }
        if class.is_abstract() {
            let list: Vec<Val> = self
                .prog
                .subclasses(&class.fq)
                .iter()
                .filter(|c| !c.is_abstract())
                .take(MAX_ITEMS)
                .map(|c| Val::Obj(self.injected(c, Type::plain(&c.fq))))
                .collect();
            return if list.is_empty() {
                Val::Typed(ty)
            } else {
                Val::any(list)
            };
        }
        Val::Obj(self.injected(&class, ty))
    }
}

/// What a function gives according to its signature.
fn declared_value(ty: Option<&Type>) -> Val {
    match ty {
        Some(t) if !matches!(t.simple(), "void" | "Unit" | "Nothing") => Val::Typed(t.clone()),
        Some(_) => Val::Null,
        None => Val::Unknown,
    }
}

/// Kotlin lambdas give their last expression; the others say `return`.
fn lambda_has_value(lambda: &Lambda, c: &Closure) -> bool {
    c.frame.scope.unit.tongue == Tongue::Kotlin && matches!(lambda.body.last(), Some(Stmt::Expr(_)))
}

/// A host that knows no framework.
pub(crate) struct Nobody;

impl Host for Nobody {
    fn call(&mut self, _vm: &Vm<'_>, _frame: &Frame, _call: &CallIn<'_>) -> Option<Val> {
        None
    }
}
