//! Follows Python code with values that may be unknown.
//!
//! While modules load, decorators and calls on applications register routes.
//! While a handler is followed a record is open, and reads of the request and
//! replies are noted in it.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::project::{Module, Project, Target};
use crate::ast::Nd;
use crate::langs::script::fuel::{Fuel, SIDE_CUT};
use crate::langs::script::graph::Router;
use crate::langs::script::record::{locals, Known, Record};
use crate::langs::script::value::{
    bind, put, short, Class, Func, Inst, MapVal, Scope, SymKind, Val, MOST_ITEMS,
};
use crate::langs::script::{out_of_stack, CUT, HANDLER_SIZES, LOAD_SIZES, TOO_DEEP, TOO_LONG};
use crate::model::Components;
use crate::NeedsLook;

/// Calls after which a function that shows nothing is not followed any more.
const IDLE: u32 = 100;
const MAX_DEPTH: u32 = 60;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Flow {
    Next,
    Return,
    Break,
    Continue,
}

/// Arguments of a call.
#[derive(Clone, Default)]
pub(super) struct Given {
    pub args: Vec<Val>,
    pub named: Vec<(String, Val)>,
}

impl Given {
    pub fn of(args: Vec<Val>) -> Self {
        Self {
            args,
            named: Vec::new(),
        }
    }

    pub fn name(&self, name: &str) -> Option<Val> {
        self.named
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.clone())
    }

    /// An argument by its position or its name.
    pub fn get(&self, at: usize, name: &str) -> Option<Val> {
        self.name(name).or_else(|| self.args.get(at).cloned())
    }

    pub fn text(&self, at: usize, name: &str) -> Option<String> {
        self.get(at, name)?.as_str()
    }

    pub fn flag(&self, name: &str) -> Option<bool> {
        self.name(name)?.as_bool()
    }

    /// The named arguments as a dictionary, with the first ones by name.
    pub fn table(&self) -> Val {
        Val::map(self.named.clone())
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Kind {
    Plain,
    Star,
    DoubleStar,
}

/// One parameter of a function.
pub(super) struct ParamDecl {
    pub name: String,
    pub ty: Option<Nd>,
    pub default: Option<Nd>,
    pub kind: Kind,
}

pub(super) struct Py {
    pub project: Project,
    pub modules: RefCell<Vec<Rc<Module>>>,
    by_rel: RefCell<HashMap<String, Option<usize>>>,
    pub routers: RefCell<Vec<Rc<Router>>>,
    pub components: RefCell<Components>,
    pub needs: RefCell<Vec<NeedsLook>>,
    pub notes: RefCell<BTreeSet<String>>,
    pub fuel: Fuel,
    /// Calls that handlers made, by what tells them apart.
    known_calls: RefCell<HashMap<String, Known>>,
    /// The version each package is held at, once it was looked up.
    pub(super) versions: RefCell<HashMap<String, Option<Vec<u32>>>>,
    /// How often in a row a function did nothing that a handler shows.
    idle: RefCell<HashMap<(usize, u32), u32>>,
    /// What the handlers of exceptions answer.
    pub answers: RefCell<HashMap<String, Vec<crate::model::Reply>>>,
    /// The fields of classes, by class and by what they are asked for.
    pub fields_of: RefCell<HashMap<super::types::FieldsKey, Vec<super::types::FieldOf>>>,
    /// All files have run, so no class is still to come.
    pub complete: Cell<bool>,
    pub kinds: RefCell<HashMap<usize, Option<super::types::DataKind>>>,
    pub held: RefCell<HashMap<(super::types::FieldsKey, String), super::types::Held>>,
    /// Statements that ran for longer than they are followed.
    pub stopped: RefCell<BTreeSet<(String, u32)>>,
    depth: Cell<u32>,
    running: RefCell<Vec<(usize, u32)>>,
    returns: RefCell<Vec<Vec<Val>>>,
    /// Open while a handler is followed.
    pub records: RefCell<Vec<Record>>,
    pub method: RefCell<Option<String>>,
    /// Depth of conditions that are decided at run time.
    pub unsure: Cell<u32>,
    /// Nodes that registered something.
    pub reached: RefCell<HashSet<(usize, u32)>>,
    called_back: RefCell<HashSet<(usize, u32)>>,
    /// What the start of the program set on objects that are not known, by their
    /// address. The object is kept, so that its address stays its own.
    pub set_on: RefCell<HashMap<(usize, String), (Val, Val)>>,
    /// Functions that were called at least once.
    pub ran: RefCell<HashSet<(usize, u32)>>,
    /// Where the functions that are running were called.
    pub callers: RefCell<Vec<Option<(usize, u32)>>>,
    pub shared: RefCell<BTreeMap<String, Val>>,
    pub defaults: RefCell<Vec<(String, String)>>,
    pub count: Cell<u64>,
    pub classes: RefCell<Vec<Rc<Class>>>,
    pub cancel: Arc<AtomicBool>,
    /// The framework whose handler is being followed.
    pub family: Cell<&'static str>,
    /// Types the parameters of generic classes stand for, innermost last.
    pub binds: RefCell<Vec<Vec<(String, Val)>>>,
    /// Exceptions and statuses with the functions that answer them.
    pub failures: RefCell<Vec<(Val, Val)>>,
    /// Set by a call that never comes back, such as abort().
    pub halted: Cell<bool>,
    pub nesting: Cell<u32>,
    /// The types given by name that are being read.
    pub asked: RefCell<Vec<String>>,
    /// How many types and values may still be gone through.
    pub sizes: Cell<u64>,
    /// Files with code that is nested too deep to be followed.
    deep_files: RefCell<BTreeSet<String>>,
    /// Schemas are made for what a model is sent as, not for what it takes.
    pub outgoing: Cell<bool>,
    /// Serializers are asked for what they take, not for what they give.
    pub taking: Cell<bool>,
    /// Components for what a serializer takes, with those for what it gives.
    pub sides: RefCell<Vec<(String, serde_json::Value)>>,
    /// Containers that get their content while the application runs.
    pub stores: RefCell<super::stores::Stores>,
}

impl Py {
    pub fn new(project: Project, cancel: Arc<AtomicBool>) -> Self {
        Self {
            project,
            modules: RefCell::new(Vec::new()),
            by_rel: RefCell::new(HashMap::new()),
            routers: RefCell::new(Vec::new()),
            components: RefCell::new(Components::default()),
            needs: RefCell::new(Vec::new()),
            notes: RefCell::new(BTreeSet::new()),
            fuel: Fuel::default(),
            known_calls: RefCell::new(HashMap::new()),
            versions: RefCell::new(HashMap::new()),
            idle: RefCell::new(HashMap::new()),
            answers: RefCell::new(HashMap::new()),
            fields_of: RefCell::new(HashMap::new()),
            complete: Cell::new(false),
            kinds: RefCell::new(HashMap::new()),
            held: RefCell::new(HashMap::new()),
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
            ran: RefCell::new(HashSet::new()),
            callers: RefCell::new(Vec::new()),
            shared: RefCell::new(BTreeMap::new()),
            defaults: RefCell::new(Vec::new()),
            count: Cell::new(0),
            classes: RefCell::new(Vec::new()),
            cancel,
            family: Cell::new(""),
            binds: RefCell::new(Vec::new()),
            failures: RefCell::new(Vec::new()),
            halted: Cell::new(false),
            nesting: Cell::new(0),
            asked: RefCell::new(Vec::new()),
            sizes: Cell::new(LOAD_SIZES),
            deep_files: RefCell::new(BTreeSet::new()),
            outgoing: Cell::new(false),
            taking: Cell::new(false),
            sides: RefCell::new(Vec::new()),
            stores: RefCell::default(),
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

    pub fn look(&self, nd: &Nd, reason: &str) {
        self.look_at(&nd.f.rel, nd.line(), nd.text(), reason);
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

    pub fn method_now(&self) -> Option<String> {
        self.method.borrow().clone().filter(|m| m != "ANY")
    }

    /// Whether what is known of a class stays as it is.
    pub fn settled_classes(&self) -> bool {
        self.complete.get() || self.following()
    }

    pub fn following(&self) -> bool {
        !self.records.borrow().is_empty()
    }

    pub fn note(&self, change: impl FnOnce(&mut Record)) {
        if let Some(record) = self.records.borrow_mut().last_mut() {
            change(record);
        }
    }

    /// Follow code with a record of its own.
    pub fn recorded(&self, work: impl FnOnce()) -> Record {
        // What is followed inside a handler takes from the same amount.
        let outermost = !self.following();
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
        record
    }

    /// Run code that is no part of the handler being followed.
    pub fn apart<T>(&self, work: impl FnOnce() -> T) -> T {
        let records = self.records.replace(Vec::new());
        let unsure = self.unsure.replace(0);
        let out = if records.is_empty() {
            work()
        } else {
            self.fuel.statement(work).0
        };
        self.records.replace(records);
        self.unsure.set(unsure);
        out
    }

    pub fn step(&self) -> bool {
        if self.fuel.spent().is_multiple_of(1024) && self.cancel.load(Ordering::Relaxed) {
            return false;
        }
        self.fuel.take()
    }

    /// Something was registered here.
    pub fn mark_reached(&self, id: (usize, u32)) {
        self.reached.borrow_mut().insert(id);
        // The calls that led here have done what they look like.
        self.reached
            .borrow_mut()
            .extend(self.callers.borrow().iter().flatten());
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

    pub fn module(&self, rel: &str) -> Option<Rc<Module>> {
        let known = self.by_rel.borrow().get(rel).copied();
        let id = match known {
            Some(id) => id?,
            None => {
                let id = self.modules.borrow().len();
                let parsed = self.project.parse(rel, id);
                let found = parsed.is_some();
                if let Some(module) = parsed {
                    module
                        .scope
                        .declare("__file__", Val::str(format!("/{rel}")));
                    module.scope.declare("__name__", Val::str("__main__"));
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
        if module.started.get() {
            return Some(module);
        }
        // The packages a module is in run before it, and may bring it in.
        let own = rel.trim_end_matches("/__init__.py");
        let package = format!("{}/__init__.py", crate::langs::script::dir_of(own));
        if self.project.sources.contains(&package) {
            self.load(&package);
        }
        if module.started.replace(true) {
            return Some(module);
        }
        self.apart(|| {
            self.returns.borrow_mut().push(Vec::new());
            for item in module.root.kids() {
                self.entry(&item, || self.exec(&item, &module.scope));
            }
            self.returns.borrow_mut().pop();
        });
        Some(module)
    }

    pub fn target_value(&self, target: &Target) -> Val {
        match target {
            Target::File(rel) => match self.load(rel) {
                Some(module) => Val::Module(module.id),
                None => Val::opaque(None),
            },
            Target::Folder(path) => Val::ext("%folder", &[path]),
            Target::Library(name) => library(name),
        }
    }

    /// A name of a module: a variable, or a module inside the package.
    pub fn module_name(&self, id: usize, name: &str) -> Option<Val> {
        let rel = self.module_at(id).rel.clone();
        let module = self.load(&rel)?;
        if let Some(val) = module.scope.get(name) {
            return Some(self.settled_name(val));
        }
        if let Some(dir) = rel.strip_suffix("/__init__.py") {
            if let Some(found @ Target::File(_)) = self.project.at(&format!("{dir}/{name}")) {
                return Some(self.target_value(&found));
            }
        }
        None
    }

    /// Look again for a name that was not there yet when it was imported.
    pub(super) fn settled_name(&self, val: Val) -> Val {
        let late = val
            .ext_name()
            .filter(|(pkg, _)| *pkg == "%late")
            .map(|(_, n)| n);
        let Some(late) = late else { return val };
        let Some((id, name)) = late.split_once('.') else {
            return val;
        };
        let Ok(id) = id.parse::<usize>() else {
            return val;
        };
        let found = self.module_at(id).scope.get(name);
        match found {
            Some(found) if found.ext_name().is_none_or(|(p, _)| p != "%late") => found,
            _ => val,
        }
    }

    fn import_from(&self, nd: &Nd, scope: &Rc<Scope>) {
        let Some(source) = nd.field("module_name") else {
            return;
        };
        let text = source.text().trim().to_owned();
        let dotted = text.trim_start_matches('.').trim().to_owned();
        let level = text.len() - text.trim_start_matches('.').len();
        let target = self.project.resolve(&dotted, level, &nd.f.rel);
        if nd.kid("wildcard_import").is_some() {
            if let Target::File(rel) = &target {
                if let Some(module) = self.load(rel) {
                    let all: Vec<(String, Val)> = module
                        .scope
                        .vars
                        .borrow()
                        .iter()
                        .filter(|(n, _)| !n.starts_with('_'))
                        .map(|(n, v)| (n.clone(), v.clone()))
                        .collect();
                    for (name, val) in all {
                        scope.declare(&name, val);
                    }
                }
            }
            if let Target::Library(library_name) = &target {
                for name in super::directives::public_names(library_name) {
                    scope.declare(name, library(&format!("{library_name}.{name}")));
                }
            }
            return;
        }
        for item in nd.fields("name") {
            let (name, alias) = if item.is("aliased_import") {
                (item.field_text("name"), item.field_text("alias"))
            } else {
                (item.text().to_owned(), item.text().to_owned())
            };
            let val = match &target {
                Target::Library(library_name) => self
                    .library_model(library_name, &name)
                    .unwrap_or_else(|| library(&format!("{library_name}.{name}"))),
                Target::Folder(path) => match self.project.at(&format!("{path}/{name}")) {
                    Some(found) => self.target_value(&found),
                    None => Val::opaque(None),
                },
                Target::File(rel) => match self.load(rel) {
                    Some(module) => self
                        .module_name(module.id, &name)
                        .unwrap_or_else(|| Val::ext("%late", &[&module.id.to_string(), &name])),
                    None => Val::opaque(None),
                },
            };
            scope.declare(&alias, val);
        }
    }

    fn import(&self, nd: &Nd, scope: &Rc<Scope>) {
        for item in nd.fields("name") {
            if item.is("aliased_import") {
                let target = self.project.resolve(&item.field_text("name"), 0, &nd.f.rel);
                scope.declare(&item.field_text("alias"), self.target_value(&target));
                continue;
            }
            let dotted = item.text().to_owned();
            // Loaded for its effects; the name is that of the outer package.
            let target = self.project.resolve(&dotted, 0, &nd.f.rel);
            if let Target::File(rel) = &target {
                self.load(rel);
            }
            let first = dotted.split('.').next().unwrap_or(&dotted).to_owned();
            let outer = match target {
                Target::Library(_) => library(&first),
                _ => self.target_value(&self.project.resolve(&first, 0, &nd.f.rel)),
            };
            scope.declare(&first, outer);
        }
    }

    pub fn name_in(&self, name: &str, scope: &Rc<Scope>) -> Option<Val> {
        if let Some(val) = scope.get(name) {
            return Some(self.settled_name(val));
        }
        Some(match name {
            "int"
            | "str"
            | "float"
            | "bool"
            | "dict"
            | "list"
            | "tuple"
            | "set"
            | "frozenset"
            | "bytes"
            | "object"
            | "type"
            | "len"
            | "range"
            | "enumerate"
            | "zip"
            | "sorted"
            | "reversed"
            | "map"
            | "filter"
            | "min"
            | "max"
            | "sum"
            | "any"
            | "all"
            | "print"
            | "getattr"
            | "setattr"
            | "hasattr"
            | "isinstance"
            | "issubclass"
            | "super"
            | "open"
            | "iter"
            | "next"
            | "abs"
            | "round"
            | "repr"
            | "vars"
            | "dir"
            | "globals"
            | "id"
            | "hash"
            | "callable"
            | "property"
            | "staticmethod"
            | "classmethod"
            | "Exception"
            | "ValueError"
            | "KeyError"
            | "TypeError"
            | "RuntimeError"
            | "NotImplementedError"
            | "PermissionError"
            | "FileNotFoundError"
            | "__import__"
            | "anext"
            | "aiter"
            | "BaseException"
            | "LookupError"
            | "IndexError"
            | "AttributeError" => Val::ext("builtins", &[name]),
            _ => return None,
        })
    }

    // ----- Statements -----

    pub fn block(&self, nd: &Nd, scope: &Rc<Scope>) -> Flow {
        for item in nd.kids() {
            let flow = self.exec(&item, scope);
            if flow != Flow::Next {
                return flow;
            }
        }
        Flow::Next
    }

    /// Run code that may or may not run.
    pub fn maybe(&self, work: impl FnOnce() -> Flow) -> Flow {
        self.unsure.set(self.unsure.get() + 1);
        let flow = work();
        self.unsure.set(self.unsure.get() - 1);
        flow
    }

    fn exec(&self, nd: &Nd, scope: &Rc<Scope>) -> Flow {
        if matches!(nd.kind(), "for_statement" | "while_statement") {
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
                for item in nd.kids() {
                    self.eval(&item, scope);
                }
                if self.halted.replace(false) && self.following() {
                    return Flow::Return;
                }
            }
            "import_statement" => self.import(nd, scope),
            "import_from_statement" => self.import_from(nd, scope),
            "function_definition" | "class_definition" | "decorated_definition" => {
                self.definition(nd, scope);
            }
            "return_statement" => {
                let val = match nd.kids().first() {
                    Some(inner) => self.eval(inner, scope),
                    None => Val::Null,
                };
                self.give(val);
                self.halted.set(false);
                if self.unsure.get() > 0 {
                    // The next answer is another one.
                    self.note(|r| {
                        r.open = None;
                        r.status = None;
                    });
                }
                return Flow::Return;
            }
            "raise_statement" => {
                if let Some(inner) = nd.kids().first() {
                    let val = self.eval(inner, scope);
                    self.raised(&val);
                }
                if self.unsure.get() == 0 {
                    self.note(|r| r.ended = true);
                }
                return Flow::Return;
            }
            "if_statement" => return self.if_statement(nd, scope),
            "for_statement" => return self.for_statement(nd, scope),
            "while_statement" => {
                if let Some(body) = nd.field("body") {
                    if let Some(test) = nd.field("condition") {
                        self.eval(&test, scope);
                    }
                    self.maybe(|| self.block(&body, scope));
                }
            }
            "with_statement" => {
                let clause = nd.kid("with_clause").map(|c| c.kids()).unwrap_or_default();
                let mut held = Vec::new();
                for item in clause {
                    let Some(value) = item.field("value") else {
                        continue;
                    };
                    if value.is("as_pattern") {
                        let kids = value.kids();
                        let val = kids.first().map(|v| self.eval(v, scope));
                        let alias = value.field("alias").and_then(|a| a.kids().first().cloned());
                        if let (Some(val), Some(alias)) = (val, alias) {
                            held.push(val.clone());
                            let val = self.entered(val);
                            self.assign(&alias, val, scope);
                        }
                    } else {
                        held.push(self.eval(&value, scope));
                    }
                }
                let before = self.default_pushed(&held);
                if let Some(body) = nd.field("body") {
                    let flow = self.block(&body, scope);
                    for val in &held {
                        self.left(val);
                    }
                    if let Some(before) = before {
                        self.default_back(before);
                    }
                    return flow;
                }
            }
            "try_statement" => {
                let mut flow = Flow::Next;
                if let Some(body) = nd.field("body") {
                    flow = self.block(&body, scope);
                }
                for item in nd.kids() {
                    match item.kind() {
                        "except_clause" => {
                            self.note(|r| r.ended = false);
                            // An import that fails has another way to go on.
                            let failed = !self.following()
                                && nd
                                    .field("body")
                                    .is_some_and(|b| !b.text().contains("import "));
                            if failed {
                                continue;
                            }
                            if !self.following() && self.imported(nd, scope) {
                                continue;
                            }
                            let value = item.field("value");
                            let alias = item
                                .field("alias")
                                .or_else(|| value.as_ref()?.field("alias"));
                            if let Some(alias) = alias {
                                scope.declare(alias.text(), Val::opaque(None));
                            }
                            if let Some(body) = item.kid("block") {
                                self.maybe(|| self.block(&body, scope));
                            }
                        }
                        "else_clause" => {
                            if let Some(body) = item.field("body") {
                                flow = self.block(&body, scope);
                            }
                        }
                        "finally_clause" => {
                            if let Some(body) = item.kid("block") {
                                self.block(&body, scope);
                            }
                        }
                        _ => {}
                    }
                }
                return flow;
            }
            "match_statement" => {
                if let Some(subject) = nd.field("subject") {
                    let val = self.eval(&subject, scope);
                    return self.match_statement(nd, &val, scope);
                }
            }
            "assert_statement" => {
                let sure = || "local:%assert".to_owned();
                self.shared.borrow_mut().insert(sure(), Val::Bool(true));
                for item in nd.kids() {
                    self.eval(&item, scope);
                }
                self.shared.borrow_mut().remove(&sure());
            }
            "break_statement" => return Flow::Break,
            "continue_statement" => return Flow::Continue,
            "global_statement" | "nonlocal_statement" => {
                for item in nd.kids() {
                    let name = item.text();
                    let mut names = scope.get("%outer").map(|n| n.items()).unwrap_or_default();
                    names.push(Val::str(name));
                    scope.declare("%outer", Val::list(names));
                }
            }
            "type_alias_statement" => {
                let kids = nd.kids();
                if let [name, value] = kids.as_slice() {
                    let val = self.eval(value, scope);
                    let name = name.kids().first().unwrap_or(name).text().to_owned();
                    scope.declare(&name, val);
                }
            }
            _ => {}
        }
        Flow::Next
    }

    /// Whether the names a try block imports are there.
    fn imported(&self, nd: &Nd, scope: &Rc<Scope>) -> bool {
        let Some(body) = nd.field("body") else {
            return true;
        };
        body.kids().iter().all(|item| {
            !item.is("import_from_statement")
                || item.fields("name").iter().all(|n| {
                    let name = n.field("alias").unwrap_or(n.clone());
                    scope.get(name.text()).is_some_and(|v| !v.is_opaque())
                })
        })
    }

    pub fn give(&self, val: Val) {
        if let Some(list) = self.returns.borrow_mut().last_mut() {
            list.push(val);
        }
    }

    fn if_statement(&self, nd: &Nd, scope: &Rc<Scope>) -> Flow {
        let mut branches: Vec<(Option<Nd>, Nd)> = Vec::new();
        if let (Some(test), Some(body)) = (nd.field("condition"), nd.field("consequence")) {
            branches.push((Some(test), body));
        }
        for item in nd.kids() {
            match item.kind() {
                "elif_clause" => {
                    if let (Some(test), Some(body)) =
                        (item.field("condition"), item.field("consequence"))
                    {
                        branches.push((Some(test), body));
                    }
                }
                "else_clause" => {
                    if let Some(body) = item.field("body") {
                        branches.push((None, body));
                    }
                }
                _ => {}
            }
        }
        let mut open = false;
        let mut all_return = true;
        let mut closed = false;
        for (test, body) in branches {
            if let Some((name, fits, rest)) =
                test.as_ref().and_then(|t| self.split_by_kind(t, scope))
            {
                // Each of the values goes its own way.
                open = true;
                let mut left = false;
                for one in &fits {
                    scope.declare(&name, one.clone());
                    left |= self.maybe(|| self.block(&body, scope)) == Flow::Next;
                }
                all_return &= !left;
                scope.declare(
                    &name,
                    Val::one_of(if left { [rest, fits].concat() } else { rest }),
                );
                continue;
            }
            let truth = match &test {
                Some(test) => self.truth(test, scope),
                None => Some(true),
            };
            match truth {
                Some(true) if !open => {
                    let flow = self.block(&body, scope);
                    // An application that runs did not fail while it started.
                    return if !self.following() && gives_up(&body) {
                        Flow::Next
                    } else {
                        flow
                    };
                }
                Some(true) => {
                    closed = true;
                    let flow = self.maybe(|| self.block(&body, scope));
                    all_return &= flow == Flow::Return;
                    break;
                }
                Some(false) => {}
                None => {
                    open = true;
                    let flow = self.maybe(|| self.block(&body, scope));
                    all_return &= flow == Flow::Return;
                    if let (Some(test), Flow::Return | Flow::Continue, true) =
                        (&test, flow, self.following())
                    {
                        self.narrow(test, scope);
                    }
                }
            }
        }
        if open && closed && all_return {
            return Flow::Return;
        }
        Flow::Next
    }

    /// isinstance(result, tuple) when some of the values result may have are
    /// tuples and the others are not.
    fn split_by_kind(&self, test: &Nd, scope: &Rc<Scope>) -> Option<(String, Vec<Val>, Vec<Val>)> {
        let (call, other_way) = if test.is("not_operator") {
            (test.field("argument")?, true)
        } else {
            (test.clone(), false)
        };
        if !call.is("call") || call.field_text("function") != "isinstance" {
            return None;
        }
        let args = call.field("arguments")?.kids();
        let [name, ty] = args.as_slice() else {
            return None;
        };
        let name = name.is("identifier").then(|| name.text().to_owned())?;
        let Some(Val::OneOf(all)) = scope.get(&name) else {
            return None;
        };
        let ty = self.eval(ty, scope);
        let mut fits = Vec::new();
        let mut rest = Vec::new();
        for one in all.iter() {
            if super::eval::kind_is(one, &ty)? == other_way {
                rest.push(one.clone());
            } else {
                fits.push(one.clone());
            }
        }
        (!fits.is_empty() && !rest.is_empty()).then_some((name, fits, rest))
    }

    /// Whether a condition holds, when that is known.
    pub fn truth(&self, test: &Nd, scope: &Rc<Scope>) -> Option<bool> {
        if test.text() == "TYPE_CHECKING" || test.text() == "typing.TYPE_CHECKING" {
            return Some(true);
        }
        if test.is("parenthesized_expression") {
            if let [inner] = test.kids().as_slice() {
                return self.truth(inner, scope);
            }
        }
        // One unknown part leaves the whole open, unless the other one decides.
        if let (true, Some(left), Some(right)) = (
            test.is("boolean_operator") && !self.following(),
            test.field("left"),
            test.field("right"),
        ) {
            let decides = test.field_text("operator") == "or";
            let first = self.truth(&left, scope);
            if first == Some(decides) {
                return first;
            }
            let second = self.truth(&right, scope);
            return if second == Some(decides) {
                second
            } else {
                first.and(second)
            };
        }
        let val = self.eval(test, scope);
        if self.following() && matches!(val, Val::Inst(_) | Val::List(_) | Val::Map(_)) {
            // Only an example of what may be there.
            return None;
        }
        val.truthy()
    }

    /// A name that was compared with None is something else further on.
    fn narrow(&self, test: &Nd, scope: &Rc<Scope>) {
        let name = match test.kind() {
            "not_operator" => test.field("argument"),
            "comparison_operator"
                if matches!(test.field_text("operators").as_str(), "is" | "==") =>
            {
                let kids = test.kids();
                match kids.as_slice() {
                    [left, right] if right.is("none") => Some(left.clone()),
                    _ => None,
                }
            }
            _ => None,
        };
        let Some(name) = name.filter(|n| n.is("identifier")) else {
            return;
        };
        if let Some(Val::OneOf(all)) = scope.get(name.text()) {
            let rest = all.iter().filter(|v| !v.is_nothing()).cloned().collect();
            scope.declare(name.text(), Val::one_of(rest));
        }
    }

    fn for_statement(&self, nd: &Nd, scope: &Rc<Scope>) -> Flow {
        let (Some(left), Some(right), Some(body)) =
            (nd.field("left"), nd.field("right"), nd.field("body"))
        else {
            return Flow::Next;
        };
        let over = self.eval(&right, scope);
        match self.known_items(&over) {
            Some(items) => {
                let most = if self.following() { 3 } else { 2_000 };
                for item in items.into_iter().take(most) {
                    self.assign(&left, item, scope);
                    match self.block(&body, scope) {
                        Flow::Return => return Flow::Return,
                        Flow::Break => break,
                        Flow::Next | Flow::Continue => {}
                    }
                }
            }
            None => {
                let item = self.element_of(&over);
                self.assign(&left, item, scope);
                self.maybe(|| self.block(&body, scope));
            }
        }
        Flow::Next
    }

    /// Whether a text that is known, or the segment of a tree of resources that
    /// is looked up, takes this case.
    fn case_fits(&self, pattern: &Nd, case: &Nd, subject: &Val, scope: &Rc<Scope>) -> Option<bool> {
        let nobody = Val::str("");
        let segment = self.segment_is(subject, &nobody).is_some();
        if !(segment || matches!(subject, Val::Str(_))) || case.field("guard").is_some() {
            return None;
        }
        let text = pattern.text();
        if text.chars().all(|c| c.is_alphanumeric() || c == '_') {
            return Some(true);
        }
        let texts: Vec<Val> = pattern
            .all("string")
            .iter()
            .map(|s| self.eval(s, scope))
            .collect();
        // "a" | "b" and nothing else
        let plain = text.split('|').all(|p| p.trim().starts_with(['"', '\'']));
        if !plain || texts.is_empty() || texts.iter().any(|t| t.as_str().is_none()) {
            return None;
        }
        Some(!segment && texts.iter().any(|t| t.as_str() == subject.as_str()))
    }

    fn match_statement(&self, nd: &Nd, subject: &Val, scope: &Rc<Scope>) -> Flow {
        let on_method = subject.as_http() == Some(&crate::langs::script::value::Http::Method);
        let now = self.method_now().filter(|_| on_method);
        let mut all_return = true;
        let mut closed = false;
        let cases = nd.field("body").map(|b| b.kids()).unwrap_or_default();
        for case in cases {
            let Some(body) = case.field("consequence") else {
                continue;
            };
            let pattern = case.kids().into_iter().find(|k| k.is("case_pattern"));
            let text = pattern
                .as_ref()
                .map(|p| p.text().to_owned())
                .unwrap_or_default();
            let fits = pattern
                .as_ref()
                .and_then(|p| self.case_fits(p, &case, subject, scope));
            if fits == Some(false) {
                continue;
            }
            if fits == Some(true) {
                if let Some(name) = pattern.filter(|_| text != "_" && !text.contains(['"', '\''])) {
                    scope.declare(name.text(), subject.clone());
                }
                return self.block(&body, scope);
            }
            if on_method {
                for word in text.split('|') {
                    let word = word.trim().trim_matches(['"', '\'']).to_uppercase();
                    if word.chars().all(char::is_alphabetic) && word.len() > 2 {
                        self.note(|r| {
                            if !r.methods.contains(&word) {
                                r.methods.push(word.clone());
                            }
                        });
                    }
                }
                if let Some(now) = &now {
                    let fits = text == "_"
                        || text.contains(&format!("\"{now}\""))
                        || text.contains(&format!("'{now}'"));
                    if fits {
                        return self.block(&body, scope);
                    }
                    continue;
                }
            }
            if let Some(name) =
                pattern.filter(|_| text.chars().all(|c| c.is_alphanumeric() || c == '_'))
            {
                scope.declare(name.text(), subject.clone());
                closed = true;
            }
            let flow = self.maybe(|| self.block(&body, scope));
            all_return &= flow == Flow::Return;
        }
        if closed && all_return {
            Flow::Return
        } else {
            Flow::Next
        }
    }

    // ----- Definitions -----

    fn definition(&self, nd: &Nd, scope: &Rc<Scope>) {
        let (inner, marks) = if nd.is("decorated_definition") {
            let Some(inner) = nd.field("definition") else {
                return;
            };
            let marks: Vec<Nd> = nd
                .kids()
                .into_iter()
                .filter(|k| k.is("decorator"))
                .collect();
            (inner, marks)
        } else {
            (nd.clone(), Vec::new())
        };
        let name = inner.field_text("name");
        // Decorators are evaluated from the top and applied from the bottom.
        let vals: Vec<(Val, Nd)> = marks
            .iter()
            .filter_map(|m| Some((self.eval(m.kids().first()?, scope), m.clone())))
            .collect();
        let made = if inner.is("class_definition") {
            self.class(&inner, scope, &vals)
        } else {
            Val::Func(Rc::new(Func {
                name: name.clone(),
                nd: inner.clone(),
                scope: Rc::clone(scope),
                this: None,
                owner: None,
                module: scope.module,
                decorators: Vec::new(),
                props: RefCell::new(Vec::new()),
            }))
        };
        // The name is there before the decorators run, for those that look it up.
        scope.declare(&name, made.clone());
        let mut current = made;
        for (dec, mark) in vals.iter().rev() {
            current = self.decorated(dec, current, mark);
        }
        scope.declare(&name, current);
    }

    /// Apply one decorator to a function or a class.
    fn decorated(&self, dec: &Val, target: Val, mark: &Nd) -> Val {
        if let Some(val) = self.decorate(dec, &target, mark) {
            return val;
        }
        let mut result = target.clone();
        if let (Val::Func(func), false) = (dec, self.following()) {
            // It may register the function, or return something else.
            let before = self.count.get();
            let made = self.call_func(func, Given::of(vec![target.clone()]), None, Some(mark));
            if self.count.get() != before {
                self.mark_reached(mark.id());
            }
            // method_decorator(...)(View) of a library gives the class back.
            let same = |val: &Val| match (val, &target) {
                (Val::Class(a), Val::Class(b)) => Rc::ptr_eq(a, b),
                _ => false,
            };
            match (&made, &target) {
                // It turned a function into a decorator.
                (Val::Func(made_of), Val::Func(_)) if gives_function(made_of, 4) => result = made,
                (Val::Func(_), Val::Func(_)) | (Val::Nothing | Val::Null, _) => {}
                (made, _)
                    if made
                        .as_call()
                        .is_some_and(|(_, args, _)| args.iter().any(same)) => {}
                (Val::OneOf(some), _) if some.iter().any(same) => {}
                (made, _) if made.is_opaque() => {}
                _ => result = made,
            }
        } else if !self.following()
            && matches!(dec, Val::Inst(inst) if inst.class.find_method("__call__").is_some())
        {
            // @route('/a') with a class named route: it keeps what it is given.
            let before = self.count.get();
            self.call_val(dec, Given::of(vec![target.clone()]), Some(mark));
            if self.count.get() != before {
                self.mark_reached(mark.id());
            }
        }
        with_decorator(&result, dec, mark.line())
    }

    /// A class from its body.
    fn class(&self, nd: &Nd, scope: &Rc<Scope>, marks: &[(Val, Nd)]) -> Val {
        let mut bases = Vec::new();
        let mut keywords = Vec::new();
        if let Some(list) = nd.field("superclasses") {
            let given = self.arguments(&list, scope);
            for base in given.args {
                // Base[Item] is Base as well.
                if let Some((Val::Class(of), _)) = super::types::generic_of(&base) {
                    bases.push(Val::Class(Rc::clone(of)));
                }
                bases.push(base);
            }
            keywords = given.named;
        }
        let outer = match nd.field("type_parameters") {
            Some(list) => {
                let own = Scope::new(Some(Rc::clone(scope)), scope.module);
                for item in list.kids() {
                    let name = item
                        .text()
                        .split([':', '='])
                        .next()
                        .unwrap_or("")
                        .trim()
                        .to_owned();
                    let var = Val::call(
                        Val::ext("typing", &["TypeVar"]),
                        vec![Val::str(&name)],
                        Vec::new(),
                        None,
                    );
                    own.declare(&name, var);
                }
                own
            }
            None => Rc::clone(scope),
        };
        let scope = &outer;
        let inner = Scope::new(Some(Rc::clone(scope)), scope.module);
        let class = Rc::new(Class {
            name: nd.field_text("name"),
            nd: nd.clone(),
            scope: Rc::clone(scope),
            module: scope.module,
            bases,
            decorators: marks.iter().map(|(v, n)| (v.clone(), n.line())).collect(),
            methods: RefCell::new(Vec::new()),
            statics: RefCell::new(Vec::new()),
            above: std::cell::OnceCell::new(),
        });
        for (key, val) in keywords {
            class.statics.borrow_mut().push((format!("%{key}"), val));
        }
        self.classes.borrow_mut().push(Rc::clone(&class));
        let Some(body) = nd.field("body") else {
            return Val::Class(class);
        };
        self.returns.borrow_mut().push(Vec::new());
        for item in body.kids() {
            // Method names are taken in the order they are written.
            self.exec(&item, &inner);
            let names: Vec<String> = match item.kind() {
                "function_definition" | "class_definition" => vec![item.field_text("name")],
                "decorated_definition" => item
                    .field("definition")
                    .map(|d| d.field_text("name"))
                    .into_iter()
                    .collect(),
                "expression_statement" => item
                    .kids()
                    .iter()
                    .filter(|k| k.is("assignment"))
                    .filter_map(|k| k.field("left"))
                    .flat_map(|l| {
                        if l.is("identifier") {
                            vec![l.text().to_owned()]
                        } else {
                            l.kids().iter().map(|k| k.text().to_owned()).collect()
                        }
                    })
                    .collect(),
                _ => {
                    let vars = inner.vars.borrow();
                    let new = vars.keys().filter(|k| {
                        !k.starts_with('%') && class.fixed(k).is_none() && class.method(k).is_none()
                    });
                    let mut new: Vec<String> = new.cloned().collect();
                    new.sort();
                    new
                }
            };
            for name in names {
                let Some(val) = inner.vars.borrow().get(&name).cloned() else {
                    continue;
                };
                match val {
                    Val::Func(func)
                        if func.owner.is_none() && func.nd.is("function_definition") =>
                    {
                        let own = Rc::new(Func {
                            name: func.name.clone(),
                            nd: func.nd.clone(),
                            scope: Rc::clone(&func.scope),
                            this: None,
                            owner: Some(Rc::clone(&class)),
                            module: func.module,
                            decorators: func.decorators.clone(),
                            props: RefCell::new(func.props.borrow().clone()),
                        });
                        class.methods.borrow_mut().push((name, own));
                    }
                    other => put(&mut class.statics.borrow_mut(), &name, other),
                }
            }
        }
        self.returns.borrow_mut().pop();
        self.attach_view(&class);
        self.class_made(&class, nd);
        Val::Class(class)
    }

    /// Code of the project that runs when a class is made: __init_subclass__ of
    /// a base, and a metaclass. Both are used to keep a list of all of them.
    fn class_made(&self, class: &Rc<Class>, nd: &Nd) {
        if self.following() {
            return;
        }
        let line = class.line_up();
        let whole = Val::Class(Rc::clone(class));
        if let Some(func) = line
            .iter()
            .skip(1)
            .find_map(|c| c.method("__init_subclass__"))
        {
            let named = class
                .statics
                .borrow()
                .iter()
                .filter_map(|(k, v)| Some((k.strip_prefix('%')?.to_owned(), v.clone())))
                .collect();
            let given = Given {
                args: Vec::new(),
                named,
            };
            self.call_func(&func, given, Some(whole.clone()), Some(nd));
        }
        let Some(Val::Class(meta)) = line.iter().find_map(|c| c.fixed("%metaclass")) else {
            return;
        };
        let table = Val::map(self.members_of(&whole).unwrap_or_default());
        let args = vec![Val::str(&class.name), Val::list(class.bases.clone()), table];
        if let Some(func) = meta.find_method("__new__") {
            let before = self
                .shared
                .borrow_mut()
                .insert("%making".to_owned(), whole.clone());
            let mut all = vec![Val::Class(Rc::clone(&meta))];
            all.extend(args.iter().cloned());
            self.call_func(&func, Given::of(all), None, Some(nd));
            let mut shared = self.shared.borrow_mut();
            match before {
                Some(before) => shared.insert("%making".to_owned(), before),
                None => shared.remove("%making"),
            };
        }
        if let Some(func) = meta.find_method("__init__") {
            self.call_func(&func, Given::of(args), Some(whole), Some(nd));
        }
    }

    /// The annotated names of a class body: name, type, value, comment node.
    pub fn annotated(&self, class: &Rc<Class>) -> Vec<(String, Nd, Option<Nd>, Nd)> {
        let mut out = Vec::new();
        let Some(body) = class.nd.field("body") else {
            return out;
        };
        for item in body.kids() {
            if !item.is("expression_statement") {
                continue;
            }
            for kid in item.kids() {
                if !kid.is("assignment") {
                    continue;
                }
                if let (Some(left), Some(ty)) = (kid.field("left"), kid.field("type")) {
                    out.push((left.text().to_owned(), ty, kid.field("right"), item.clone()));
                }
            }
        }
        out
    }

    // ----- Calls -----

    pub fn params_of(&self, nd: &Nd) -> Vec<ParamDecl> {
        let mut out = Vec::new();
        let Some(list) = nd.field("parameters") else {
            return out;
        };
        for item in list.kids() {
            let mut kind = Kind::Plain;
            let (name, ty, default) = match item.kind() {
                "identifier" => (item.text().to_owned(), None, None),
                "typed_parameter" => {
                    let inner = item.kids().into_iter().next();
                    let inner = match inner {
                        Some(inner) => inner,
                        None => continue,
                    };
                    kind = splat_kind(&inner);
                    let name = inner.text().trim_start_matches('*').to_owned();
                    (name, item.field("type"), None)
                }
                "default_parameter" => (item.field_text("name"), None, item.field("value")),
                "typed_default_parameter" => (
                    item.field_text("name"),
                    item.field("type"),
                    item.field("value"),
                ),
                "list_splat_pattern" | "dictionary_splat_pattern" => {
                    kind = splat_kind(&item);
                    (item.text().trim_start_matches('*').to_owned(), None, None)
                }
                _ => continue,
            };
            out.push(ParamDecl {
                name,
                ty,
                default,
                kind,
            });
        }
        out
    }

    pub fn is_static_method(func: &Func) -> bool {
        func.decorators
            .iter()
            .any(|(d, _)| d.ext_name() == Some(("builtins", "staticmethod".to_owned())))
    }

    pub fn call_func(
        &self,
        func: &Rc<Func>,
        given: Given,
        this: Option<Val>,
        at: Option<&Nd>,
    ) -> Val {
        let Some(key) = self.call_key(func, &given, this.as_ref()) else {
            return self
                .fuel
                .part(|| self.call_func_in(func, given, this, at))
                .0;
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
            return self.call_again(key, func, given, this, at);
        }
        self.known_calls
            .borrow_mut()
            .entry(key)
            .or_insert(Known::Once);
        self.records.borrow_mut().push(Record::default());
        let (val, _) = self.call_aside(func, given, this, at);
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
        given: Given,
        this: Option<Val>,
        at: Option<&Nd>,
    ) -> Val {
        let state = || (self.halted.get(), locals(&self.shared.borrow(), "local:"));
        let before = state();
        self.records.borrow_mut().push(Record::default());
        let (val, short) = self.call_aside(func, given.clone(), this.clone(), at);
        let record = self.records.borrow_mut().pop().unwrap_or_default();
        let same = !short
            && record.stands_alone()
            && state() == before
            && self.call_key(func, &given, this.as_ref()).as_ref() == Some(&key);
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

    /// Forget what was remembered of calls.
    pub fn forget(&self) {
        self.known_calls.borrow_mut().clear();
        self.answers.borrow_mut().clear();
        self.held.borrow_mut().clear();
    }

    /// Run a call that does not have the request. Tells also whether another
    /// handler may see more of it.
    fn call_aside(
        &self,
        func: &Rc<Func>,
        given: Given,
        this: Option<Val>,
        at: Option<&Nd>,
    ) -> (Val, bool) {
        let (val, cut, short) = self.fuel.aside(|| self.call_func_in(func, given, this, at));
        if cut {
            self.notes.borrow_mut().insert(SIDE_CUT.to_owned());
        }
        (val, short)
    }

    /// What tells one call of a handler from another; none for a call that has
    /// the request in its hands.
    fn call_key(&self, func: &Rc<Func>, given: &Given, this: Option<&Val>) -> Option<String> {
        if !self.following()
            || func.scope.parent.is_some()
            || !self.binds.borrow().is_empty()
            || self.running.borrow().contains(&func.nd.id())
        {
            return None;
        }
        // What was put on the request or on g is part of what the call sees.
        let mut key = format!(
            "{:?} {:?} {} {} {} {} {:?}",
            func.nd.id(),
            self.method.borrow(),
            self.family.get(),
            self.unsure.get() > 0,
            self.outgoing.get(),
            self.taking.get(),
            locals(&self.shared.borrow(), "local:put:"),
        );
        let mut left = 60;
        for (name, _) in &given.named {
            key.push_str(name);
            key.push('=');
        }
        let good = this
            .or(func.this.as_ref())
            .into_iter()
            .chain(&given.args)
            .chain(given.named.iter().map(|(_, v)| v))
            .all(|v| {
                key.push(' ');
                v.mark(&mut key, &mut left)
            });
        good.then_some(key)
    }

    fn call_func_in(
        &self,
        func: &Rc<Func>,
        given: Given,
        this: Option<Val>,
        at: Option<&Nd>,
    ) -> Val {
        let id = func.nd.id();
        let again = self.running.borrow().iter().filter(|r| **r == id).count();
        if again > 2 || self.depth.get() > MAX_DEPTH || !self.step() || self.too_deep(at) {
            return Val::opaque(at);
        }
        self.running.borrow_mut().push(id);
        self.callers.borrow_mut().push(at.map(Nd::id));
        self.ran.borrow_mut().insert(id);
        self.depth.set(self.depth.get() + 1);
        self.returns.borrow_mut().push(Vec::new());
        let scope = Scope::new(Some(Rc::clone(&func.scope)), func.module);
        scope.declare("%unsure", Val::Int(i64::from(self.unsure.get())));
        if let Some(owner) = &func.owner {
            scope.declare("%owner", Val::Class(Rc::clone(owner)));
        }
        let mut args: Vec<Val> = given.args;
        let this = this.or_else(|| func.this.clone());
        if let Some(this) = this {
            if func.owner.is_some() && !Self::is_static_method(func) {
                args.insert(0, this.clone());
            }
            scope.declare("%self", this);
        }
        let mut args = args.into_iter();
        let mut named = given.named;
        for decl in self.params_of(&func.nd) {
            let val = match decl.kind {
                Kind::Star => Val::list(args.by_ref().collect()),
                Kind::DoubleStar => Val::map(std::mem::take(&mut named)),
                Kind::Plain => {
                    let by_name = named.iter().position(|(n, _)| *n == decl.name);
                    let val = match by_name {
                        Some(i) => Some(named.remove(i).1),
                        None => args.next(),
                    };
                    match (val, &decl.default) {
                        (Some(val), _) => self.with_type(val, decl.ty.as_ref(), &func.scope),
                        (None, Some(default)) => {
                            let val = self.eval(default, &func.scope);
                            self.given_default(val, decl.ty.as_ref(), &func.scope)
                        }
                        (None, None) => {
                            self.with_type(Val::opaque(None), decl.ty.as_ref(), &func.scope)
                        }
                    }
                }
            };
            scope.declare(&decl.name, val);
        }
        if let Some(body) = func.nd.field("body") {
            if func.nd.is("lambda") {
                let val = self.eval(&body, &scope);
                self.give(val);
            } else {
                self.block(&body, &scope);
            }
        }
        let given = self.returns.borrow_mut().pop().unwrap_or_default();
        self.depth.set(self.depth.get() - 1);
        self.running.borrow_mut().pop();
        self.callers.borrow_mut().pop();
        if self.following() {
            let mut some: Vec<Val> = given
                .iter()
                .filter(|v| !matches!(v, Val::Nothing))
                .cloned()
                .collect();
            // return HTTPError(401), or else what a handler without an answer gives
            let refusal = |v: &Val| v.as_call().is_some() && self.failure(v).is_some();
            if !some.is_empty() && some.len() < given.len() && some.iter().all(refusal) {
                some.push(Val::Null);
            }
            let val = Val::one_of(some);
            if val.is_opaque() || matches!(&val, Val::Nothing) {
                if let Some(ty) = func.nd.field("return_type") {
                    return self.with_type(val, Some(&ty), &func.scope);
                }
            }
            return val;
        }
        if is_generator(func) {
            return Val::list(given);
        }
        given
            .iter()
            .rev()
            .find(|v| !v.is_nothing() && !v.is_opaque())
            .or_else(|| given.last())
            .cloned()
            .unwrap_or(Val::Nothing)
    }

    /// Give an unknown value its declared type.
    fn with_type(&self, val: Val, ty: Option<&Nd>, scope: &Rc<Scope>) -> Val {
        let unknown = val.is_opaque() || matches!(val, Val::Nothing);
        match ty {
            Some(ty) if unknown => {
                let declared = self.eval(ty, scope);
                self.value_of_type(&declared, scope)
            }
            _ => val,
        }
    }

    /// A field of a dataclass: a part of the request nobody typed has the type
    /// the class declares for it.
    fn as_declared(&self, val: Val, ty: Option<&Nd>, scope: &Rc<Scope>) -> Val {
        let untyped =
            val.as_http().is_some() && crate::model::is_unknown_schema(&self.schema_of(&val));
        if untyped {
            let typed = self.with_type(Val::opaque(None), ty, scope);
            if !crate::model::is_unknown_schema(&self.schema_of(&typed)) {
                return typed;
            }
        }
        self.with_type(val, ty, scope)
    }

    /// A default is one example of what a parameter holds.
    fn given_default(&self, val: Val, ty: Option<&Nd>, scope: &Rc<Scope>) -> Val {
        if self.following() && ty.is_some() && matches!(val, Val::Null) {
            return self.with_type(Val::opaque(None), ty, scope);
        }
        val
    }

    /// Make an object of a class of the repository.
    pub fn instance(&self, class: &Rc<Class>, given: Given, at: Option<&Nd>) -> Val {
        let inst = Rc::new(Inst {
            class: Rc::clone(class),
            props: RefCell::new(Vec::new()),
        });
        let val = Val::Inst(Rc::clone(&inst));
        match class.find_method("__init__") {
            Some(init) => {
                self.call_func(&init, given, Some(val.clone()), at);
            }
            None => self.construct_base(&inst, class, given, at),
        }
        val
    }

    /// What a library does when it makes the object: remember the arguments,
    /// or make the application behind it.
    pub fn construct_base(
        &self,
        inst: &Rc<Inst>,
        class: &Rc<Class>,
        given: Given,
        at: Option<&Nd>,
    ) {
        for owner in class.line_up() {
            for base in &owner.bases {
                if matches!(base, Val::Class(_)) {
                    continue;
                }
                let made = self.apart_or_here(base, given.clone(), at);
                if let Some(router) = made.as_router() {
                    for key in ["routes", "trailing_slash"] {
                        if let Some(val) = class.find_fixed(key) {
                            let name = if key == "routes" { "%routes" } else { key };
                            router.set_prop(name, val);
                        }
                    }
                }
                let mut props = inst.props.borrow_mut();
                if made.as_router().is_some() {
                    put(&mut props, "%router", made);
                } else {
                    put(&mut props, "%base", made);
                }
                for (key, val) in &given.named {
                    if props.iter().all(|(k, _)| k != key) {
                        props.push((key.clone(), val.clone()));
                    }
                }
                return;
            }
        }
        // Dataclasses and models take their fields by name.
        let fields = self.annotated(class);
        let mut held = Vec::new();
        for (i, val) in given.args.iter().enumerate() {
            if let Some((name, ty, ..)) = fields.get(i) {
                held.push((
                    name.clone(),
                    self.as_declared(val.clone(), Some(ty), &class.scope),
                ));
            }
        }
        for (key, val) in given.named {
            let ty = fields.iter().find(|(name, ..)| *name == key).map(|f| &f.1);
            held.push((key, self.as_declared(val, ty, &class.scope)));
        }
        let mut props = inst.props.borrow_mut();
        for (key, val) in held {
            put(&mut props, &key, val);
        }
    }

    fn apart_or_here(&self, base: &Val, given: Given, at: Option<&Nd>) -> Val {
        if self.following() {
            return Val::call(base.clone(), given.args, given.named, at);
        }
        self.library_call(base, given, at)
    }

    /// Call whatever a value is.
    pub fn call_val(&self, callee: &Val, given: Given, at: Option<&Nd>) -> Val {
        if self.too_deep(at) {
            return Val::opaque(at);
        }
        match callee {
            Val::Func(func) => self.call_func(func, given, None, at),
            Val::Class(class) => self.make(class, given, at),
            Val::OneOf(all) => Val::one_of(
                all.iter()
                    .filter(|v| !v.is_nothing())
                    .map(|v| self.call_val(v, given.clone(), at))
                    .collect(),
            ),
            Val::Inst(inst) => match inst.class.find_method("__call__") {
                Some(func) => self.call_func(&func, given, Some(callee.clone()), at),
                None => {
                    self.outside(&given);
                    Val::opaque(at)
                }
            },
            Val::Sym(sym) => match &sym.kind {
                SymKind::Http(crate::langs::script::value::Http::Next) => self.handled(at),
                SymKind::Http(what) => self.http_call(what, "", given, at),
                SymKind::Member { of, name } => {
                    let (of, name) = (of.clone(), name.clone());
                    self.call_method(&of, &name, given, at)
                }
                _ => self.library_call(callee, given, at),
            },
            Val::Map(map) if map.get("%partial").is_some() => {
                let first = map.get("%partial").unwrap_or(Val::Nothing);
                let mut whole = Given {
                    args: map.get("%args").map(|a| a.items()).unwrap_or_default(),
                    named: map.get("%named").map(|n| n.entries()).unwrap_or_default(),
                };
                whole.args.extend(given.args);
                for (key, val) in given.named {
                    put(&mut whole.named, &key, val);
                }
                self.call_val(&first, whole, at)
            }
            // app.route("/dogs", "GET")(show)
            Val::Map(map) if map.get("%pending").is_some() && !self.following() => {
                let target = given.args.first().cloned().unwrap_or(Val::Nothing);
                match at {
                    Some(at) if !target.is_nothing() => self.settle_call(callee, &target, at),
                    _ => Val::opaque(at),
                }
            }
            Val::Map(map) if map.get("%partial").is_some() => {
                let of = map.get("%partial").unwrap_or(Val::Nothing);
                let mut args = callee.entry("%args").map(|a| a.items()).unwrap_or_default();
                args.extend(given.args);
                let mut named = callee
                    .entry("%named")
                    .map(|n| n.entries())
                    .unwrap_or_default();
                named.retain(|(k, _)| given.named.iter().all(|(g, _)| g != k));
                named.extend(given.named);
                self.call_val(&of, Given { args, named }, at)
            }
            // An answer is an ASGI application: await response(scope, receive, send)
            Val::Map(map) if map.get("%reply").is_some() && given.args.len() == 3 => {
                self.reply_value(callee, 200);
                Val::Null
            }
            _ => {
                self.outside(&given);
                Val::opaque(at)
            }
        }
    }

    /// Calling a class: an object, or something its base stands for.
    fn make(&self, class: &Rc<Class>, given: Given, at: Option<&Nd>) -> Val {
        if let Some(val) = self.made_of_class(class, &given, at) {
            return val;
        }
        self.instance(class, given, at)
    }

    /// Base.__init__(self, ...) for a base that has no code here.
    fn base_init(&self, owner: &Val, given: &Given, at: Option<&Nd>) -> bool {
        let Some(Val::Inst(inst)) = given.args.first() else {
            return false;
        };
        let known = |class: &Rc<Class>| {
            class.bases.iter().any(|b| match (b, owner) {
                (Val::Class(a), Val::Class(b)) => Rc::ptr_eq(a, b),
                (Val::Class(_), _) | (_, Val::Class(_)) => false,
                _ => b.words() == owner.words(),
            })
        };
        let from = match owner {
            Val::Class(class) => Some(Rc::clone(class)),
            _ => inst.class.line_up().into_iter().find(known),
        };
        let Some(class) = from else { return false };
        let rest = Given {
            args: given.args[1..].to_vec(),
            ..given.clone()
        };
        self.construct_base(inst, &class, rest, at);
        true
    }

    pub fn call_method(&self, owner: &Val, name: &str, given: Given, at: Option<&Nd>) -> Val {
        if self.too_deep(at) {
            return Val::opaque(at);
        }
        let bare = name == "__init__"
            && match owner {
                Val::Class(class) => class.find_method(name).is_none(),
                Val::Sym(_) => true,
                _ => false,
            };
        if bare && self.base_init(owner, &given, at) {
            return Val::Nothing;
        }
        if self.is_content_type(owner) {
            // mime, _, rest = req.content_type.partition(";")
            match name {
                "lower" | "strip" | "casefold" => return owner.clone(),
                "split" | "partition" => return Val::list(vec![owner.clone()]),
                "startswith" | "__eq__" => {
                    for other in &given.args {
                        self.asked_mime(owner, other);
                    }
                }
                _ => {}
            }
        }
        match owner {
            Val::Router(router) => self.router_call(router, name, given, at),
            Val::Inst(inst) => {
                if let Some(val) = owner.entry(name) {
                    return self.call_val(&val, given, at);
                }
                if let Some(func) = inst.class.find_method(name) {
                    if super::eval::is_property(&func) {
                        // self.view(x): what the property gives is called.
                        let made = self.call_func(&func, Given::default(), Some(owner.clone()), at);
                        return self.call_val(&made, given, at);
                    }
                    return self.call_func(&func, given, Some(owner.clone()), at);
                }
                if let Some(val) = inst.class.find_fixed(name) {
                    return self.call_val(&val, given, at);
                }
                if let Some(Val::Router(router)) = owner.entry("%router") {
                    return self.router_call(&router, name, given, at);
                }
                self.object_method(owner, &inst.class, name, given, at)
            }
            Val::Class(class) => {
                if let Some(func) = class.find_method(name) {
                    // Class.method(obj) hands self over by hand.
                    let bound = func
                        .decorators
                        .iter()
                        .any(|(d, _)| d.ext_name() == Some(("builtins", "classmethod".to_owned())));
                    let this = bound.then(|| owner.clone());
                    return self.call_func(&func, given, this, at);
                }
                if let Some(val) = class.find_fixed(name) {
                    return self.call_val(&val, given, at);
                }
                if name == "__subclasses__" {
                    let all = self.classes.borrow();
                    let is_base = |c: &&Rc<Class>| {
                        c.bases
                            .iter()
                            .any(|b| matches!(b, Val::Class(b) if Rc::ptr_eq(b, class)))
                    };
                    return Val::list(
                        all.iter()
                            .filter(is_base)
                            .map(|c| Val::Class(Rc::clone(c)))
                            .collect(),
                    );
                }
                self.class_method(class, name, given, at)
            }
            Val::Module(id) => match self.module_name(*id, name) {
                Some(val) => self.call_val(&val, given, at),
                None => {
                    self.outside(&given);
                    Val::opaque(at)
                }
            },
            Val::OneOf(all) => Val::one_of(
                all.iter()
                    .filter(|v| !v.is_nothing())
                    .map(|v| self.call_method(v, name, given.clone(), at))
                    .collect(),
            ),
            Val::Func(func) => match func.prop(name) {
                Some(val) => self.call_val(&val, given, at),
                None => self.function_method(func, name, given, at),
            },
            Val::Sym(sym) => {
                if let SymKind::Http(what) = &sym.kind {
                    return self.http_call(what, name, given, at);
                }
                if sym.ty.is_some() {
                    return self.typed_call(owner, name, given, at);
                }
                if let Some(done) = self.grow_app(owner, name, &given) {
                    return done;
                }
                let callee = self.get(owner, name, at);
                match &callee {
                    Val::Sym(_) => self.library_call(&callee, given, at),
                    other => self.call_val(other, given, at),
                }
            }
            _ => self.builtin_method(owner, name, given, at),
        }
    }

    /// Values were given to code that is not followed.
    pub fn outside(&self, given: &Given) {
        for arg in given.args.iter().chain(given.named.iter().map(|(_, v)| v)) {
            match arg {
                Val::Func(func) => {
                    let id = func.nd.id();
                    let first = self.called_back.borrow_mut().insert(id);
                    if !first && !self.following() || self.running.borrow().contains(&id) {
                        continue;
                    }
                    let func = Rc::clone(func);
                    self.maybe(|| {
                        self.call_func(&func, Given::default(), None, None);
                        Flow::Next
                    });
                }
                Val::Sym(sym) => {
                    if let SymKind::Http(what) = &sym.kind {
                        self.whole_part(what);
                    }
                }
                Val::Map(map) => {
                    let parts: Vec<_> = map
                        .items
                        .borrow()
                        .iter()
                        .filter_map(|(_, v)| v.as_http().cloned())
                        .collect();
                    for part in parts {
                        self.whole_part(&part);
                    }
                }
                _ => {}
            }
        }
    }

    // ----- Assignments -----

    pub fn assign(&self, target: &Nd, val: Val, scope: &Rc<Scope>) {
        match target.kind() {
            "identifier" => {
                let name = target.text();
                let outer = scope.vars.borrow().get("%outer").is_some_and(|o| {
                    o.items()
                        .iter()
                        .any(|n| n.as_str().as_deref() == Some(name))
                });
                if outer {
                    let parent = scope.parent.clone();
                    if let Some(parent) = parent {
                        if parent.assign(name, val.clone()) {
                            return;
                        }
                        self.module_at(scope.module).scope.declare(name, val);
                        return;
                    }
                }
                let entry = scope.get("%unsure").and_then(|u| u.as_int()).unwrap_or(0);
                if self.following() && i64::from(self.unsure.get()) > entry {
                    // Either the new value or the one from before.
                    let old = scope.vars.borrow().get(name).cloned();
                    if let Some(old) =
                        old.filter(|o| !matches!(o, Val::OneOf(all) if all.len() > 6))
                    {
                        scope.declare(name, Val::one_of(vec![old, val]));
                        return;
                    }
                }
                scope.declare(name, val);
            }
            "attribute" => {
                let Some(object) = target.field("object") else {
                    return;
                };
                let owner = self.eval(&object, scope);
                self.set(&owner, &target.field_text("attribute"), val);
            }
            "subscript" => {
                let (Some(object), Some(index)) =
                    (target.field("value"), target.field("subscript"))
                else {
                    return;
                };
                let owner = self.eval(&object, scope);
                let key = self.eval(&index, scope);
                self.set_item(&owner, &key, val);
            }
            "pattern_list" | "tuple_pattern" | "list_pattern" | "expression_list" | "tuple" => {
                for (i, inner) in target.kids().iter().enumerate() {
                    if inner.is("list_splat_pattern") {
                        if let Some(name) = inner.kids().first() {
                            self.assign(name, Val::opaque(None), scope);
                        }
                        continue;
                    }
                    let item = self.index(&val, i);
                    self.assign(inner, item, scope);
                }
            }
            "parenthesized_expression" => {
                if let Some(inner) = target.kids().first() {
                    self.assign(inner, val, scope);
                }
            }
            _ => {}
        }
    }

    pub fn set(&self, owner: &Val, name: &str, val: Val) {
        match owner {
            Val::Inst(inst) => put(&mut inst.props.borrow_mut(), name, val),
            Val::Map(map) => {
                if name == "FALLBACK_ERROR_FORMAT" {
                    self.shared
                        .borrow_mut()
                        .insert("setting:sanic:errors".to_owned(), val.clone());
                }
                map.set(name, val);
            }
            Val::Class(class) => put(&mut class.statics.borrow_mut(), name, val),
            Val::Func(func) => put(&mut func.props.borrow_mut(), name, val),
            Val::Router(router) => self.router_set(router, name, val),
            Val::Module(id) => self.module_at(*id).scope.declare(name, val),
            Val::Sym(sym) => {
                if let SymKind::Http(what) = &sym.kind {
                    self.http_set(what, name, val);
                } else if !self.following() {
                    let key = (owner.address(), name.to_owned());
                    self.set_on.borrow_mut().insert(key, (owner.clone(), val));
                }
            }
            _ => {}
        }
    }

    pub fn arguments(&self, nd: &Nd, scope: &Rc<Scope>) -> Given {
        let mut out = Given::default();
        if nd.is("generator_expression") {
            out.args.push(self.eval(nd, scope));
            return out;
        }
        for item in nd.kids() {
            match item.kind() {
                "keyword_argument" => {
                    let val = item
                        .field("value")
                        .map_or(Val::Nothing, |v| self.eval(&v, scope));
                    out.named.push((item.field_text("name"), val));
                }
                "list_splat" => {
                    if let Some(inner) = item.kids().first() {
                        let val = self.eval(inner, scope);
                        if let Some(items) = self.known_items(&val) {
                            out.args.extend(items);
                        }
                        if out.args.len() > MOST_ITEMS {
                            self.look(&item, TOO_LONG);
                            out.args.truncate(MOST_ITEMS);
                            break;
                        }
                    }
                }
                "dictionary_splat" => {
                    if let Some(inner) = item.kids().first() {
                        let val = self.eval(inner, scope);
                        if let Some(what) = val.as_http() {
                            self.whole_part(what);
                        }
                        out.named.extend(val.entries());
                    }
                }
                _ => out.args.push(self.eval(&item, scope)),
            }
        }
        out
    }

    /// An object of a class with values of the declared types.
    pub fn stand_in(&self, class: &Rc<Class>) -> Val {
        let key = format!("instance:{}", Val::Class(Rc::clone(class)).address());
        if let Some(known) = self.shared.borrow().get(&key).cloned() {
            return known;
        }
        let blank = Val::Inst(Rc::new(Inst {
            class: Rc::clone(class),
            props: RefCell::new(Vec::new()),
        }));
        // Taken before it is made, for classes that need each other.
        self.shared.borrow_mut().insert(key.clone(), blank.clone());
        let made = self.apart(|| match class.find_method("__init__") {
            Some(init) => {
                self.call_func(&init, Given::default(), Some(blank.clone()), None);
                blank.clone()
            }
            None => blank.clone(),
        });
        self.shared.borrow_mut().insert(key, made.clone());
        made
    }

    pub fn registered(&self, at: Option<&Nd>) {
        self.count.set(self.count.get() + 1);
        if let Some(nd) = at {
            self.mark_reached(nd.id());
        }
    }
}

fn splat_kind(nd: &Nd) -> Kind {
    match nd.kind() {
        "list_splat_pattern" => Kind::Star,
        "dictionary_splat_pattern" => Kind::DoubleStar,
        _ => Kind::Plain,
    }
}

/// Something of a library by its dotted name.
pub(super) fn library(name: &str) -> Val {
    let mut parts = name.trim_start_matches('.').split('.');
    let first = parts.next().unwrap_or("");
    let rest: Vec<&str> = parts.collect();
    // A name below a dot could not be found in the repository.
    if name.starts_with('.') {
        return Val::ext("%missing", &[name]);
    }
    let made = Val::ext(first, &rest);
    super::replies::constant(&made).unwrap_or(made)
}

/// Whether a block ends with an exception or leaves the program.
fn gives_up(body: &Nd) -> bool {
    body.kids().last().is_some_and(|last| {
        last.is("raise_statement")
            || matches!(
                last.text().split('(').next(),
                Some("sys.exit" | "exit" | "quit" | "os._exit")
            )
    })
}

/// The same function or class with one more decorator, outermost first.
pub(super) fn with_decorator(target: &Val, dec: &Val, line: u32) -> Val {
    match target {
        Val::Func(func) => {
            let mut decorators = vec![(dec.clone(), line)];
            decorators.extend(func.decorators.iter().cloned());
            Val::Func(Rc::new(Func {
                name: func.name.clone(),
                nd: func.nd.clone(),
                scope: Rc::clone(&func.scope),
                this: func.this.clone(),
                owner: func.owner.clone(),
                module: func.module,
                decorators,
                props: RefCell::new(func.props.borrow().clone()),
            }))
        }
        other => other.clone(),
    }
}

/// Whether calling a function gives another function: one written inside it, or
/// what another function around it gives. Such a function is a decorator itself.
fn gives_function(func: &Func, left: u8) -> bool {
    let Some(body) = func.nd.field("body").filter(|_| left > 0) else {
        return false;
    };
    let own = |nd: &Nd| {
        let mut near = nd.parent();
        while let Some(up) = near
            .as_ref()
            .filter(|n| !matches!(n.kind(), "function_definition" | "lambda"))
        {
            near = up.parent();
        }
        near.is_some_and(|n| n.id() == func.nd.id())
    };
    let inner: Vec<String> = body
        .all("function_definition")
        .iter()
        .filter(|d| own(d))
        .map(|d| d.field_text("name"))
        .collect();
    body.all("return_statement").iter().filter(|r| own(r)).any(|back| {
        let Some(what) = back.kids().into_iter().next() else {
            return false;
        };
        match what.kind() {
            "lambda" => true,
            "identifier" => inner.iter().any(|n| n == what.text()),
            "call" => what.field("function").is_some_and(|f| {
                f.is("identifier")
                    && matches!(func.scope.get(f.text()), Some(Val::Func(of)) if gives_function(&of, left - 1))
            }),
            _ => false,
        }
    })
}

/// Whether calling a function gives the values it yields, one after the other.
fn is_generator(func: &Func) -> bool {
    let managed = func.decorators.iter().any(|(dec, _)| {
        dec.origin()
            .is_some_and(|(_, name)| name.contains("contextmanager") || name.contains("fixture"))
    });
    !managed
        && func.nd.all("yield").iter().any(|nd| {
            let mut near = nd.parent();
            while let Some(up) = near
                .as_ref()
                .filter(|n| !matches!(n.kind(), "function_definition" | "lambda"))
            {
                near = up.parent();
            }
            near.is_some_and(|up| up.id() == func.nd.id())
        })
}

/// A method with the object it belongs to.
pub(super) fn bound(func: &Rc<Func>, this: &Val) -> Val {
    bind(func, this.clone())
}

/// A dictionary that is not completely known.
pub(super) fn open_map(items: Vec<(String, Val)>) -> Val {
    Val::Map(Rc::new(MapVal {
        items: RefCell::new(items),
        open: Cell::new(true),
        place: RefCell::new(None),
    }))
}
