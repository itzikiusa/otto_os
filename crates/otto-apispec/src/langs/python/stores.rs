//! Lists and dictionaries that are empty in the code and get their content while
//! the application runs: a declared type or a first look at every handler tells
//! what they hold.

use std::rc::Rc;

use serde_json::{json, Value};

use super::interp::Py;
use super::ops::rules_of;
use super::types::generic_of;
use crate::langs::script::graph::{flatten, Router};
use crate::langs::script::value::{Scope, Val};
use crate::model::{is_unknown_schema, object_schema};

/// Applications with more routes than this are looked at once only.
const MOST_ROUTES: usize = 1_500;

/// What was in a container before an operation changed it.
enum Content {
    List(Vec<Val>),
    Map(Vec<(String, Val)>, bool),
}

struct Touched {
    val: Val,
    before: Content,
    /// Schemas of what was put in, with the key when it is a fixed name.
    added: Vec<(Option<String>, Value)>,
}

#[derive(Default)]
pub(super) struct Stores {
    /// Containers with the schema of what is in them later. The value is kept
    /// so that its address stays its own.
    typed: Vec<(Val, Value)>,
    touched: Vec<Touched>,
    /// The first look is going on.
    learning: bool,
}

fn is_empty(val: &Val) -> bool {
    match val {
        Val::List(items) => items.borrow().is_empty(),
        Val::Map(map) => map.items.borrow().is_empty() && !map.open.get(),
        _ => false,
    }
}

/// Whether a schema says more than "a list" or "an object".
fn says_more(schema: &Value) -> bool {
    let inner = schema.get("items").or_else(|| schema.get("additionalProperties"));
    inner.is_some_and(|i| {
        i.get("$ref").is_some() || i.get("properties").is_some() || i.get("items").is_some()
            || i.get("anyOf").is_some()
            || i.get("type").and_then(Value::as_str).is_some_and(|t| !matches!(t, "object" | "array"))
    })
}

/// Whether nothing else refers to a container.
fn is_lone(val: &Val) -> bool {
    match val {
        Val::List(items) => Rc::strong_count(items) == 1,
        Val::Map(map) => Rc::strong_count(map) == 1,
        _ => true,
    }
}

fn is_number(key: &str) -> bool {
    !key.is_empty() && key.bytes().all(|b| b.is_ascii_digit())
}

fn one_of(mut schemas: Vec<Value>) -> Value {
    let mut out: Vec<Value> = Vec::new();
    for schema in schemas.drain(..) {
        if !is_unknown_schema(&schema) && !out.contains(&schema) {
            out.push(schema);
        }
    }
    match out.len() {
        0 => crate::model::unknown_schema(),
        1 => out.remove(0),
        _ => json!({ "anyOf": out }),
    }
}

impl Py {
    /// items: dict[int, Item] = {}
    pub fn declare_store(&self, val: &Val, ty: &Val, scope: &Rc<Scope>) {
        if self.following() || !is_empty(val) || generic_of(ty).is_none() {
            return;
        }
        let schema = self.type_schema(ty, scope);
        if says_more(&schema) {
            self.stores.borrow_mut().typed.push((val.clone(), schema));
        }
    }

    /// The value itself, or what is known of an empty container.
    pub fn stored(&self, val: Val) -> Val {
        if !self.following() || !is_empty(&val) {
            return val;
        }
        let known = {
            let stores = self.stores.borrow();
            if stores.learning && stores.touched.iter().any(|t| t.val.address() == val.address()) {
                None
            } else {
                stores
                    .typed
                    .iter()
                    .find(|(v, _)| v.address() == val.address())
                    .map(|(_, schema)| schema.clone())
            }
        };
        known.map_or(val, Val::shaped)
    }

    /// Called before code of a handler changes a container.
    pub fn touch(&self, val: &Val, key: Option<&str>, item: Option<&Val>) {
        if !self.following() {
            return;
        }
        let learning = self.stores.borrow().learning;
        let added = item
            .filter(|_| learning)
            .map(|item| (key.filter(|k| !is_number(k)).map(str::to_owned), self.schema_of(item)));
        let mut stores = self.stores.borrow_mut();
        let at = match stores.touched.iter().position(|t| t.val.address() == val.address()) {
            Some(at) => at,
            None => {
                let before = match val {
                    Val::List(items) => Content::List(items.borrow().clone()),
                    Val::Map(map) => Content::Map(map.items.borrow().clone(), map.open.get()),
                    _ => return,
                };
                stores.touched.push(Touched {
                    val: val.clone(),
                    before,
                    added: Vec::new(),
                });
                stores.touched.len() - 1
            }
        };
        stores.touched[at].added.extend(added);
    }

    /// Give every container back what it had before the operation, so that no
    /// operation depends on those described before it.
    pub fn settle_stores(&self) {
        let mut stores = self.stores.borrow_mut();
        let touched = std::mem::take(&mut stores.touched);
        for one in touched {
            let empty = match &one.before {
                Content::List(items) => items.is_empty(),
                Content::Map(items, open) => items.is_empty() && !open,
            };
            match (&one.val, one.before) {
                (Val::List(items), Content::List(before)) => *items.borrow_mut() = before,
                (Val::Map(map), Content::Map(before, open)) => {
                    *map.items.borrow_mut() = before;
                    map.open.set(open);
                }
                _ => {}
            }
            // Nothing else holds what was made for this operation only.
            if !stores.learning || !empty || one.added.is_empty() || is_lone(&one.val) {
                continue;
            }
            let list = matches!(one.val, Val::List(_));
            let named = !list && one.added.iter().all(|(key, _)| key.is_some());
            let schema = if named {
                let fields = one.added.into_iter().map(|(k, s)| (k.unwrap_or_default(), s)).collect();
                object_schema(fields, Vec::new())
            } else {
                let inner = one_of(one.added.into_iter().map(|(_, s)| s).collect());
                if is_unknown_schema(&inner) {
                    continue;
                }
                if list {
                    json!({"type": "array", "items": inner})
                } else {
                    json!({"type": "object", "additionalProperties": inner})
                }
            };
            match stores.typed.iter().position(|(v, _)| v.address() == one.val.address()) {
                Some(at) => merge(&mut stores.typed[at].1, schema),
                None => stores.typed.push((one.val, schema)),
            }
        }
    }

    /// Follow every handler once only to see what it puts where.
    pub fn learn_stores(&self, roots: &[Rc<Router>]) {
        let flats: Vec<_> = roots.iter().flat_map(|r| flatten(r, &rules_of(r.framework))).collect();
        if flats.len() > MOST_ROUTES {
            return;
        }
        let needs = self.needs.borrow().len();
        let notes = self.notes.borrow().clone();
        let defaults = self.defaults.borrow().clone();
        self.stores.borrow_mut().learning = true;
        for flat in &flats {
            self.describe(flat);
        }
        self.stores.borrow_mut().learning = false;
        // All of this is said again when the operations are described.
        self.needs.borrow_mut().truncate(needs);
        *self.notes.borrow_mut() = notes;
        *self.defaults.borrow_mut() = defaults;
    }
}

/// Another handler puts something else in the same container.
fn merge(known: &mut Value, more: Value) {
    for key in ["items", "additionalProperties"] {
        if let (Some(a), Some(b)) = (known.get(key).cloned(), more.get(key)) {
            if a != *b {
                let mut all = match a.get("anyOf").and_then(Value::as_array) {
                    Some(list) => list.clone(),
                    None => vec![a],
                };
                all.push(b.clone());
                known[key] = one_of(all);
            }
        }
    }
    if let (Some(known), Some(more)) = (
        known.get_mut("properties").and_then(Value::as_object_mut),
        more.get("properties").and_then(Value::as_object),
    ) {
        for (name, schema) in more {
            known.entry(name.clone()).or_insert_with(|| schema.clone());
        }
    }
}
