//! Follows JavaScript and TypeScript code with values that may be unknown.
//!
//! Two uses share it. While modules load, calls on routers register routes.
//! While a handler is followed (see the handler module) a record is open, and
//! reads of the request and replies are noted in it; declared types then win
//! over values, because one run only shows one example of them.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use serde_json::json;

use super::project::{Module, Project, Target};
use crate::ast::{self, Nd};
use crate::langs::script::fuel::{Fuel, SIDE_CUT};
use crate::langs::script::graph::Router;
use crate::langs::script::record::{locals, Known, Record};
use crate::langs::script::value::{
    bind, put, short, Class, Func, Http, Inst, ListVal, MapVal, Scope, Slot, SymKind, Ty, Val,
    MOST_ITEMS,
};
use crate::langs::script::{out_of_stack, CUT, HANDLER_SIZES, LOAD_SIZES, TOO_DEEP, TOO_LONG};
use crate::model::Components;
use crate::NeedsLook;

/// Calls after which a function that shows nothing is not followed any more.
const IDLE: u32 = 100;
const MAX_DEPTH: u32 = 70;
/// Types and values inside each other that are gone through.
const MAX_NESTING: u32 = 60;

pub(super) enum Flow {
    Next,
    Return,
    Break,
    Continue,
}

/// The fields of a class: the name, the schema and whether it has to be there.
type Fields = Vec<(String, serde_json::Value, bool)>;

pub(super) struct Js {
    pub project: Project,
    pub modules: RefCell<Vec<Rc<Module>>>,
    by_rel: RefCell<HashMap<String, Option<usize>>>,
    pub routers: RefCell<Vec<Rc<Router>>>,
    pub components: RefCell<Components>,
    pub needs: RefCell<Vec<NeedsLook>>,
    /// The same, but told even when routes were found on that line.
    pub doubts: RefCell<Vec<NeedsLook>>,
    /// Lines with a route that was taken away again.
    pub undone: RefCell<Vec<(String, u32)>>,
    pub notes: RefCell<BTreeSet<String>>,
    pub fuel: Fuel,
    /// Calls that handlers made, by what tells them apart.
    known_calls: RefCell<HashMap<String, Known>>,
    /// How often in a row a function did nothing that a handler shows.
    idle: RefCell<HashMap<(usize, u32), u32>>,
    /// The data of classes, by class and framework.
    pub fields_of: RefCell<HashMap<(usize, String), Fields>>,
    /// Statements that ran for longer than they are followed.
    pub stopped: RefCell<BTreeSet<(String, u32)>>,
    depth: Cell<u32>,
    running: RefCell<Vec<(usize, u32)>>,
    returns: RefCell<Vec<Vec<Val>>>,
    /// Open while a handler is followed.
    pub records: RefCell<Vec<Record>>,
    /// The method a handler is followed for, when it tells them apart itself.
    pub method: RefCell<Option<String>>,
    /// Depth of conditions that are decided at run time.
    pub unsure: Cell<u32>,
    /// Calls that registered something.
    pub reached: RefCell<HashSet<(usize, u32)>>,
    called_back: RefCell<HashSet<(usize, u32)>>,
    /// What the start of the program set on objects that are not known, by their
    /// address. The object is kept, so that its address stays its own.
    set_on: RefCell<HashMap<(usize, String), (Val, Val)>>,
    /// Values that belong to the whole program, such as Adonis' router.
    pub shared: RefCell<BTreeMap<String, Val>>,
    /// Defaults taken for settings that come from outside, by the text of the value.
    pub defaults: RefCell<Vec<(String, String)>>,
    /// How many routes and mounts were registered.
    pub count: Cell<u64>,
    /// Every class, in the order they were met.
    pub classes: RefCell<Vec<Rc<Class>>>,
    pub nest: RefCell<Vec<super::nest::NestApp>>,
    /// What operations ask of a request besides method and path, by method,
    /// path, file and line.
    pub conditions: RefCell<HashMap<(String, String, String, u32), super::versions::Condition>>,
    /// The models of the database, where a file describes them.
    pub stored: super::stored::Stored,
    /// Objects as they were before the handler that is followed changed them.
    undo: RefCell<Vec<Undo>>,
    /// Whether the steps of one operation are followed, which see what the ones
    /// before them did.
    one_op: Cell<bool>,
    /// Lists and tables that are empty at the start, with the type of what the
    /// program puts into them.
    empty: RefCell<Vec<(Val, Ty)>>,
    /// Decorators of the repository that were just read, as functions.
    applied: RefCell<Vec<Val>>,
    /// What the generators that are running have given so far.
    yields: RefCell<Vec<Vec<Val>>>,
    /// The try blocks the followed code is in.
    pub(super) trying: RefCell<Vec<super::errors::Trying>>,
    /// catch clauses of middleware that everything after it runs in.
    pub(super) caught: RefCell<Vec<(Nd, Rc<Scope>)>>,
    /// What decorators ask to run for every new instance.
    initial: RefCell<Vec<Val>>,
    /// How deep types and values are being gone through, and how many more may be.
    pub nesting: Cell<u32>,
    pub sizes: Cell<u64>,
    /// Files with code that is nested too deep to be followed.
    deep_files: RefCell<BTreeSet<String>>,
    /// Set when the reading is no longer wanted.
    pub cancel: Arc<AtomicBool>,
}

enum Undo {
    List(Rc<ListVal>, Vec<Val>),
    Map(Rc<MapVal>, Vec<(String, Val)>, bool),
    Inst(Rc<Inst>, Vec<(String, Val)>),
}

/// Whether an argument says more than the declared type: the names of the
/// methods that are allowed, or the functions of a table.
fn tells_more(val: &Val) -> bool {
    match val {
        Val::List(list) => {
            let list = list.borrow();
            !list.is_empty()
                && list.iter().all(|v| {
                    v.as_str()
                        .is_some_and(|t| super::routers::verb(&t).is_some())
                })
        }
        Val::Str(text) => super::routers::verb(text).is_some(),
        Val::Map(map) => map
            .items
            .borrow()
            .iter()
            .any(|(_, v)| matches!(v, Val::Func(_))),
        _ => false,
    }
}

/// A call whose arguments are not functions: what is thrown inside it reaches
/// the caller.
fn plain_call(nd: &Nd) -> bool {
    let call = if nd.is("await_expression") {
        nd.kids().into_iter().next()
    } else {
        Some(nd.clone())
    };
    call.filter(|c| c.is("call_expression")).is_some_and(|c| {
        c.field("function")
            .is_some_and(|f| f.is("identifier") || f.is("member_expression"))
            && c.field("arguments").is_some_and(|a| {
                !a.kids()
                    .iter()
                    .any(|k| k.is("arrow_function") || k.is("function_expression"))
            })
    })
}

/// Set when a handler ended with an error for sure.
pub(super) const THROWN: &str = "local:%thrown";
/// The handler gave the request or the response to code that is not followed.
pub(super) const HANDED: &str = "local:%handed";
/// The statuses that are only sent after an error.
pub(super) const CAUGHT: &str = "local:%caught";

/// The function a call names. The grammar reads `await call<T>()` as a call of
/// `await call`.
pub(super) fn callee_of(nd: &Nd) -> Option<Nd> {
    let callee = nd.field("function")?;
    if callee.is("await_expression") {
        return callee.kids().into_iter().next();
    }
    Some(callee)
}

/// One parameter of a function.
pub(super) struct ParamDecl {
    pub pattern: Nd,
    pub ty: Option<Nd>,
    pub default: Option<Nd>,
    pub rest: bool,
    pub optional: bool,
    pub decorators: Vec<Nd>,
    /// Also a property of the instance.
    pub property: bool,
}

impl Js {
    pub fn new(project: Project, cancel: Arc<AtomicBool>) -> Self {
        let stored = super::stored::Stored::read(&project.sources);
        Self {
            project,
            modules: RefCell::new(Vec::new()),
            by_rel: RefCell::new(HashMap::new()),
            routers: RefCell::new(Vec::new()),
            components: RefCell::new(Components::default()),
            needs: RefCell::new(Vec::new()),
            doubts: RefCell::new(Vec::new()),
            undone: RefCell::new(Vec::new()),
            notes: RefCell::new(BTreeSet::new()),
            fuel: Fuel::default(),
            known_calls: RefCell::new(HashMap::new()),
            idle: RefCell::new(HashMap::new()),
            fields_of: RefCell::new(HashMap::new()),
            stopped: RefCell::new(BTreeSet::new()),
            depth: Cell::new(0),
            running: RefCell::new(Vec::new()),
            returns: RefCell::new(Vec::new()),
            records: RefCell::new(Vec::new()),
            method: RefCell::new(None),
            unsure: Cell::new(0),
            reached: RefCell::new(HashSet::new()),
            called_back: RefCell::new(HashSet::new()),
            set_on: RefCell::new(HashMap::new()),
            shared: RefCell::new(BTreeMap::new()),
            defaults: RefCell::new(Vec::new()),
            count: Cell::new(0),
            classes: RefCell::new(Vec::new()),
            nest: RefCell::new(Vec::new()),
            conditions: RefCell::new(HashMap::new()),
            stored,
            undo: RefCell::new(Vec::new()),
            one_op: Cell::new(false),
            empty: RefCell::new(Vec::new()),
            applied: RefCell::new(Vec::new()),
            initial: RefCell::new(Vec::new()),
            yields: RefCell::new(Vec::new()),
            trying: RefCell::new(Vec::new()),
            caught: RefCell::new(Vec::new()),
            nesting: Cell::new(0),
            sizes: Cell::new(LOAD_SIZES),
            deep_files: RefCell::new(BTreeSet::new()),
            cancel,
        }
    }

    // ----- Notes -----

    /// Whether the code is nested so deep that it is not followed any further.
    /// Said once for a file.
    pub fn too_deep(&self, at: Option<&Nd>) -> bool {
        if !out_of_stack() {
            return false;
        }
        match at {
            Some(nd) => {
                if self.deep_files.borrow_mut().insert(nd.f.rel.clone()) {
                    self.look(nd, TOO_DEEP);
                }
            }
            None => {
                self.notes.borrow_mut().insert(CUT.to_owned());
            }
        }
        true
    }

    pub fn is_running(&self, func: &Rc<Func>) -> bool {
        self.running.borrow().last() == Some(&func.nd.id())
    }

    /// Go into a type or a value. One that contains itself has no end.
    pub fn deeper<T>(&self, blank: T, work: impl FnOnce() -> T) -> T {
        let depth = self.nesting.get();
        let left = self.sizes.get();
        if depth > MAX_NESTING || left == 0 || out_of_stack() {
            self.notes.borrow_mut().insert(CUT.to_owned());
            return blank;
        }
        self.sizes.set(left - 1);
        self.nesting.set(depth + 1);
        let out = work();
        self.nesting.set(depth);
        out
    }

    pub fn look(&self, nd: &Nd, reason: &str) {
        // A chain of calls starts somewhere else than the call itself.
        let (file, line) = Js::place_of(Some(nd));
        self.look_at(&file, line, nd.text(), reason);
    }

    pub fn look_at(&self, file: &str, line: u32, text: &str, reason: &str) {
        let item = NeedsLook {
            file: file.to_owned(),
            line,
            text: short(text),
            reason: reason.to_owned(),
        };
        let mut needs = self.needs.borrow_mut();
        if !needs.contains(&item) {
            needs.push(item);
        }
    }

    /// The one method the handler is followed for.
    pub fn method_now(&self) -> Option<String> {
        self.method.borrow().clone().filter(|m| m != "ANY")
    }

    pub fn following(&self) -> bool {
        !self.records.borrow().is_empty()
    }

    /// Change the open record, if there is one.
    pub fn note(&self, change: impl FnOnce(&mut Record)) {
        if let Some(record) = self.records.borrow_mut().last_mut() {
            change(record);
        }
    }

    /// Follow code with a record of its own.
    pub fn recorded(&self, work: impl FnOnce()) -> Record {
        let outermost = !self.following();
        if outermost {
            self.fill();
        }
        // What is followed inside a handler takes from the same amount.
        let sizes = outermost.then(|| self.sizes.replace(HANDLER_SIZES));
        let unsure = self.unsure.replace(0);
        self.records.borrow_mut().push(Record::default());
        self.returns.borrow_mut().push(Vec::new());
        let ((), cut) = if outermost {
            self.fuel.handler(work)
        } else {
            self.fuel.watched(work)
        };
        self.returns.borrow_mut().pop();
        let mut record = self.records.borrow_mut().pop().unwrap_or_default();
        record.lost |= cut;
        if let Some(sizes) = sizes {
            self.sizes.set(sizes);
        }
        self.unsure.set(unsure);
        if outermost && !self.one_op.get() {
            self.undo_all();
        }
        record
    }

    /// One handler does not see what following another one did.
    fn undo_all(&self) {
        let changed = self.undo.take();
        for one in changed.into_iter().rev() {
            match one {
                Undo::List(list, items) => *list.borrow_mut() = items,
                Undo::Map(map, items, open) => {
                    *map.items.borrow_mut() = items;
                    map.open.set(open);
                }
                Undo::Inst(inst, props) => *inst.props.borrow_mut() = props,
            }
        }
    }

    /// Follow the middleware and the handler of one operation: what the first
    /// ones put on the request is there for the next.
    pub fn as_one<T>(&self, work: impl FnOnce() -> T) -> T {
        let inner = self.one_op.replace(true);
        let done = work();
        self.one_op.set(inner);
        if !inner && !self.following() {
            self.undo_all();
        }
        done
    }

    /// A new list or table has items of this type.
    pub fn holds(&self, val: &Val, ty: Ty) {
        let empty = match val {
            Val::List(list) => list.borrow().is_empty(),
            Val::Map(map) => map.items.borrow().is_empty(),
            _ => false,
        };
        if empty && !self.following() {
            self.empty.borrow_mut().push((val.clone(), ty));
        }
    }

    /// Put one item of its type into everything that is still empty when the
    /// first handler runs.
    fn fill(&self) {
        for (val, ty) in self.empty.take() {
            match &val {
                Val::List(list) if list.borrow().is_empty() => {
                    list.borrow_mut().push(Val::typed(ty, None));
                }
                Val::Map(map) if map.items.borrow().is_empty() => {
                    map.set(super::eval::SAMPLE, Val::typed(ty, None));
                }
                _ => {}
            }
        }
    }

    /// error(404) and redirect(...) of some frameworks throw by themselves.
    fn never_returns(&self, nd: &Nd, scope: &Rc<Scope>) -> bool {
        let Some(callee) = callee_of(nd).filter(|_| nd.is("call_expression")) else {
            return false;
        };
        if callee.is("member_expression") {
            return callee.field_text("property") == "throw"
                && callee.field("object").is_some_and(|o| {
                    o.is("identifier")
                        && matches!(self.eval(&o, scope).as_http(), Some(Http::Context("koa")))
                });
        }
        if !callee.is("identifier") {
            return false;
        }
        match self.eval(&callee, scope).ext_name() {
            Some((pkg, name)) => match pkg {
                "tiny-invariant" | "invariant" | "ts-invariant" | "assert" | "node:assert"
                | "node:assert/strict"
                    if matches!(name.as_str(), "" | "invariant" | "ok" | "assert") =>
                {
                    let told = nd
                        .field("arguments")
                        .and_then(|a| a.kids().first().cloned());
                    told.is_some_and(|t| self.eval(&t, scope).as_bool() == Some(false))
                }
                _ if name == "assertMethod" => {
                    let wanted = nd.field("arguments").and_then(|a| a.kids().get(1).cloned());
                    let wanted = wanted
                        .map(|w| self.eval(&w, scope).items())
                        .unwrap_or_default();
                    self.method_now().is_some_and(|now| {
                        !wanted
                            .iter()
                            .filter_map(Val::as_str)
                            .any(|w| w.eq_ignore_ascii_case(&now))
                    })
                }
                "@sveltejs/kit" => matches!(name.as_str(), "error" | "redirect"),
                "next/navigation" => matches!(
                    name.as_str(),
                    "notFound" | "redirect" | "permanentRedirect" | "forbidden" | "unauthorized"
                ),
                _ => false,
            },
            None => false,
        }
    }

    /// Run something that may not happen, for what it does to the request.
    pub fn maybe_run(&self, work: impl FnOnce()) {
        self.maybe(|| {
            work();
            Flow::Next
        });
    }

    /// The type of the items of a declared list, set or table.
    fn item_type(&self, ty: &Nd, scope: &Rc<Scope>) -> Option<Ty> {
        self.deeper(None, || self.item_type_in(ty, scope))
    }

    fn item_type_in(&self, ty: &Nd, scope: &Rc<Scope>) -> Option<Ty> {
        let inner = match ty.kind() {
            "array_type" => ty.kids().first().cloned(),
            "readonly_type" => return self.item_type(ty.kids().first()?, scope),
            "generic_type" => {
                let name = ty.field_text("name");
                let holds = matches!(
                    name.as_str(),
                    "Array" | "ReadonlyArray" | "Set" | "Map" | "Record" | "ReadonlyMap"
                );
                let args = ty.field("type_arguments").filter(|_| holds)?;
                args.kids().last().cloned()
            }
            _ => None,
        };
        Some(self.type_here(&inner?, scope))
    }

    /// An object is about to be changed.
    pub fn keep(&self, val: &Val) {
        if !self.following() || self.undo.borrow().len() > 5_000 {
            return;
        }
        let was = match val {
            Val::List(list) => Undo::List(Rc::clone(list), list.borrow().clone()),
            Val::Map(map) => Undo::Map(Rc::clone(map), map.items.borrow().clone(), map.open.get()),
            Val::Inst(inst) => Undo::Inst(Rc::clone(inst), inst.props.borrow().clone()),
            _ => return,
        };
        self.undo.borrow_mut().push(was);
    }

    fn step(&self) -> bool {
        if self.fuel.spent().is_multiple_of(1024) && self.cancel.load(Ordering::Relaxed) {
            return false;
        }
        self.fuel.take()
    }

    /// Something was registered here.
    pub fn mark_reached(&self, id: (usize, u32)) {
        self.reached.borrow_mut().insert(id);
        self.follow_longer();
    }

    /// The code being run leads to routes, so it is followed for longer.
    pub fn follow_longer(&self) {
        if !self.following() {
            self.fuel.found();
        }
    }

    /// Run one piece of the program with an amount of its own.
    pub fn entry<T>(&self, nd: &Nd, work: impl FnOnce() -> T) -> T {
        let (out, cut) = self.fuel.statement(work);
        if cut {
            self.stopped
                .borrow_mut()
                .insert((nd.f.rel.clone(), nd.line()));
        }
        out
    }

    // ----- Modules -----

    /// The index of a file, parsed but not run.
    pub fn module(&self, rel: &str) -> Option<Rc<Module>> {
        let known = self.by_rel.borrow().get(rel).copied();
        let id = match known {
            Some(id) => id?,
            None => {
                let id = self.modules.borrow().len();
                let parsed = self.project.parse(rel, id);
                let found = parsed.is_some();
                if let Some(module) = parsed {
                    self.modules.borrow_mut().push(Rc::new(module));
                }
                self.by_rel
                    .borrow_mut()
                    .insert(rel.to_owned(), found.then_some(id));
                if !found {
                    return None;
                }
                id
            }
        };
        self.modules.borrow().get(id).cloned()
    }

    pub fn module_at(&self, id: usize) -> Rc<Module> {
        Rc::clone(&self.modules.borrow()[id])
    }

    /// Run a module once.
    pub fn load(&self, rel: &str) -> Option<Rc<Module>> {
        let module = self.module(rel)?;
        if module.started.replace(true) {
            return Some(module);
        }
        // A module runs apart from whatever led to it.
        let records = self.records.replace(Vec::new());
        let unsure = self.unsure.replace(0);
        self.returns.borrow_mut().push(Vec::new());
        // Imports run first, also those only used for their effects.
        for item in module.root.kids() {
            if !matches!(item.kind(), "import_statement" | "export_statement") {
                continue;
            }
            if item.has_token("type") {
                continue;
            }
            if let Some(source) = item.field("source").and_then(|s| ast::string_value(&s)) {
                if let Target::File(file) = self.project.resolve(&source, &module.rel) {
                    if !file.ends_with(".json") && !file.ends_with(".d.ts") {
                        self.load(&file);
                    }
                }
            }
        }
        let items = module.root.kids();
        for item in &items {
            self.hoist(item, &module.scope);
        }
        for item in &items {
            self.entry(item, || self.exec(item, &module.scope));
        }
        self.returns.borrow_mut().pop();
        self.records.replace(records);
        self.unsure.set(unsure);
        Some(module)
    }

    /// What require gives for a file or a library.
    pub fn required(&self, target: &Target) -> Val {
        match target {
            Target::Library(name) => Val::ext(name, &[]),
            Target::File(rel) if rel.ends_with(".json") => match self.project.json.get(rel) {
                Some(value) => from_json(value),
                None => Val::opaque(None),
            },
            Target::File(rel) => match self.load(rel) {
                None => Val::opaque(None),
                Some(module) => {
                    let whole = module.whole.borrow().clone();
                    whole.unwrap_or(Val::Module(module.id))
                }
            },
        }
    }

    /// The value a module exports under a name; "*" and "=" mean all of it.
    pub fn export_of(&self, id: usize, name: &str) -> Option<Val> {
        self.export_at(id, name, 0)
    }

    fn export_at(&self, id: usize, name: &str, depth: u32) -> Option<Val> {
        let rel = self.module_at(id).rel.clone();
        let module = self.load(&rel)?;
        if name == "*" || name == "=" {
            let whole = module.whole.borrow().clone();
            return Some(whole.unwrap_or(Val::Module(id)));
        }
        if let Some(val) = module.exports.get(name) {
            return Some(val);
        }
        if depth > 12 {
            return None;
        }
        if let Some((source, other)) = module.passed_on.get(name) {
            return self.import(source, other, &module.rel, depth + 1);
        }
        if let Some(local) = module.renamed.get(name) {
            if let Some(val) = self.name_in(local, &module.scope) {
                return Some(val);
            }
        }
        if let Some(whole) = module.whole.borrow().clone() {
            if name == "default" {
                return Some(whole);
            }
            return Some(self.get(&whole, name, None));
        }
        for source in &module.stars {
            if name == "default" {
                break;
            }
            if let Target::File(file) = self.project.resolve(source, &module.rel) {
                if let Some(other) = self.load(&file) {
                    if let Some(val) = self.export_at(other.id, name, depth + 1) {
                        return Some(val);
                    }
                }
            }
        }
        // Loaded in a circle: the declaration may already be there.
        if let Some(val) = module.scope.get(name) {
            return Some(val);
        }
        // A default import of a module that only has named exports.
        (name == "default" && !module.exports.items.borrow().is_empty()).then_some(Val::Module(id))
    }

    fn import(&self, source: &str, name: &str, from: &str, depth: u32) -> Option<Val> {
        match self.project.resolve(source, from) {
            Target::Library(library) => Some(match name {
                // The default export of a library is mostly the library itself.
                "*" | "=" | "default" => Val::ext(&library, &[]),
                other => Val::ext(&library, &[other]),
            }),
            Target::File(rel) if rel.ends_with(".json") => {
                let all = self.required(&Target::File(rel));
                match name {
                    "*" | "=" | "default" => Some(all),
                    other => all.entry(other),
                }
            }
            Target::File(rel) => {
                let module = self.load(&rel)?;
                self.export_at(module.id, name, depth)
            }
        }
    }

    // ----- Names -----

    pub fn name_in(&self, name: &str, scope: &Rc<Scope>) -> Option<Val> {
        if let Some(val) = scope.get(name) {
            return Some(val);
        }
        let module = self.module_at(scope.module);
        if let Some((source, other)) = module.imports.get(name) {
            return self.import(source, other, &module.rel, 0);
        }
        Some(match name {
            "undefined" => Val::Nothing,
            "exports" => Val::Map(Rc::clone(&module.exports)),
            "module" => Val::ext("%module", &[]),
            "__dirname" => Val::str(format!("/{}", crate::langs::script::dir_of(&module.rel))),
            "__filename" => Val::str(format!("/{}", module.rel)),
            "globalThis" | "global" | "window" => Val::ext("%global", &[]),
            "console" | "JSON" | "Object" | "Array" | "Promise" | "process" | "Math" | "Date"
            | "Number" | "String" | "Boolean" | "Symbol" | "Map" | "Set" | "Reflect"
            | "parseInt" | "parseFloat" | "Response" | "Request" | "Headers" | "URL"
            | "URLSearchParams" | "FormData" | "Error" | "TypeError" | "RangeError" | "Buffer"
            | "setTimeout" | "setInterval" | "setImmediate" | "queueMicrotask" | "require"
            | "Bun" | "Deno" | "structuredClone" | "encodeURIComponent" | "decodeURIComponent"
            | "Proxy" | "WeakMap" | "BigInt" | "crypto" | "fetch" | "Intl" | "RegExp" => {
                Val::ext("%global", &[name])
            }
            _ => {
                // Nuxt and Nitro make these available without an import.
                if self.is_nitro(&module.rel) {
                    if let Some(val) = self.shared_util(name, &module.rel) {
                        return Some(val);
                    }
                    if super::files::is_auto_import(name) {
                        return Some(Val::ext("h3", &[name]));
                    }
                }
                return None;
            }
        })
    }

    pub fn is_nitro(&self, rel: &str) -> bool {
        ["nuxt", "nitropack", "nitro", "nuxt-nightly", "h3"]
            .iter()
            .any(|p| self.project.depends_on(rel, p))
    }

    // ----- Statements -----

    /// Run the statements of a block. Functions are declared before.
    pub fn block(&self, nd: &Nd, scope: &Rc<Scope>) -> Flow {
        let items = nd.kids();
        for item in &items {
            self.hoist(item, scope);
        }
        for item in &items {
            match self.exec(item, scope) {
                Flow::Next => {}
                other => return other,
            }
        }
        Flow::Next
    }

    fn hoist(&self, item: &Nd, scope: &Rc<Scope>) {
        let (decl, exported) = if item.is("export_statement") {
            match item.field("declaration") {
                Some(decl) => (decl, true),
                None => return,
            }
        } else {
            (item.clone(), false)
        };
        if !matches!(
            decl.kind(),
            "function_declaration" | "generator_function_declaration"
        ) {
            return;
        }
        let name = decl.field_text("name");
        let func = self.function(&decl, scope, &name);
        if !name.is_empty() {
            scope.declare(&name, func.clone());
        }
        if exported {
            let public = if item.has_token("default") {
                "default"
            } else {
                name.as_str()
            };
            self.module_at(scope.module).exports.set(public, func);
        }
    }

    /// Run something that may not happen. The status set in it does not stay.
    fn maybe(&self, work: impl FnOnce() -> Flow) -> Flow {
        let status = self
            .records
            .borrow()
            .last()
            .map(|r| (r.status, r.status_open, r.open));
        self.note(|r| r.open = None);
        self.unsure.set(self.unsure.get() + 1);
        let flow = work();
        self.unsure.set(self.unsure.get() - 1);
        if let Some((status, status_open, open)) = status {
            self.note(|r| {
                r.status = status;
                r.status_open = status_open;
                r.open = open;
            });
        }
        flow
    }

    pub fn exec(&self, nd: &Nd, scope: &Rc<Scope>) -> Flow {
        if matches!(
            nd.kind(),
            "for_statement" | "for_in_statement" | "while_statement" | "do_statement"
        ) {
            // After a loop without an end the rest is still read.
            let (flow, ended) = self.fuel.part(|| self.exec_one(nd, scope));
            return if ended { Flow::Next } else { flow };
        }
        self.exec_one(nd, scope)
    }

    fn exec_one(&self, nd: &Nd, scope: &Rc<Scope>) -> Flow {
        if !self.step() || self.too_deep(Some(nd)) {
            return Flow::Return;
        }
        match nd.kind() {
            "expression_statement" => {
                let mut flow = Flow::Next;
                for kid in nd.kids() {
                    let going = self.following() && !self.shared.borrow().contains_key(THROWN);
                    self.eval(&kid, scope);
                    if going && plain_call(&kid) && self.shared.borrow().contains_key(THROWN) {
                        // allowMethods(req, ['PUT']) of the project has thrown.
                        flow = Flow::Return;
                        continue;
                    }
                    if self.following() && self.never_returns(&kid, scope) {
                        self.ends_thrown();
                        flow = Flow::Return;
                    }
                }
                flow
            }
            "lexical_declaration" | "variable_declaration" | "using_declaration" => {
                for item in nd.kids() {
                    if item.is("variable_declarator") {
                        self.declarator(&item, scope);
                    }
                }
                Flow::Next
            }
            "function_declaration" | "generator_function_declaration" => Flow::Next,
            "class_declaration" | "abstract_class_declaration" => {
                self.class(nd, scope, Vec::new());
                Flow::Next
            }
            "enum_declaration" => {
                self.enumeration(nd, scope);
                Flow::Next
            }
            "export_statement" => {
                self.export(nd, scope);
                Flow::Next
            }
            "statement_block" => {
                let inner = Scope::new(Some(Rc::clone(scope)), scope.module);
                self.block(nd, &inner)
            }
            "return_statement" => {
                let val = match nd.kids().first() {
                    Some(kid) => self.eval(kid, scope),
                    None => Val::Nothing,
                };
                self.give(val);
                Flow::Return
            }
            "throw_statement" => {
                let val = match nd.kids().first() {
                    Some(kid) => self.eval(kid, scope),
                    None => Val::Nothing,
                };
                if self.following() {
                    let caught = self
                        .trying
                        .borrow_mut()
                        .last_mut()
                        .map(|t| t.thrown.push(val.clone()));
                    if caught.is_none() {
                        self.thrown(&val);
                        self.ends_thrown();
                    }
                }
                Flow::Return
            }
            "if_statement" => self.if_statement(nd, scope),
            "switch_statement" => self.switch_statement(nd, scope),
            "for_in_statement" => self.for_in(nd, scope),
            "for_statement" => {
                let inner = Scope::new(Some(Rc::clone(scope)), scope.module);
                if let Some(init) = nd.field("initializer") {
                    if init.is("lexical_declaration") || init.is("variable_declaration") {
                        self.exec(&init, &inner);
                    } else {
                        self.eval(&init, &inner);
                    }
                }
                let condition = nd.field("condition");
                let increment = nd.field("increment");
                self.repeat(nd, &inner, condition.as_ref(), increment.as_ref())
            }
            "while_statement" => {
                let condition = nd.field("condition");
                self.repeat(nd, scope, condition.as_ref(), None)
            }
            "do_statement" => match nd.field("body") {
                Some(body) => match self.exec(&body, scope) {
                    Flow::Return => Flow::Return,
                    _ => Flow::Next,
                },
                None => Flow::Next,
            },
            "try_statement" => {
                let handler = nd.field("handler");
                let watched = handler.is_some() && self.following();
                if watched {
                    self.trying.borrow_mut().push(Default::default());
                }
                let done = match nd.field("body") {
                    Some(body) => self.exec(&body, scope),
                    None => Flow::Next,
                };
                let tried = if watched {
                    self.trying.borrow_mut().pop().unwrap_or_default()
                } else {
                    Default::default()
                };
                if let Some(handler) = handler {
                    let first = nd.field("body").and_then(|b| b.kids().into_iter().next());
                    let whole = first.is_some_and(|f| f.text().contains("next("));
                    if tried.goes_on && whole && self.family_now() == "koa" {
                        // What goes wrong further on is answered here.
                        self.caught.borrow_mut().push((handler, Rc::clone(scope)));
                    } else {
                        let mut errors = tried.thrown;
                        errors.truncate(6);
                        errors.push(Val::opaque(Some(&handler)));
                        let before = self.good_replies();
                        for err in errors {
                            self.maybe(|| {
                                self.catch_clause(&handler, scope, &err);
                                Flow::Next
                            });
                        }
                        self.answers_errors(&before);
                    }
                }
                if let Some(last) = nd.field("finalizer").and_then(|f| f.field("body")) {
                    self.exec(&last, scope);
                }
                done
            }
            "labeled_statement" => match nd.field("body") {
                Some(body) => self.exec(&body, scope),
                None => Flow::Next,
            },
            "break_statement" => Flow::Break,
            "continue_statement" => Flow::Continue,
            "import_statement"
            | "interface_declaration"
            | "type_alias_declaration"
            | "ambient_declaration"
            | "empty_statement"
            | "comment"
            | "hash_bang_line"
            | "debugger_statement"
            | "function_signature"
            | "import_alias" => Flow::Next,
            "internal_module" | "module" => {
                self.namespace(nd, scope);
                Flow::Next
            }
            _ => {
                self.eval(nd, scope);
                Flow::Next
            }
        }
    }

    /// Headers and cookies read so far.
    fn header_reads(&self) -> Vec<(Slot, String)> {
        let records = self.records.borrow();
        let reads = records.last().map(|r| {
            r.reads
                .iter()
                .filter(|r| matches!(r.slot, Slot::Header | Slot::Cookie))
                .map(|r| (r.slot, r.name.clone()))
                .collect()
        });
        reads.unwrap_or_default()
    }

    /// How often the caller was told so far that a login is missing.
    fn refusals(&self) -> usize {
        let sent = self.records.borrow().last().map_or(0, |r| {
            r.replies.iter().filter(|r| r.status == Some(401)).count()
        });
        let given = self
            .returns
            .borrow()
            .last()
            .map_or(0, |all| all.iter().filter(|v| self.refuses(v)).count());
        let thrown = self
            .trying
            .borrow()
            .last()
            .map_or(0, |t| t.thrown.iter().filter(|v| self.refuses(v)).count());
        sent + given + thrown + self.sent_away()
    }

    /// Whether a value is the answer that a login is missing.
    pub fn refuses(&self, val: &Val) -> bool {
        match val {
            Val::Map(map) if map.get("%reply").is_some() => {
                map.get("status").and_then(|s| s.as_int()) == Some(401)
            }
            Val::Sym(_) | Val::Inst(_) | Val::Map(_) => self.error_status(val) == Some(401),
            _ => false,
        }
    }

    /// The statuses below 400 that were sent so far.
    fn good_replies(&self) -> Vec<i64> {
        let records = self.records.borrow();
        let all = records.last().map(|r| {
            r.replies
                .iter()
                .filter_map(|x| x.status)
                .filter(|s| *s < 400)
                .collect()
        });
        all.unwrap_or_default()
    }

    /// Remember which of them only follow an error: a catch block that sends the
    /// visitor to a page with the message.
    fn answers_errors(&self, before: &[i64]) {
        let more: Vec<Val> = self
            .good_replies()
            .into_iter()
            .filter(|s| !before.contains(s))
            .map(Val::Int)
            .collect();
        if !more.is_empty() {
            self.shared
                .borrow_mut()
                .insert(CAUGHT.to_owned(), Val::list(more));
        }
    }

    /// The handler ends here with an error, whatever the request holds.
    fn ends_thrown(&self) {
        if self.unsure.get() == 0 {
            self.shared
                .borrow_mut()
                .insert(THROWN.to_owned(), Val::Bool(true));
        }
    }

    /// Hand a value to the function that is running.
    fn give(&self, val: Val) {
        if let Some(top) = self.returns.borrow_mut().last_mut() {
            top.push(val);
        }
    }

    fn declarator(&self, item: &Nd, scope: &Rc<Scope>) {
        let Some(name) = item.field("name") else {
            return;
        };
        let declared = item.field("type").and_then(|t| t.kids().first().cloned());
        let mut val = match item.field("value") {
            Some(value) => {
                let val = self.eval(&value, scope);
                named(val, &name)
            }
            None => Val::Nothing,
        };
        if let Some(ty) = declared {
            val = self.with_type(val, &ty, scope);
            if self.following() && item.field("value").is_none() && name.is("identifier") {
                // let body: Lamp; comes before the value it is given.
                scope.declare(&format!("%type:{}", name.text()), val.clone());
            }
        }
        self.bind(&name, val, scope);
    }

    /// A value whose type the code declares.
    pub fn with_type(&self, val: Val, ty: &Nd, scope: &Rc<Scope>) -> Val {
        if matches!(
            ty.text().trim(),
            "any" | "unknown" | "void" | "never" | "object"
        ) {
            return val;
        }
        let written = self.type_here(ty, scope);
        if self.following() {
            if val.as_http().is_some() {
                self.declare_part(&val, &written);
                return val;
            }
            if matches!(
                val,
                Val::Func(_) | Val::Class(_) | Val::Router(_) | Val::Inst(_)
            ) {
                return val;
            }
            if self.is_framework_type(ty, scope) {
                return val;
            }
            return Val::typed(written, Some(ty));
        }
        if val.is_opaque() || val.is_nothing() {
            return Val::typed(written, Some(ty));
        }
        if let Some(item) = self.item_type(ty, scope) {
            self.holds(&val, item);
        }
        val
    }

    /// Whether a condition holds, when that is known. One unknown part leaves
    /// the whole open, unless the other one decides.
    pub fn condition(&self, test: &Nd, scope: &Rc<Scope>) -> Option<bool> {
        let inner = test.kids();
        match (test.kind(), inner.as_slice()) {
            ("parenthesized_expression", [inner]) => return self.condition(inner, scope),
            ("binary_expression", [left, right]) if !self.following() => {
                let decides = match test.field_text("operator").as_str() {
                    "&&" => false,
                    "||" => true,
                    _ => return self.eval(test, scope).truthy(),
                };
                let first = self.condition(left, scope);
                if first == Some(decides) {
                    return first;
                }
                let second = self.condition(right, scope);
                return if second == Some(decides) {
                    second
                } else {
                    first.and(second)
                };
            }
            _ => {}
        }
        self.eval(test, scope).truthy()
    }

    fn if_statement(&self, nd: &Nd, scope: &Rc<Scope>) -> Flow {
        let reads = self.header_reads();
        let known = match nd.field("condition") {
            Some(condition) => self.condition(&condition, scope),
            None => None,
        };
        let mut now = self.header_reads();
        let reads = now.split_off(reads.len().min(now.len()));
        let then = nd.field("consequence");
        let other = nd.field("alternative").and_then(|e| {
            if e.is("else_clause") {
                e.kids().first().cloned()
            } else {
                Some(e)
            }
        });
        let run = |part: &Option<Nd>| match part {
            Some(part) => self.exec(part, scope),
            None => Flow::Next,
        };
        match known {
            Some(true) => {
                let flow = run(&then);
                // An application that runs did not fail while it started.
                if !self.following() && then.as_ref().is_some_and(gives_up) {
                    return Flow::Next;
                }
                flow
            }
            Some(false) => run(&other),
            None => {
                let before = self.refusals();
                let first = self.maybe(|| run(&then));
                let after = self.refusals();
                let second = self.maybe(|| run(&other));
                if let (true, Some(condition)) = (self.following(), nd.field("condition")) {
                    if after > before || self.refusals() > after {
                        self.guarded(&condition, scope, reads);
                    }
                }
                let ends = matches!(first, Flow::Return)
                    || then.as_ref().is_some_and(|t| {
                        [".throw(", "error(", "abort("]
                            .iter()
                            .any(|w| t.text().contains(w))
                    });
                if let (true, true, Some(condition)) =
                    (ends, self.following(), nd.field("condition"))
                {
                    self.turned_away(&condition, scope);
                }
                match (first, second) {
                    (Flow::Return, Flow::Return) => Flow::Return,
                    _ => Flow::Next,
                }
            }
        }
    }

    fn switch_statement(&self, nd: &Nd, scope: &Rc<Scope>) -> Flow {
        let subject = match nd.field("value") {
            Some(value) => self.eval(&value, scope),
            None => Val::Nothing,
        };
        let on_method = matches!(subject.as_http(), Some(Http::Method));
        let Some(body) = nd.field("body") else {
            return Flow::Next;
        };
        let inner = Scope::new(Some(Rc::clone(scope)), scope.module);
        let cases = body.kids();
        let mut matched = false;
        let mut all_return = true;
        let mut has_default = false;
        let subject = match (on_method, self.method_now()) {
            (true, Some(now)) => Val::str(now),
            _ => subject,
        };
        let on_path = Js::is_path(&subject);
        let same = |label: &Val| {
            if on_path {
                self.compare(&subject, label) == Some(true)
            } else {
                label.display() == subject.display()
            }
        };
        let mut sure = subject.display().is_some()
            || on_path && self.compare(&subject, &Val::str("/")).is_some();
        for case in &cases {
            let label = case.field("value").map(|v| self.eval(&v, &inner));
            has_default |= label.is_none();
            if let (true, Some(label), Some(code)) = (on_path, &label, case.field("value")) {
                self.path_asked(label, code.text(), &code.f.rel, code.line());
            }
            if let Some(label) = &label {
                if on_method {
                    if let Some(name) = label.as_str() {
                        self.note(|r| push_new(&mut r.methods, name.to_uppercase()));
                    }
                }
                if label.display().is_none() {
                    sure = false;
                }
            }
            if sure && !matched {
                match &label {
                    Some(label) if same(label) => matched = true,
                    Some(_) => continue,
                    None => {
                        // The default applies when no other case does.
                        let any = cases.iter().any(|c| {
                            c.field("value")
                                .is_some_and(|v| same(&self.eval(&v, &inner)))
                        });
                        if any {
                            continue;
                        }
                        matched = true;
                    }
                }
            }
            let run = || {
                for item in case.fields("body") {
                    match self.exec(&item, &inner) {
                        Flow::Next => {}
                        other => return other,
                    }
                }
                Flow::Next
            };
            if sure {
                match run() {
                    Flow::Next => {}
                    Flow::Break => return Flow::Next,
                    other => return other,
                }
            } else {
                match self.maybe(run) {
                    Flow::Return => {}
                    // An empty case falls into the next one.
                    Flow::Next if case.fields("body").is_empty() => {}
                    _ => all_return = false,
                }
            }
        }
        if !sure && has_default && all_return && !cases.is_empty() {
            Flow::Return
        } else {
            Flow::Next
        }
    }

    fn for_in(&self, nd: &Nd, scope: &Rc<Scope>) -> Flow {
        let over = match nd.field("right") {
            Some(right) => self.eval(&right, scope),
            None => Val::Nothing,
        };
        if let (true, Some(Http::Request(_))) = (self.following(), over.as_http()) {
            // for await (const piece of request)
            self.note(|r| {
                r.body_raw = true;
                r.body_whole = true;
            });
        }
        let by_key = nd.field("operator").is_some_and(|o| o.text() == "in");
        let items: Option<Vec<Val>> = match &over {
            Val::List(l) if by_key => {
                let count = l.borrow().len();
                Some((0..count).map(|i| Val::str(i.to_string())).collect())
            }
            Val::List(l) => Some(l.borrow().clone()),
            Val::Map(m) if by_key => {
                Some(m.items.borrow().iter().map(|(k, _)| Val::str(k)).collect())
            }
            Val::Map(m) => Some(
                m.items
                    .borrow()
                    .iter()
                    .map(|(k, v)| Val::list(vec![Val::str(k), v.clone()]))
                    .collect(),
            ),
            Val::Module(id) if by_key => Some(self.module_names(*id)),
            Val::Nothing | Val::Null => Some(Vec::new()),
            _ => None,
        };
        // What is empty here is filled while the program runs.
        let items = items.filter(|i| {
            let holds = matches!(&over, Val::List(_) | Val::Map(_));
            !(i.is_empty() && holds && self.following())
        });
        let sure = items.is_some();
        let items = items.unwrap_or_else(|| vec![self.element_of(&over)]);
        let (Some(left), Some(body)) = (nd.field("left"), nd.field("body")) else {
            return Flow::Next;
        };
        for item in items.into_iter().take(5_000) {
            let inner = Scope::new(Some(Rc::clone(scope)), scope.module);
            self.bind(&left, item, &inner);
            let flow = if sure {
                self.exec(&body, &inner)
            } else {
                self.maybe(|| self.exec(&body, &inner))
            };
            match flow {
                Flow::Return if sure => return Flow::Return,
                Flow::Break => break,
                _ => {}
            }
        }
        Flow::Next
    }

    fn repeat(
        &self,
        nd: &Nd,
        scope: &Rc<Scope>,
        condition: Option<&Nd>,
        increment: Option<&Nd>,
    ) -> Flow {
        let Some(body) = nd.field("body") else {
            return Flow::Next;
        };
        for _ in 0..5_000 {
            let go = match condition {
                Some(c) if !c.is("empty_statement") => self.eval(c, scope).truthy(),
                _ => None,
            };
            match go {
                Some(false) => return Flow::Next,
                Some(true) => match self.exec(&body, scope) {
                    Flow::Return => return Flow::Return,
                    Flow::Break => return Flow::Next,
                    _ => {}
                },
                None => {
                    self.maybe(|| self.exec(&body, scope));
                    return Flow::Next;
                }
            }
            match increment {
                Some(step) => {
                    self.eval(step, scope);
                }
                // Without a counter nothing here would ever end the loop.
                None => return Flow::Next,
            }
        }
        Flow::Next
    }

    fn export(&self, nd: &Nd, scope: &Rc<Scope>) {
        let exports = Rc::clone(&self.module_at(scope.module).exports);
        let default = nd.has_token("default");
        if let Some(decl) = nd.field("declaration") {
            match decl.kind() {
                "function_declaration" | "generator_function_declaration" => {}
                "class_declaration" | "abstract_class_declaration" | "class" => {
                    let val = self.class(&decl, scope, nd.fields("decorator"));
                    let name = decl.field_text("name");
                    exports.set(if default { "default" } else { &name }, val);
                }
                "lexical_declaration" | "variable_declaration" => {
                    self.exec(&decl, scope);
                    for item in decl.kids() {
                        if let Some(name) = item.field("name") {
                            for bound in names_in(&name) {
                                if let Some(val) = scope.get(&bound) {
                                    exports.set(&bound, val);
                                }
                            }
                        }
                    }
                }
                _ => {
                    self.exec(&decl, scope);
                    let name = decl.field_text("name");
                    if let Some(val) = scope.get(&name) {
                        exports.set(if default { "default" } else { &name }, val);
                    }
                }
            }
            return;
        }
        if let Some(value) = nd.field("value") {
            let val = if value.is("class") {
                self.class(&value, scope, nd.fields("decorator"))
            } else {
                self.eval(&value, scope)
            };
            exports.set("default", val);
            return;
        }
        if nd.has_token("=") {
            // TypeScript's form of assigning module.exports.
            if let Some(value) = nd.kids().last() {
                let val = self.eval(value, scope);
                *self.module_at(scope.module).whole.borrow_mut() = Some(val);
            }
            return;
        }
        if nd.field("source").is_none() {
            if let Some(clause) = nd.kid("export_clause") {
                for spec in clause.kids() {
                    let name = spec.field_text("name");
                    let alias = spec.field_text("alias");
                    if let Some(val) = self.name_in(&name, scope) {
                        exports.set(if alias.is_empty() { &name } else { &alias }, val);
                    }
                }
            }
        }
    }

    fn enumeration(&self, nd: &Nd, scope: &Rc<Scope>) {
        let mut items = Vec::new();
        let mut next = 0i64;
        if let Some(body) = nd.field("body") {
            for kid in body.kids() {
                if kid.is("enum_assignment") {
                    let name = key_text(&kid.field_text("name"));
                    let val = match kid.field("value") {
                        Some(value) => self.eval(&value, scope),
                        None => Val::Num(next as f64),
                    };
                    if let Some(i) = val.as_int() {
                        next = i + 1;
                    }
                    items.push((name, val));
                } else {
                    items.push((key_text(kid.text()), Val::Num(next as f64)));
                    next += 1;
                }
            }
        }
        scope.declare(&nd.field_text("name"), Val::map(items));
    }

    fn namespace(&self, nd: &Nd, scope: &Rc<Scope>) {
        let (Some(body), name) = (nd.field("body"), nd.field_text("name")) else {
            return;
        };
        let inner = Scope::new(Some(Rc::clone(scope)), scope.module);
        for item in body.kids() {
            let decl = item.field("declaration").unwrap_or(item);
            self.hoist(&decl, &inner);
            self.exec(&decl, &inner);
        }
        let mut items: Vec<(String, Val)> = inner
            .vars
            .borrow()
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        items.sort_by(|a, b| a.0.cmp(&b.0));
        scope.declare(&name, Val::map(items));
    }

    // ----- Functions and classes -----

    pub fn function(&self, nd: &Nd, scope: &Rc<Scope>, name: &str) -> Val {
        Val::Func(Rc::new(Func {
            name: name.to_owned(),
            nd: nd.clone(),
            scope: Rc::clone(scope),
            this: None,
            owner: None,
            module: scope.module,
            decorators: Vec::new(),
            props: RefCell::new(Vec::new()),
        }))
    }

    pub fn class(&self, nd: &Nd, scope: &Rc<Scope>, outer: Vec<Nd>) -> Val {
        let name = nd.field_text("name");
        let mut bases = Vec::new();
        for heritage in nd.kids().iter().filter(|k| k.is("class_heritage")) {
            for kid in heritage.kids() {
                if kid.is("extends_clause") {
                    if let Some(value) = kid.field("value") {
                        bases.push(self.eval(&value, scope));
                    }
                } else if !kid.is("implements_clause") {
                    bases.push(self.eval(&kid, scope));
                }
            }
        }
        let mut marks: Vec<Nd> = outer;
        marks.extend(nd.fields("decorator"));
        self.applied.borrow_mut().clear();
        let decorators = self.decorators(&marks, scope);
        let on_class = self.applied.take();
        let mut on_members: Vec<(String, Val, Vec<Val>)> = Vec::new();
        let class = Rc::new(Class {
            name: name.clone(),
            nd: nd.clone(),
            scope: Rc::clone(scope),
            module: scope.module,
            bases,
            decorators,
            methods: RefCell::new(Vec::new()),
            statics: RefCell::new(Vec::new()),
            above: std::cell::OnceCell::new(),
        });
        self.classes.borrow_mut().push(Rc::clone(&class));
        let val = Val::Class(Rc::clone(&class));
        if !name.is_empty() {
            scope.declare(&name, val.clone());
        }
        let Some(body) = nd.field("body") else {
            return val;
        };
        let mut pending: Vec<Nd> = Vec::new();
        for item in body.kids() {
            match item.kind() {
                "decorator" => pending.push(item),
                "method_definition" => {
                    let mut marks = std::mem::take(&mut pending);
                    marks.extend(item.fields("decorator"));
                    let method = item
                        .field("name")
                        .map(|n| self.property_name(&n, scope))
                        .unwrap_or_default();
                    let func = Rc::new(Func {
                        name: method.clone(),
                        nd: item.clone(),
                        scope: Rc::clone(scope),
                        this: None,
                        owner: Some(Rc::clone(&class)),
                        module: scope.module,
                        decorators: self.decorators(&marks, scope),
                        props: RefCell::new(Vec::new()),
                    });
                    let on_method = self.applied.take();
                    if !on_method.is_empty() {
                        on_members.push((method.clone(), Val::Func(Rc::clone(&func)), on_method));
                    }
                    if item.has_token("static") {
                        put(
                            &mut class.statics.borrow_mut(),
                            &method,
                            bind(&func, val.clone()),
                        );
                    } else {
                        class.methods.borrow_mut().push((method, func));
                    }
                }
                "public_field_definition" | "field_definition" => {
                    pending.clear();
                    if item.has_token("static") {
                        let name = field_name(&item);
                        let inner = Scope::new(Some(Rc::clone(scope)), scope.module);
                        inner.declare("this", val.clone());
                        let fixed = match item.field("value") {
                            Some(value) => self.eval(&value, &inner),
                            None => Val::Nothing,
                        };
                        put(&mut class.statics.borrow_mut(), &name, fixed);
                    }
                }
                "class_static_block" => {
                    if let Some(block) = item.field("body") {
                        let inner = Scope::new(Some(Rc::clone(scope)), scope.module);
                        inner.declare("this", val.clone());
                        self.exec(&block, &inner);
                    }
                }
                _ => pending.clear(),
            }
        }
        self.decorate(&class, on_members, on_class);
        val
    }

    /// Run the decorators that are functions of the repository: some register
    /// routes, some leave notes that are read when the routes are made.
    fn decorate(
        &self,
        class: &Rc<Class>,
        members: Vec<(String, Val, Vec<Val>)>,
        on_class: Vec<Val>,
    ) {
        if self.following() || members.is_empty() && on_class.is_empty() {
            return;
        }
        let me = Val::Class(Rc::clone(class));
        let legacy = self.project.legacy_decorators(&class.nd.f.rel);
        let context = |kind: &str, name: &str| {
            Val::map(vec![
                ("kind".to_owned(), Val::str(kind)),
                ("name".to_owned(), Val::str(name)),
                ("static".to_owned(), Val::Bool(false)),
                ("private".to_owned(), Val::Bool(false)),
                (
                    "addInitializer".to_owned(),
                    Val::ext("%global", &["%decorator", "addInitializer"]),
                ),
            ])
        };
        self.initial.borrow_mut().clear();
        for (name, func, marks) in members {
            for mark in marks.into_iter().rev() {
                let args = if legacy {
                    let member = Val::map(vec![("value".to_owned(), func.clone())]);
                    vec![me.clone(), Val::str(&name), member]
                } else {
                    vec![func.clone(), context("method", &name)]
                };
                self.call_val(&mark, args, None);
            }
        }
        for mark in on_class.into_iter().rev() {
            let args = if legacy {
                vec![me.clone()]
            } else {
                vec![me.clone(), context("class", &class.name)]
            };
            self.call_val(&mark, args, None);
        }
        let initial = self.initial.take();
        if !initial.is_empty() {
            put(
                &mut class.statics.borrow_mut(),
                "%initial",
                Val::list(initial),
            );
        }
    }

    /// A generator gives one more value, or all of another one.
    pub fn yielded(&self, val: &Val, all: bool) {
        if let Some(list) = self.yields.borrow_mut().last_mut() {
            match val {
                Val::List(more) if all => list.extend(more.borrow().iter().cloned()),
                one => list.push(one.clone()),
            }
        }
    }

    /// Something a decorator wants to run for every new instance.
    pub fn on_new_instance(&self, func: Val) {
        self.initial.borrow_mut().push(func);
    }

    pub fn decorators(&self, marks: &[Nd], scope: &Rc<Scope>) -> Vec<(Val, u32)> {
        marks
            .iter()
            .filter_map(|m| {
                let inner = m.kids().into_iter().next()?;
                let val = self.eval(&inner, scope);
                if val.origin().is_some() {
                    return Some((val, m.line()));
                }
                if val.is_callable() {
                    self.applied.borrow_mut().push(val);
                }
                // A decorator of the repository itself is known by its name.
                let (callee, args) = if inner.is("call_expression") {
                    let args = inner
                        .field("arguments")
                        .map(|a| self.arguments(&a, scope))
                        .unwrap_or_default();
                    (inner.field_text("function"), args)
                } else {
                    (inner.text().to_owned(), Vec::new())
                };
                let made = Val::call(Val::ext("%local", &[&callee]), args, Vec::new(), Some(m));
                Some((made, m.line()))
            })
            .collect()
    }

    /// Make an instance of a class of the repository.
    pub fn instance(&self, class: &Rc<Class>, args: Vec<Val>, at: Option<&Nd>) -> Val {
        let inst = Rc::new(Inst {
            class: Rc::clone(class),
            props: RefCell::new(Vec::new()),
        });
        let val = Val::Inst(Rc::clone(&inst));
        self.construct(&inst, class, args, at);
        for func in class
            .find_fixed("%initial")
            .map(|i| i.items())
            .unwrap_or_default()
        {
            if let Val::Func(func) = &func {
                self.call_func(func, Vec::new(), Some(val.clone()), at);
            }
        }
        val
    }

    fn construct(&self, inst: &Rc<Inst>, class: &Rc<Class>, args: Vec<Val>, at: Option<&Nd>) {
        let base = class.bases.first().cloned();
        match class.method("constructor") {
            Some(ctor) => {
                if base.is_none() {
                    self.fields(inst, class);
                }
                self.call_func(&ctor, args, Some(Val::Inst(Rc::clone(inst))), at);
            }
            None => {
                if let Some(base) = base {
                    self.construct_base(inst, &base, args, at);
                }
                self.fields(inst, class);
            }
        }
    }

    fn construct_base(&self, inst: &Rc<Inst>, base: &Val, args: Vec<Val>, at: Option<&Nd>) {
        match base {
            Val::Class(class) => self.construct(inst, class, args, at),
            other => {
                // A class built on a framework's application or router is one.
                let made = self.call_val(other, args, at);
                let key = if made.as_router().is_some() {
                    "%router"
                } else {
                    "%base"
                };
                put(&mut inst.props.borrow_mut(), key, made);
            }
        }
    }

    /// Set the fields a class declares.
    fn fields(&self, inst: &Rc<Inst>, class: &Rc<Class>) {
        let Some(body) = class.nd.field("body") else {
            return;
        };
        let scope = Scope::new(Some(Rc::clone(&class.scope)), class.module);
        scope.declare("this", Val::Inst(Rc::clone(inst)));
        scope.declare("%owner", Val::Class(Rc::clone(class)));
        for item in body.kids() {
            if !matches!(item.kind(), "public_field_definition" | "field_definition")
                || item.has_token("static")
            {
                continue;
            }
            let name = field_name(&item);
            let declared = item.field("type").and_then(|t| t.kids().first().cloned());
            let val = match (item.field("value"), declared) {
                (Some(value), declared) => {
                    let val = self.eval(&value, &scope);
                    if let Some(item) = declared.and_then(|ty| self.item_type(&ty, &scope)) {
                        self.holds(&val, item);
                    }
                    val
                }
                (None, Some(ty)) => Val::typed(self.type_here(&ty, &scope), Some(&item)),
                (None, None) => Val::Nothing,
            };
            put(&mut inst.props.borrow_mut(), &name, val);
        }
    }

    pub fn params_of(&self, func: &Nd) -> Vec<ParamDecl> {
        if let Some(one) = func.field("parameter") {
            return vec![ParamDecl {
                pattern: one,
                ty: None,
                default: None,
                rest: false,
                optional: false,
                decorators: Vec::new(),
                property: false,
            }];
        }
        let Some(list) = func.field("parameters") else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for item in list.kids() {
            let mut decl = match item.kind() {
                "required_parameter" | "optional_parameter" => {
                    let Some(pattern) = item.field("pattern").or_else(|| item.field("name")) else {
                        continue;
                    };
                    // TypeScript's own this parameter is not an argument.
                    if pattern.is("this") {
                        continue;
                    }
                    ParamDecl {
                        pattern,
                        ty: item.field("type").and_then(|t| t.kids().first().cloned()),
                        default: item.field("value"),
                        rest: false,
                        optional: item.is("optional_parameter"),
                        decorators: item.fields("decorator"),
                        property: item.kid("accessibility_modifier").is_some()
                            || item.has_token("readonly"),
                    }
                }
                _ => ParamDecl {
                    pattern: item.clone(),
                    ty: None,
                    default: None,
                    rest: false,
                    optional: false,
                    decorators: Vec::new(),
                    property: false,
                },
            };
            if decl.pattern.is("assignment_pattern") {
                decl.default = decl.pattern.field("right");
                if let Some(left) = decl.pattern.field("left") {
                    decl.pattern = left;
                }
            }
            if decl.pattern.is("rest_pattern") {
                decl.rest = true;
                if let Some(inner) = decl.pattern.kids().first().cloned() {
                    decl.pattern = inner;
                }
            }
            out.push(decl);
        }
        out
    }

    /// Call a function of the repository.
    pub fn call_func(
        &self,
        func: &Rc<Func>,
        args: Vec<Val>,
        this: Option<Val>,
        at: Option<&Nd>,
    ) -> Val {
        let Some(key) = self.call_key(func, &args, this.as_ref()) else {
            return self.fuel.part(|| self.call_func_in(func, args, this, at)).0;
        };
        let again = match self.known_calls.borrow().get(&key) {
            Some(Known::Same(val, record)) => {
                self.note(|r| r.absorb((**record).clone()));
                return val.clone();
            }
            Some(Known::Once) => true,
            Some(Known::Never) | None => false,
        };
        let idle = self
            .idle
            .borrow()
            .get(&func.nd.id())
            .is_some_and(|n| *n >= IDLE);
        if idle {
            return Val::Nothing;
        }
        if again {
            return self.call_again(key, func, args, this, at);
        }
        self.known_calls
            .borrow_mut()
            .entry(key)
            .or_insert(Known::Once);
        self.records.borrow_mut().push(Record::default());
        let (val, _) = self.call_aside(func, args, this, at);
        let record = self.records.borrow_mut().pop().unwrap_or_default();
        self.count_idle(
            func,
            record.is_empty() && matches!(val, Val::Nothing | Val::Null),
        );
        self.note(|r| r.go_on(record));
        val
    }

    /// A function such as one that writes a log changes nothing a client sees.
    /// After it has done so many times it is not followed any more.
    fn count_idle(&self, func: &Rc<Func>, nothing: bool) {
        let mut idle = self.idle.borrow_mut();
        let count = idle.entry(func.nd.id()).or_insert(0);
        *count = if nothing { *count + 1 } else { 0 };
    }

    /// A call that was made before: follow it once more, by itself, so that
    /// what it does can be used again.
    fn call_again(
        &self,
        key: String,
        func: &Rc<Func>,
        args: Vec<Val>,
        this: Option<Val>,
        at: Option<&Nd>,
    ) -> Val {
        let state = || {
            let thrown = self
                .trying
                .borrow()
                .iter()
                .map(|t| t.thrown.len())
                .sum::<usize>();
            (
                thrown,
                self.undo.borrow().len(),
                locals(&self.shared.borrow(), "local:"),
            )
        };
        let before = state();
        self.records.borrow_mut().push(Record::default());
        let (val, short) = self.call_aside(func, args.clone(), this.clone(), at);
        let record = self.records.borrow_mut().pop().unwrap_or_default();
        let same = !short
            && record.stands_alone()
            && state() == before
            && self.call_key(func, &args, this.as_ref()).as_ref() == Some(&key);
        let shows_nothing = record.is_empty() && matches!(val, Val::Nothing | Val::Null);
        self.count_idle(func, shows_nothing);
        let known = if same {
            Known::Same(val.clone(), Box::new(record.clone()))
        } else {
            Known::Never
        };
        self.known_calls.borrow_mut().insert(key, known);
        self.note(|r| r.go_on(record));
        val
    }

    /// Run a call that does not have the request. Tells also whether another
    /// handler may see more of it.
    fn call_aside(
        &self,
        func: &Rc<Func>,
        args: Vec<Val>,
        this: Option<Val>,
        at: Option<&Nd>,
    ) -> (Val, bool) {
        let (val, cut, short) = self.fuel.aside(|| self.call_func_in(func, args, this, at));
        if cut {
            self.notes.borrow_mut().insert(SIDE_CUT.to_owned());
        }
        (val, short)
    }

    /// What tells one call of a handler from another; none for a call that has
    /// the request in its hands.
    fn call_key(&self, func: &Rc<Func>, args: &[Val], this: Option<&Val>) -> Option<String> {
        if !self.following()
            || func.scope.parent.is_some()
            || self.running.borrow().contains(&func.nd.id())
        {
            return None;
        }
        let mut key = format!(
            "{:?} {:?} {} {} {}",
            func.nd.id(),
            self.method.borrow(),
            self.family_now(),
            self.unsure.get() > 0,
            self.trying.borrow().is_empty(),
        );
        let mut left = 60;
        let good = this
            .or(func.this.as_ref())
            .into_iter()
            .chain(args)
            .all(|v| {
                key.push(' ');
                v.mark(&mut key, &mut left)
            });
        good.then_some(key)
    }

    fn call_func_in(
        &self,
        func: &Rc<Func>,
        args: Vec<Val>,
        this: Option<Val>,
        at: Option<&Nd>,
    ) -> Val {
        let id = func.nd.id();
        let again = self.running.borrow().iter().filter(|r| **r == id).count();
        // While the program loads a function may walk through a list by itself.
        let most = if self.following() { 2 } else { 40 };
        if again > most || self.depth.get() > MAX_DEPTH || !self.step() || self.too_deep(at) {
            return self
                .declared_result(func)
                .unwrap_or_else(|| Val::opaque(at));
        }
        self.running.borrow_mut().push(id);
        self.depth.set(self.depth.get() + 1);
        self.returns.borrow_mut().push(Vec::new());
        let gives_more = func.nd.kind().starts_with("generator") || func.nd.has_token("*");
        if gives_more {
            self.yields.borrow_mut().push(Vec::new());
        }

        let scope = Scope::new(Some(Rc::clone(&func.scope)), func.module);
        if !func.nd.is("arrow_function") {
            let this = this.or_else(|| func.this.clone()).unwrap_or(Val::Nothing);
            scope.declare("this", this);
            scope.declare("arguments", Val::list(args.clone()));
        }
        if let Some(owner) = &func.owner {
            scope.declare("%owner", Val::Class(Rc::clone(owner)));
        }
        if func.nd.is("function_expression") && !func.name.is_empty() {
            scope.declare(&func.name, Val::Func(Rc::clone(func)));
        }
        let mut args = args.into_iter();
        for decl in self.params_of(&func.nd) {
            let mut val = if decl.rest {
                Val::list(args.by_ref().collect())
            } else {
                args.next().unwrap_or(Val::Nothing)
            };
            if matches!(val, Val::Nothing) {
                if let Some(default) = &decl.default {
                    val = self.eval(default, &scope);
                }
            }
            if let (Some(ty), false) = (&decl.ty, decl.rest) {
                if !self.following() || !tells_more(&val) {
                    val = self.with_type(val, ty, &scope);
                }
            }
            if decl.property {
                if let Some(Val::Inst(inst)) = scope.get("this") {
                    put(
                        &mut inst.props.borrow_mut(),
                        decl.pattern.text(),
                        val.clone(),
                    );
                }
            }
            self.bind(&decl.pattern, val, &scope);
        }
        if let Some(body) = func.nd.field("body") {
            if body.is("statement_block") {
                self.block(&body, &scope);
            } else {
                let val = self.eval(&body, &scope);
                self.give(val);
            }
        }
        let given = self.returns.borrow_mut().pop().unwrap_or_default();
        self.depth.set(self.depth.get() - 1);
        self.running.borrow_mut().pop();
        if gives_more {
            let all = self.yields.borrow_mut().pop().unwrap_or_default();
            if !all.is_empty() {
                return Val::list(all);
            }
        }

        if self.following() {
            if let Some(declared) = self.declared_result(func) {
                return declared;
            }
            let some: Vec<Val> = given
                .iter()
                .filter(|v| !matches!(v, Val::Nothing))
                .cloned()
                .collect();
            return Val::one_of(some);
        }
        // A switch that is on or off depending on a setting.
        let switch = |on: bool| given.iter().any(|v| matches!(v, Val::Bool(b) if *b == on));
        if switch(true) && switch(false) {
            return Val::one_of(vec![Val::Bool(true), Val::Bool(false)]);
        }
        // The last one is the one without a condition.
        given
            .iter()
            .rev()
            .find(|v| !v.is_nothing() && !v.is_opaque())
            .or_else(|| given.last())
            .cloned()
            .unwrap_or(Val::Nothing)
    }

    /// Call whatever a value is.
    pub fn call_val(&self, callee: &Val, args: Vec<Val>, at: Option<&Nd>) -> Val {
        if self.too_deep(at) {
            return Val::opaque(at);
        }
        match callee {
            Val::Func(func) => self.call_func(func, args, None, at),
            Val::Class(class) => self.instance(class, args, at),
            Val::OneOf(all) => {
                let out = all
                    .iter()
                    .filter(|v| !v.is_nothing())
                    .map(|v| self.call_val(v, args.clone(), at))
                    .collect();
                Val::one_of(out)
            }
            Val::Sym(sym) => match &sym.kind {
                SymKind::Http(what) => self.http_call(what, "", args, at),
                SymKind::Member { of, name } => {
                    let (of, name) = (of.clone(), name.clone());
                    self.call_method(&of, &name, args, at)
                }
                _ => self.library_call(callee, args, at),
            },
            Val::Router(router) => self.router_call(router, "()", args, at),
            Val::Map(map) => match map.get("%called").or_else(|| map.get("default")) {
                Some(inner) if map.get("%called").is_some() => inner,
                Some(inner) if !matches!(inner, Val::Map(_)) => self.call_val(&inner, args, at),
                _ => Val::opaque(at),
            },
            Val::Module(id) => match self.export_of(*id, "default") {
                Some(inner) if !matches!(inner, Val::Module(_)) => self.call_val(&inner, args, at),
                _ => Val::opaque(at),
            },
            _ => {
                self.outside(&args);
                Val::opaque(at)
            }
        }
    }

    /// Values were given to code that is not followed: functions among them
    /// may be called, and parts of the request are used in an unknown way.
    pub fn outside(&self, args: &[Val]) {
        for arg in args {
            match arg {
                Val::Func(func) => {
                    let id = func.nd.id();
                    let first = self.called_back.borrow_mut().insert(id);
                    if !first && !self.following() {
                        continue;
                    }
                    if self.following() && self.running.borrow().contains(&id) {
                        continue;
                    }
                    let func = Rc::clone(func);
                    self.maybe(|| {
                        self.call_func(&func, Vec::new(), None, None);
                        Flow::Next
                    });
                }
                Val::Sym(sym) => {
                    if let SymKind::Http(what) = &sym.kind {
                        self.whole_part(what);
                        if matches!(
                            what,
                            Http::Response(_) | Http::Request(_) | Http::Context(_)
                        ) && self.following()
                        {
                            self.shared
                                .borrow_mut()
                                .insert(HANDED.to_owned(), Val::Bool(true));
                        }
                    }
                }
                Val::Map(map) => {
                    let parts: Vec<Http> = map
                        .items
                        .borrow()
                        .iter()
                        .filter_map(|(_, v)| v.as_http().cloned())
                        .collect();
                    for part in parts {
                        self.whole_part(&part);
                        if matches!(
                            part,
                            Http::Response(_) | Http::Request(_) | Http::Context(_)
                        ) && self.following()
                        {
                            self.shared
                                .borrow_mut()
                                .insert(HANDED.to_owned(), Val::Bool(true));
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Whether the call at a place went to code of the repository.
    pub fn kept_by_own_code(&self, file: &str, line: u32) -> bool {
        self.shared
            .borrow()
            .contains_key(&format!("own:{file}:{line}"))
    }

    /// Run a method of an object, a class or anything else.
    pub fn method_of(&self, owner: &Val, name: &str) -> Option<Rc<Func>> {
        match owner {
            Val::Inst(inst) => inst.class.find_method(name),
            Val::Class(class) => class.find_method(name),
            _ => None,
        }
    }

    // ----- Patterns -----

    /// Give the names in a pattern their part of a value.
    pub fn bind(&self, pattern: &Nd, val: Val, scope: &Rc<Scope>) {
        match pattern.kind() {
            "identifier" | "shorthand_property_identifier_pattern" => {
                scope.declare(pattern.text(), val);
            }
            "assignment_pattern" => {
                let val = self.or_default(val, pattern.field("right"), scope);
                if let Some(left) = pattern.field("left") {
                    self.bind(&left, val, scope);
                }
            }
            "object_pattern" => {
                let mut taken = Vec::new();
                for item in pattern.kids() {
                    match item.kind() {
                        "shorthand_property_identifier_pattern" => {
                            let name = item.text().to_owned();
                            let part = self.get(&val, &name, Some(&item));
                            taken.push(name.clone());
                            scope.declare(&name, part);
                        }
                        "object_assignment_pattern" => {
                            let Some(left) = item.field("left") else {
                                continue;
                            };
                            let name = left.text().to_owned();
                            let part = self.get(&val, &name, Some(&item));
                            taken.push(name);
                            let part = self.or_default(part, item.field("right"), scope);
                            self.bind(&left, part, scope);
                        }
                        "pair_pattern" => {
                            let (Some(key), Some(value)) = (item.field("key"), item.field("value"))
                            else {
                                continue;
                            };
                            let name = self.property_name(&key, scope);
                            let part = self.get(&val, &name, Some(&item));
                            taken.push(name);
                            self.bind(&value, part, scope);
                        }
                        "rest_pattern" => {
                            let rest = match &val {
                                Val::Map(map) => Val::map(
                                    map.items
                                        .borrow()
                                        .iter()
                                        .filter(|(k, _)| !taken.contains(k))
                                        .cloned()
                                        .collect(),
                                ),
                                other => {
                                    if let Some(what) = other.as_http() {
                                        self.whole_part(what);
                                    }
                                    other.clone()
                                }
                            };
                            if let Some(name) = item.kids().first() {
                                self.bind(name, rest, scope);
                            }
                        }
                        _ => {}
                    }
                }
            }
            "array_pattern" => {
                // A hole at the start is common for pairs of which only the
                // second part is used.
                let holes = pattern.text()[1..]
                    .trim_start()
                    .chars()
                    .take_while(|c| *c == ',')
                    .count();
                for (i, item) in pattern.kids().iter().enumerate() {
                    if item.is("rest_pattern") {
                        let rest = match &val {
                            Val::List(l) => {
                                Val::list(l.borrow().iter().skip(i + holes).cloned().collect())
                            }
                            other => other.clone(),
                        };
                        if let Some(name) = item.kids().first() {
                            self.bind(name, rest, scope);
                        }
                    } else {
                        let part = self.index(&val, i + holes);
                        self.bind(item, part, scope);
                    }
                }
            }
            "required_parameter" | "optional_parameter" => {
                if let Some(inner) = pattern.field("pattern") {
                    self.bind(&inner, val, scope);
                }
            }
            "member_expression" | "subscript_expression" => self.assign(pattern, val, scope),
            "lexical_declaration" | "variable_declaration" => {
                for kid in pattern.kids() {
                    if let Some(name) = kid.field("name") {
                        self.bind(&name, val.clone(), scope);
                    }
                }
            }
            _ => {}
        }
    }

    fn or_default(&self, val: Val, default: Option<Nd>, scope: &Rc<Scope>) -> Val {
        let Some(default) = default else { return val };
        if matches!(val, Val::Nothing) {
            return self.eval(&default, scope);
        }
        if let Some(Http::Field(slot, name)) = val.as_http().cloned() {
            let other = self.eval(&default, scope);
            self.field_default(slot, &name, &other);
        }
        // const { API_BASE = '/api' } = process.env
        if !self.following() && matches!(val.as_sym().map(|s| &s.kind), Some(SymKind::Env(_))) {
            let other = self.eval(&default, scope);
            if !other.is_opaque() {
                self.default_taken(&val, &other);
                return other;
            }
        }
        val
    }

    /// The name of a property, which may be computed.
    pub fn property_name(&self, key: &Nd, scope: &Rc<Scope>) -> String {
        match key.kind() {
            "computed_property_name" => match key.kids().first() {
                Some(inner) => {
                    let val = self.eval(inner, scope);
                    val.display().unwrap_or_else(|| match val.ext_name() {
                        // celebrate's Segments and the like keep their name.
                        Some((_, name)) => name,
                        None => inner.text().to_owned(),
                    })
                }
                None => String::new(),
            },
            "string" => ast::string_value(key).unwrap_or_default(),
            _ => key_text(key.text()),
        }
    }

    // ----- Members -----

    /// One item of a list-like value.
    pub fn index(&self, val: &Val, i: usize) -> Val {
        match val {
            Val::List(l) => l.borrow().get(i).cloned().unwrap_or(Val::Nothing),
            // What match() of a text gave
            Val::Map(map) if map.get("index").is_some() && map.get("0").is_some() => {
                map.get(&i.to_string()).unwrap_or(Val::Nothing)
            }
            Val::Nothing | Val::Null => Val::Nothing,
            other => match other.as_sym().and_then(|s| s.ty.clone()) {
                Some(ty) => match self.element_type(&ty, Some(i)) {
                    Some(inner) => Val::typed(inner, None),
                    None => Val::opaque(None),
                },
                None => Val::opaque(None),
            },
        }
    }

    /// Any item of a value that is gone through.
    /// What ...values puts into a list.
    pub fn spread(&self, val: &Val) -> Vec<Val> {
        self.deeper(vec![Val::opaque(None)], || self.spread_in(val))
    }

    fn spread_in(&self, val: &Val) -> Vec<Val> {
        match val {
            Val::OneOf(all) => all.iter().flat_map(|v| self.spread(v)).collect(),
            Val::Map(map) if map.get("%reply").is_none() => map
                .items
                .borrow()
                .iter()
                .map(|(key, val)| Val::list(vec![Val::str(key), val.clone()]))
                .collect(),
            Val::Sym(sym) => match sym.ty.as_ref().and_then(|ty| self.element_type(ty, None)) {
                Some(inner) => vec![Val::typed(inner, None)],
                None => vec![val.clone()],
            },
            _ => val.items(),
        }
    }

    pub fn element_of(&self, val: &Val) -> Val {
        match val {
            Val::List(l) => {
                let items = l.borrow().clone();
                if items.is_empty() {
                    Val::opaque(None)
                } else {
                    Val::one_of(items)
                }
            }
            Val::Sym(sym) => match &sym.ty {
                Some(ty) => match self.element_type(ty, None) {
                    Some(inner) => Val::typed(inner, None),
                    None => Val::opaque(None),
                },
                None => Val::opaque(None),
            },
            _ => Val::opaque(None),
        }
    }

    fn module_names(&self, id: usize) -> Vec<Val> {
        let mut names = Vec::new();
        let mut seen = vec![id];
        let mut next = 0;
        // Files can pass on everything of each other.
        while let Some(id) = seen.get(next).copied() {
            next += 1;
            self.names_of_module(id, &mut names, &mut seen);
        }
        names.iter().map(Val::str).collect()
    }

    fn names_of_module(&self, id: usize, names: &mut Vec<String>, seen: &mut Vec<usize>) {
        let module = self.module_at(id);
        let own: Vec<String> = module
            .exports
            .items
            .borrow()
            .iter()
            .map(|(k, _)| k.clone())
            .collect();
        let passed = module.passed_on.keys().chain(module.renamed.keys());
        let mut passed: Vec<String> = passed.cloned().collect();
        passed.sort();
        for name in own.into_iter().chain(passed) {
            push_new(names, name);
        }
        for source in &module.stars {
            if let Target::File(file) = self.project.resolve(source, &module.rel) {
                if let Some(other) = self.load(&file) {
                    if !seen.contains(&other.id) {
                        seen.push(other.id);
                    }
                }
            }
        }
    }

    /// Everything a module exports, as an object.
    pub fn module_map(&self, id: usize) -> Vec<(String, Val)> {
        self.module_names(id)
            .iter()
            .filter_map(Val::as_str)
            .filter_map(|n| self.export_of(id, &n).map(|v| (n, v)))
            .collect()
    }

    /// What the program put on a value that has no fields of its own.
    pub fn put_on(&self, owner: &Val, name: &str) -> Option<Val> {
        let key = (owner.address(), name.to_owned());
        self.set_on.borrow().get(&key).map(|(_, val)| val.clone())
    }

    pub fn get(&self, owner: &Val, name: &str, at: Option<&Nd>) -> Val {
        if self.too_deep(at) {
            return Val::opaque(at);
        }
        if matches!(owner, Val::Sym(_) | Val::Inst(_)) && owner.entry(name).is_none() {
            if let Some(part) = self.error_part(owner, name) {
                return part;
            }
        }
        match owner {
            Val::Map(map) => match map.get(name) {
                Some(val) => val,
                None if map.get(super::eval::COOKIES).is_some() => self.field(Slot::Cookie, name),
                None if map.get("%proxy").is_some() => {
                    let trap = map.get("%proxy").unwrap_or(Val::Nothing);
                    let target = map.get("%target").unwrap_or(Val::Nothing);
                    self.call_val(&trap, vec![target, Val::str(name), owner.clone()], at)
                }
                None if name == "size" && self.following() => Js::whole_number(),
                None if name == "size" => Val::Num(map.items.borrow().len() as f64),
                None if map.open.get() => Val::opaque(at),
                None => Val::Nothing,
            },
            Val::List(l) => match name.parse::<usize>() {
                Ok(i) => self.index(owner, i),
                // Other requests may have changed the list.
                Err(_) if name == "length" && self.following() => Js::whole_number(),
                Err(_) if name == "length" => Val::Num(l.borrow().len() as f64),
                Err(_) => Val::member(owner.clone(), name, at),
            },
            Val::Str(s) => match name {
                "length" => Val::Num(s.chars().count() as f64),
                _ => match name.parse::<usize>() {
                    Ok(i) => s
                        .chars()
                        .nth(i)
                        .map_or(Val::Nothing, |c| Val::str(c.to_string())),
                    Err(_) => Val::member(owner.clone(), name, at),
                },
            },
            Val::Inst(inst) => {
                if let Some(val) = owner.entry(name) {
                    return val;
                }
                if let Some(func) = inst.class.find_method(name) {
                    if func.nd.has_token("get") {
                        return self.call_func(&func, Vec::new(), Some(owner.clone()), at);
                    }
                    return bind(&func, owner.clone());
                }
                if let Some(Val::Router(router)) = owner.entry("%router") {
                    return self.get(&Val::Router(router), name, at);
                }
                if name == "constructor" {
                    return Val::Class(Rc::clone(&inst.class));
                }
                if inst.class.outside_bases().is_empty() {
                    Val::Nothing
                } else if self.is_stored(name) {
                    Val::member(owner.clone(), name, at)
                } else {
                    Val::opaque(at)
                }
            }
            Val::Class(class) => {
                if let Some(val) = class.find_fixed(name) {
                    return val;
                }
                match name {
                    "name" => Val::str(&class.name),
                    // The prototype is not told apart from the class.
                    "prototype" | "constructor" => Val::Class(Rc::clone(class)),
                    _ => match class.find_method(name) {
                        Some(func) => Val::Func(func),
                        None => Val::Nothing,
                    },
                }
            }
            Val::Func(func) => match func.prop(name) {
                Some(val) => val,
                None => match name {
                    "name" => Val::str(&func.name),
                    "prototype" => {
                        let made = Val::map(Vec::new());
                        put(&mut func.props.borrow_mut(), "prototype", made.clone());
                        made
                    }
                    "call" | "apply" | "bind" => Val::member(owner.clone(), name, at),
                    _ => Val::Nothing,
                },
            },
            Val::Module(id) => match self.export_of(*id, name) {
                Some(val) => val,
                None => Val::Nothing,
            },
            Val::Router(router) => match router.prop(name) {
                Some(val) => val,
                None => Val::member(owner.clone(), name, at),
            },
            Val::OneOf(all) => {
                let parts = all
                    .iter()
                    .filter(|v| !v.is_nothing())
                    .map(|v| self.get(v, name, at))
                    .filter(|v| !v.is_nothing())
                    .collect();
                Val::one_of(parts)
            }
            Val::Nothing | Val::Null => Val::Nothing,
            Val::Sym(sym) => self.get_sym(owner, sym, name, at),
            _ => Val::member(owner.clone(), name, at),
        }
    }

    fn get_sym(
        &self,
        owner: &Val,
        sym: &crate::langs::script::value::Sym,
        name: &str,
        at: Option<&Nd>,
    ) -> Val {
        if !self.set_on.borrow().is_empty() {
            let key = (owner.address(), name.to_owned());
            if let Some((_, val)) = self.set_on.borrow().get(&key) {
                return val.clone();
            }
        }
        match &sym.kind {
            SymKind::Http(what) => return self.http_get(what, name, at),
            SymKind::Ext { pkg, path } => {
                if pkg == "%module" {
                    let module = at.map(|n| n.f.rel.clone()).and_then(|r| self.module(&r));
                    if let (Some(module), "exports") = (module, name) {
                        let whole = module.whole.borrow().clone();
                        return whole.unwrap_or(Val::Map(Rc::clone(&module.exports)));
                    }
                    return Val::opaque(at);
                }
                if pkg == "%global" {
                    if path.is_empty() {
                        return Val::ext("%global", &[name]);
                    }
                    if path[0] == "process" && path.len() == 2 && path[1] == "env" {
                        if let Some(val) = self.example_value(name, at) {
                            return val;
                        }
                        return Val::Sym(Rc::new(crate::langs::script::value::Sym {
                            kind: SymKind::Env(name.to_owned()),
                            at: at.cloned(),
                            ty: None,
                        }));
                    }
                }
                if name == "default" && path.is_empty() {
                    return owner.clone();
                }
                let mut longer: Vec<&str> = path.iter().map(String::as_str).collect();
                // The default export of a library is mostly the library itself.
                if longer == ["default"] {
                    longer.clear();
                }
                longer.push(name);
                let made = Val::ext(pkg, &longer);
                return self.library_value(&made).unwrap_or(made);
            }
            _ => {}
        }
        if let Some(val) = self.cradle(owner, name) {
            return val;
        }
        if let Some(ty) = &sym.ty {
            if self.following() {
                // What a file says about itself.
                let schema = self.settled(&self.type_schema(ty));
                if schema.get("format").is_some_and(|f| f == "binary") {
                    if let Some(val) = super::handler::file_word(name) {
                        return val;
                    }
                }
            }
            if let Some(inner) = self.member_type(ty, name) {
                return Val::typed(inner, at);
            }
            return Val::member(owner.clone(), name, at);
        }
        Val::member(owner.clone(), name, at)
    }

    pub fn set(&self, owner: &Val, name: &str, val: Val, at: Option<&Nd>) {
        self.keep(owner);
        match owner {
            Val::Map(map) => map.set(name, val),
            Val::Inst(inst) => put(&mut inst.props.borrow_mut(), name, val),
            Val::Class(class) => put(&mut class.statics.borrow_mut(), name, val),
            Val::Func(func) => put(&mut func.props.borrow_mut(), name, val),
            Val::Router(router) => router.set_prop(name, val),
            Val::Module(id) => self.module_at(*id).exports.set(name, val),
            Val::List(l) => {
                if let Ok(i) = name.parse::<usize>() {
                    let mut items = l.borrow_mut();
                    if i < items.len() {
                        items[i] = val;
                    } else if i == items.len() {
                        items.push(val);
                    }
                } else if !self.following() {
                    // POST = [check, add]; POST.apiDoc = { .. }
                    let key = (owner.address(), name.to_owned());
                    self.set_on.borrow_mut().insert(key, (owner.clone(), val));
                }
            }
            Val::OneOf(all) => {
                for one in all.iter() {
                    self.set(one, name, val.clone(), at);
                }
            }
            Val::Sym(sym) => match &sym.kind {
                SymKind::Http(what) => self.http_set(what, name, val, at),
                SymKind::Ext { pkg, .. } if pkg == "%module" && name == "exports" => {
                    if let Some(module) = at.and_then(|n| self.module(&n.f.rel)) {
                        *module.whole.borrow_mut() = Some(val);
                    }
                }
                SymKind::Member { of, name: outer } => {
                    if let Some(what) = of.as_http() {
                        self.http_set(what, &format!("{outer}.{name}"), val, at);
                    }
                }
                SymKind::Opaque(_) if !self.following() => {
                    let key = (owner.address(), name.to_owned());
                    self.set_on.borrow_mut().insert(key, (owner.clone(), val));
                }
                _ => {}
            },
            _ => {}
        }
    }

    pub fn assign(&self, target: &Nd, val: Val, scope: &Rc<Scope>) {
        match target.kind() {
            "identifier" => {
                let mut val = val;
                if self.following() && (val.is_opaque() || val.as_http().is_some()) {
                    let kept = scope.get(&format!("%type:{}", target.text()));
                    let ty = kept
                        .as_ref()
                        .and_then(|k| k.as_sym())
                        .and_then(|s| s.ty.clone());
                    if let Some(ty) = ty {
                        if val.as_http().is_some() {
                            self.declare_part(&val, &ty);
                        } else {
                            val = kept.unwrap_or(val);
                        }
                    }
                }
                if !scope.assign(target.text(), val.clone()) {
                    scope.declare(target.text(), val);
                }
            }
            "member_expression" => {
                let Some(object) = target.field("object") else {
                    return;
                };
                let owner = self.eval(&object, scope);
                let name = target.field_text("property");
                self.set(&owner, &name, val, Some(target));
            }
            "subscript_expression" => {
                let (Some(object), Some(index)) = (target.field("object"), target.field("index"))
                else {
                    return;
                };
                let owner = self.eval(&object, scope);
                let key = self.eval(&index, scope);
                match key.display() {
                    Some(name) => self.set(&owner, &name, val, Some(target)),
                    None if matches!(key.as_http(), Some(Http::CookieName)) => {
                        self.set(&owner, super::eval::COOKIES, val, Some(target));
                    }
                    None => {
                        if let Val::Map(map) = &owner {
                            map.open.set(true);
                        }
                    }
                }
            }
            "parenthesized_expression" | "non_null_expression" | "as_expression" => {
                if let Some(inner) = target.kids().first() {
                    self.assign(inner, val, scope);
                }
            }
            _ => self.bind(target, val, scope),
        }
    }

    // ----- Calls written in the code -----

    pub fn arguments(&self, nd: &Nd, scope: &Rc<Scope>) -> Vec<Val> {
        let mut out = Vec::new();
        for arg in nd.kids() {
            if arg.is("spread_element") {
                let Some(inner) = arg.kids().first().cloned() else {
                    continue;
                };
                match self.eval(&inner, scope) {
                    Val::Str(text) => out.extend(text.chars().map(|c| Val::str(c.to_string()))),
                    other => out.extend(self.spread(&other)),
                }
                if out.len() > MOST_ITEMS {
                    self.look(&arg, TOO_LONG);
                    out.truncate(MOST_ITEMS);
                    break;
                }
            } else {
                out.push(self.eval(&arg, scope));
            }
        }
        out
    }

    pub fn call_expression(&self, nd: &Nd, scope: &Rc<Scope>) -> Val {
        let val = self.call_written(nd, scope);
        // readBody<Order>(event) and the like name the type themselves.
        if self.following() && val.as_http().is_some() {
            let ty = nd
                .field("type_arguments")
                .and_then(|a| a.kids().first().cloned());
            if let Some(ty) = ty {
                self.declare_part(&val, &self.type_here(&ty, scope));
            }
        }
        val
    }

    fn call_written(&self, nd: &Nd, scope: &Rc<Scope>) -> Val {
        if !self.step() {
            return Val::opaque(Some(nd));
        }
        let Some(callee) = callee_of(nd) else {
            return Val::opaque(Some(nd));
        };
        let args = match nd.field("arguments") {
            Some(list) if list.is("arguments") => self.arguments(&list, scope),
            // A tagged template: the pieces of text, then the values between them.
            Some(text) if text.is("template_string") => {
                let tag = self.eval(&callee, scope);
                if !matches!(tag, Val::Func(_)) {
                    return Val::opaque(Some(nd));
                }
                let whole = text.text();
                let mut rest = whole.trim_matches('`');
                let mut pieces = Vec::new();
                let mut args = vec![Val::Nothing];
                for hole in text.kids().iter().filter(|k| k.is("template_substitution")) {
                    if let Some((before, after)) = rest.split_once(hole.text()) {
                        pieces.push(Val::str(before));
                        rest = after;
                    }
                    if let Some(inner) = hole.kids().first() {
                        args.push(self.eval(inner, scope));
                    }
                }
                pieces.push(Val::str(rest));
                args[0] = Val::list(pieces);
                return self.call_val(&tag, args, Some(nd));
            }
            _ => {
                self.eval(&callee, scope);
                return Val::opaque(Some(nd));
            }
        };
        match callee.kind() {
            "import" => {
                return match args.first().and_then(Val::as_str) {
                    Some(source) => {
                        let target = self.project.resolve(&source, &nd.f.rel);
                        match target {
                            Target::File(rel) if !rel.ends_with(".json") => match self.load(&rel) {
                                Some(module) => Val::Module(module.id),
                                None => Val::opaque(Some(nd)),
                            },
                            other => self.required(&other),
                        }
                    }
                    None => Val::opaque(Some(nd)),
                };
            }
            "super" => {
                let owner = scope.get("%owner");
                let this = scope.get("this");
                if let (Some(Val::Class(owner)), Some(Val::Inst(inst))) = (owner, this) {
                    if let Some(base) = owner.bases.first() {
                        self.construct_base(&inst, base, args, Some(nd));
                    }
                    self.fields(&inst, &owner);
                }
                return Val::Nothing;
            }
            _ => {}
        }
        if matches!(callee.kind(), "member_expression" | "subscript_expression") {
            let Some(object) = callee.field("object") else {
                return Val::opaque(Some(nd));
            };
            let name = if callee.is("member_expression") {
                callee.field_text("property")
            } else {
                match callee
                    .field("index")
                    .and_then(|i| self.eval(&i, scope).display())
                {
                    Some(name) => name,
                    None => {
                        let owner = self.eval(&object, scope);
                        if owner.as_router().is_some() {
                            self.mark_reached(nd.id());
                            self.look(nd, "The HTTP method is chosen at run time.");
                        }
                        self.outside(&args);
                        return Val::opaque(Some(nd));
                    }
                }
            };
            if object.is("super") {
                let owner = scope.get("%owner");
                let this = scope.get("this");
                if let Some(Val::Class(owner)) = owner {
                    let func = owner.bases.iter().find_map(|b| match b {
                        Val::Class(c) => c.find_method(&name),
                        _ => None,
                    });
                    if let Some(func) = func {
                        return self.call_func(&func, args, this, Some(nd));
                    }
                    if name == "canActivate" {
                        return self.base_guard(&owner);
                    }
                }
                return Val::opaque(Some(nd));
            }
            let owner = self.eval(&object, scope);
            if self.following() {
                return self.call_method(&owner, &name, args, Some(nd));
            }
            let before = self.count.get();
            let given = args.clone();
            let val = self.call_method(&owner, &name, args, Some(nd));
            if self.count.get() == before {
                if self.method_of(&owner, &name).is_some() {
                    let key = format!("own:{}:{}", nd.f.rel, nd.line());
                    self.shared.borrow_mut().insert(key, Val::Bool(true));
                }
                self.generic_call(&owner, &name, &given, nd);
            } else {
                // A function of the repository that registered something.
                self.mark_reached(nd.id());
            }
            return val;
        }
        if callee.is("identifier") && callee.text() == "require" && scope.get("require").is_none() {
            return match args.first().and_then(Val::as_str) {
                Some(source) => self.require(&source, &nd.f.rel),
                None => Val::opaque(Some(nd)),
            };
        }
        let func = self.eval(&callee, scope);
        self.call_val(&func, args, Some(nd))
    }

    /// require with a path that may have been put together from __dirname.
    pub fn require(&self, source: &str, from: &str) -> Val {
        self.required(&self.project.resolve(source, from))
    }

    pub fn call_method(&self, owner: &Val, name: &str, args: Vec<Val>, at: Option<&Nd>) -> Val {
        if self.too_deep(at) {
            return Val::opaque(at);
        }
        // Promises are not told apart from their values.
        let loads = || {
            owner
                .origin()
                .is_some_and(|(pkg, _)| matches!(pkg, "consign" | "express-load"))
        };
        if matches!(name, "then" | "catch" | "finally") && owner.entry(name).is_none() && !loads() {
            return self.settle(owner, name, args);
        }
        if matches!(owner, Val::Sym(_) | Val::Inst(_)) {
            if let Some(val) = self.error_method(owner, name) {
                return val;
            }
        }
        match owner {
            // createResolver(import.meta.url).resolve('./runtime/handler')
            Val::Sym(_)
                if name == "resolve"
                    && owner.as_call().is_some_and(|(of, _, _)| {
                        of.ext_name().is_some_and(|(p, n)| {
                            matches!(p, "@nuxt/kit" | "nuxt/kit") && n == "createResolver"
                        })
                    }) =>
            {
                let base = owner.as_call().and_then(|(_, a, _)| a.first()?.as_str());
                let path = args.first().and_then(Val::as_str);
                match (base, path) {
                    (Some(base), Some(path)) => {
                        let base = base.trim_start_matches("file://");
                        let dir = base.rsplit_once('/').map_or("", |(d, _)| d);
                        match crate::langs::script::clean_path(&format!("{dir}/{path}")) {
                            Some(clean) => Val::str(format!("/{clean}")),
                            None => Val::opaque(at),
                        }
                    }
                    _ => Val::opaque(at),
                }
            }
            // app.fetch.bind(app)
            Val::Sym(_) if name == "bind" && owner.as_member().is_some() => owner.clone(),
            Val::Router(router) => match router.prop(name) {
                Some(own) if own.is_callable() => match &own {
                    Val::Func(func) => self.call_func(func, args, Some(owner.clone()), at),
                    other => self.call_val(other, args, at),
                },
                _ => self.router_call(router, name, args, at),
            },
            Val::Inst(inst) => {
                if let Some(val) = owner.entry(name) {
                    if let Val::Func(func) = &val {
                        return self.call_func(func, args, Some(owner.clone()), at);
                    }
                    return self.call_val(&val, args, at);
                }
                if let Some(func) = inst.class.find_method(name) {
                    return self.call_func(&func, args, Some(owner.clone()), at);
                }
                if let Some(Val::Router(router)) = owner.entry("%router") {
                    return self.router_call(&router, name, args, at);
                }
                self.outside(&args);
                Val::opaque(at)
            }
            Val::Class(class) => {
                if let Some(val) = class.find_fixed(name) {
                    return self.call_val(&val, args, at);
                }
                if let Some(rows) = self.entity_call(class, name, args.first()) {
                    self.outside(&args);
                    return rows;
                }
                self.outside(&args);
                Val::opaque(at)
            }
            Val::Func(func) => match name {
                "call" => {
                    let mut args = args.into_iter();
                    let this = args.next();
                    self.call_func(func, args.collect(), this, at)
                }
                "apply" => {
                    let this = args.first().cloned();
                    let list = args.get(1).map(Val::items).unwrap_or_default();
                    self.call_func(func, list, this, at)
                }
                "bind" => match args.first() {
                    Some(this) => bind(func, this.clone()),
                    None => owner.clone(),
                },
                _ => match func.prop(name) {
                    Some(val) => self.call_val(&val, args, at),
                    None => Val::opaque(at),
                },
            },
            Val::Module(id) => match self.export_of(*id, name) {
                Some(val) => self.call_val(&val, args, at),
                None => {
                    self.outside(&args);
                    Val::opaque(at)
                }
            },
            Val::OneOf(all) => {
                let out = all
                    .iter()
                    .filter(|v| !v.is_nothing())
                    .map(|v| self.call_method(v, name, args.clone(), at))
                    .collect();
                Val::one_of(out)
            }
            Val::Map(map) => {
                if let Some(val) = map.get(name) {
                    return match &val {
                        Val::Func(func) => self.call_func(func, args, Some(owner.clone()), at),
                        other => self.call_val(other, args, at),
                    };
                }
                if map.get("%proxy").is_some() {
                    let val = self.get(owner, name, at);
                    return self.call_val(&val, args, at);
                }
                self.builtin_method(owner, name, args, at)
            }
            Val::Sym(sym) => {
                if let SymKind::Http(what) = &sym.kind {
                    return self.http_call(what, name, args, at);
                }
                if let Some(ty) = &sym.ty {
                    if let Some(val) = self.typed_method(owner, ty, name, &args, at) {
                        return val;
                    }
                }
                let callee = self.get(owner, name, at);
                self.library_call(&callee, args, at)
            }
            _ => self.builtin_method(owner, name, args, at),
        }
    }

    fn settle(&self, owner: &Val, name: &str, args: Vec<Val>) -> Val {
        let mut args = args.into_iter();
        let first = args.next();
        match name {
            "then" => {
                let done = match first {
                    Some(f) if f.is_callable() || f.as_http().is_some() => {
                        self.call_val(&f, vec![owner.clone()], None)
                    }
                    _ => owner.clone(),
                };
                if let Some(failed) = args.next() {
                    self.maybe(|| {
                        self.call_val(&failed, vec![Val::opaque(None)], None);
                        Flow::Next
                    });
                }
                done
            }
            "catch" => {
                if let Some(failed) = first {
                    self.maybe(|| {
                        self.call_val(&failed, vec![Val::opaque(None)], None);
                        Flow::Next
                    });
                }
                owner.clone()
            }
            _ => {
                if let Some(last) = first {
                    self.call_val(&last, Vec::new(), None);
                }
                owner.clone()
            }
        }
    }

    /// What an example file of the repository says about a setting that is part
    /// of a path. A default in the code goes before it.
    pub(super) fn example_value(&self, name: &str, at: Option<&Nd>) -> Option<Val> {
        let or = |nd: &Nd| {
            nd.parent().is_some_and(|p| {
                p.is("binary_expression")
                    && matches!(p.field_text("operator").as_str(), "||" | "??")
            })
        };
        if self.following() || at.is_some_and(or) {
            return None;
        }
        let near = at.map(|nd| nd.f.rel.clone()).unwrap_or_default();
        let (value, file) = self.project.sources.example(name, &near)?;
        self.defaults
            .borrow_mut()
            .push((value.clone(), format!("{name} (set in {file})")));
        Some(Val::str(value))
    }

    /// A default was taken for a value that comes from outside.
    pub fn default_taken(&self, source: &Val, val: &Val) {
        if self.following() {
            return;
        }
        if let Some(text) = val.as_str() {
            let name = match source.as_sym().map(|s| &s.kind) {
                Some(SymKind::Env(name)) => name.clone(),
                _ => short(&source.words()),
            };
            if text.contains('/') && !name.is_empty() {
                self.defaults.borrow_mut().push((text, name));
            }
        }
    }

    pub fn whole_number() -> Val {
        Val::shaped(json!({"type": "integer"}))
    }

    pub fn boolean() -> Val {
        Val::shaped(json!({"type": "boolean"}))
    }

    /// A type as it is written at some place in the code.
    pub fn type_here(&self, nd: &Nd, scope: &Rc<Scope>) -> Ty {
        Ty::Written {
            nd: nd.clone(),
            module: scope.module,
            binds: Rc::new(Vec::new()),
        }
    }
}

/// Whether a branch ends with an exception or leaves the program.
fn gives_up(body: &Nd) -> bool {
    let last = if body.is("statement_block") {
        body.kids().last().cloned()
    } else {
        Some(body.clone())
    };
    last.is_some_and(|l| l.is("throw_statement") || l.text().starts_with("process.exit("))
}

/// Give an anonymous function the name of its variable.
fn named(val: Val, name: &Nd) -> Val {
    match &val {
        Val::Func(func) if func.name.is_empty() && name.is("identifier") => {
            Val::Func(Rc::new(Func {
                name: name.text().to_owned(),
                nd: func.nd.clone(),
                scope: Rc::clone(&func.scope),
                this: func.this.clone(),
                owner: func.owner.clone(),
                module: func.module,
                decorators: func.decorators.clone(),
                props: RefCell::new(func.props.borrow().clone()),
            }))
        }
        _ => val,
    }
}

/// The name of a class field in either grammar.
pub(super) fn field_name(item: &Nd) -> String {
    let nd = item.field("name").or_else(|| item.field("property"));
    nd.map(|n| key_text(n.text())).unwrap_or_default()
}

/// A property name without quotes.
pub(super) fn key_text(text: &str) -> String {
    let text = text.trim();
    let quoted = text.len() >= 2
        && (text.starts_with('"') && text.ends_with('"')
            || text.starts_with('\'') && text.ends_with('\''));
    if quoted {
        text[1..text.len() - 1].to_owned()
    } else {
        text.to_owned()
    }
}

/// Every name a pattern declares.
pub(super) fn names_in(pattern: &Nd) -> Vec<String> {
    if pattern.is("identifier") {
        return vec![pattern.text().to_owned()];
    }
    let mut out: Vec<String> = pattern
        .all("shorthand_property_identifier_pattern")
        .iter()
        .map(|n| n.text().to_owned())
        .collect();
    out.extend(
        pattern
            .all("identifier")
            .iter()
            .map(|n| n.text().to_owned()),
    );
    out
}

pub(super) fn push_new(list: &mut Vec<String>, item: String) {
    if !list.contains(&item) {
        list.push(item);
    }
}

pub(super) fn from_json(value: &serde_json::Value) -> Val {
    use serde_json::Value;
    match value {
        Value::Null => Val::Null,
        Value::Bool(b) => Val::Bool(*b),
        Value::Number(n) => Val::Num(n.as_f64().unwrap_or(0.0)),
        Value::String(s) => Val::str(s),
        Value::Array(items) => Val::list(items.iter().map(from_json).collect()),
        Value::Object(map) => {
            Val::map(map.iter().map(|(k, v)| (k.clone(), from_json(v))).collect())
        }
    }
}
