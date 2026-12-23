//! Moving parts of one document into another, with the components they use.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{json, Value};

use super::refs::{deref, resolve};

/// References of one source document that were already brought over.
#[derive(Default)]
pub(crate) struct Names(BTreeMap<String, String>);

/// Every `$ref` below a node.
fn references(node: &Value, out: &mut Vec<String>) {
    match node {
        Value::Object(map) => {
            if let Some(Value::String(reference)) = map.get("$ref") {
                out.push(reference.clone());
            }
            for value in map.values() {
                references(value, out);
            }
        }
        Value::Array(items) => {
            for item in items {
                references(item, out);
            }
        }
        _ => {}
    }
}

/// `#/components/<section>/<name>`
fn component(reference: &str) -> Option<(&str, &str)> {
    let (section, name) = reference.strip_prefix("#/components/")?.split_once('/')?;
    (!name.contains('/')).then_some((section, name))
}

/// Copy `node` out of `from` for use in `into`. Components it refers to are
/// copied too, under another name when that one is taken by something else.
pub(crate) fn import(from: &Value, node: &Value, into: &mut Value, names: &mut Names) -> Value {
    let mut queue = Vec::new();
    references(node, &mut queue);
    let mut added: Vec<(String, String)> = Vec::new();
    while let Some(reference) = queue.pop() {
        if names.0.contains_key(&reference) {
            continue;
        }
        let (Some((section, name)), Some(target)) =
            (component(&reference), resolve(from, &reference))
        else {
            continue;
        };
        let taken = |name: &str| into["components"][section].get(name).cloned();
        let mut chosen = name.to_owned();
        let mut n = 2;
        let known = loop {
            match taken(&chosen) {
                None => break false,
                Some(existing) if existing == *target => break true,
                Some(_) => {
                    chosen = format!("{name}_{n}");
                    n += 1;
                }
            }
        };
        names.0.insert(
            reference.clone(),
            format!("#/components/{section}/{chosen}"),
        );
        if !known {
            place(into, section, &chosen, target.clone());
            added.push((section.to_owned(), chosen));
            references(target, &mut queue);
        }
    }
    for (section, name) in added {
        let mut value = into["components"][section.as_str()][name.as_str()].take();
        rewrite(from, &mut value, names);
        place(into, &section, &name, value);
    }
    let mut out = node.clone();
    rewrite(from, &mut out, names);
    out
}

/// Put a component in place, creating the maps on the way.
fn place(spec: &mut Value, section: &str, name: &str, value: Value) {
    for path in [vec!["components"], vec!["components", section]] {
        let mut at = &mut *spec;
        for key in &path {
            at = &mut at[*key];
        }
        if !at.is_object() {
            *at = json!({});
        }
    }
    spec["components"][section][name] = value;
}

fn rewrite(from: &Value, node: &mut Value, names: &Names) {
    let reference = node
        .get("$ref")
        .and_then(Value::as_str)
        .map(str::to_owned);
    if let Some(reference) = reference {
        if let Some(new) = names.0.get(&reference) {
            node["$ref"] = json!(new);
        } else if resolve(from, &reference).is_some() {
            // Not a component, for example a schema inside another operation.
            *node = deref(from, node);
        }
        return;
    }
    match node {
        Value::Object(map) => map.values_mut().for_each(|v| rewrite(from, v, names)),
        Value::Array(items) => items.iter_mut().for_each(|v| rewrite(from, v, names)),
        _ => {}
    }
}

/// Drop schemas nothing refers to.
pub(crate) fn prune(spec: &mut Value) {
    let mut queue = Vec::new();
    references(&spec["paths"], &mut queue);
    if let Some(components) = spec.get("components").and_then(Value::as_object) {
        for (section, value) in components {
            if section != "schemas" {
                references(value, &mut queue);
            }
        }
    }
    let mut used: BTreeSet<String> = BTreeSet::new();
    while let Some(reference) = queue.pop() {
        if used.insert(reference.clone()) {
            if let Some(target) = resolve(spec, &reference) {
                references(target, &mut queue);
            }
        }
    }
    if let Some(schemas) = spec
        .get_mut("components")
        .and_then(|c| c.get_mut("schemas"))
        .and_then(Value::as_object_mut)
    {
        let all: Vec<String> = schemas.keys().cloned().collect();
        for name in all {
            if !used.contains(&format!("#/components/schemas/{name}")) {
                schemas.remove(&name);
            }
        }
    }
}
