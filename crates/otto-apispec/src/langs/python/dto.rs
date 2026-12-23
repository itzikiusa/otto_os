//! What the transfer objects of Litestar leave of a model.

use std::collections::HashMap;
use std::rc::Rc;

use serde_json::{json, Map, Value};

use super::interp::{Given, Py};
use super::params::unwrapped;
use super::types::{called, generic_of, named};
use crate::langs::script::value::{Class, Val};
use crate::model::{any_of, unknown_schema};

/// Marks of fields, by the reference to their class.
type Marks = HashMap<String, Vec<(String, String)>>;

/// The settings that hold for a model and all that is in it.
struct Shape {
    strategy: Option<Val>,
    partial: bool,
    deepest: usize,
    /// The body of a request, not an answer.
    data: bool,
    marks: Marks,
}

/// The settings that name fields. Those of an inner model start with its name.
#[derive(Clone, Default)]
struct Names {
    only: Vec<String>,
    without: Vec<String>,
    renamed: Vec<(String, String)>,
}

impl Names {
    fn below(&self, name: &str) -> Names {
        let cut = |t: &String| {
            t.split_once('.')
                .filter(|(a, _)| *a == name)
                .map(|(_, b)| b.to_owned())
        };
        Names {
            only: self.only.iter().filter_map(cut).collect(),
            without: self.without.iter().filter_map(cut).collect(),
            renamed: self
                .renamed
                .iter()
                .filter_map(|(k, v)| Some((cut(k)?, v.clone())))
                .collect(),
        }
    }

    fn keeps(&self, name: &str) -> bool {
        let front = format!("{name}.");
        !self.without.iter().any(|w| w == name)
            && (self.only.is_empty()
                || self.only.iter().any(|o| o == name || o.starts_with(&front)))
    }
}

/// The names msgspec makes of names with underscores.
fn by_strategy(name: &str, how: &str) -> Option<String> {
    let words = |first_too: bool| -> String {
        let lead = name.len() - name.trim_start_matches('_').len();
        let mut out = name[..lead].to_owned();
        for (i, word) in name[lead..].split('_').enumerate() {
            let mut chars = word.chars();
            match chars.next() {
                Some(c) if i > 0 || first_too => {
                    out.extend(c.to_uppercase());
                    out.push_str(chars.as_str());
                }
                Some(_) => out.push_str(word),
                None => {}
            }
        }
        out
    };
    Some(match how {
        "lower" => name.to_lowercase(),
        "upper" => name.to_uppercase(),
        "camel" => words(false),
        "pascal" => words(true),
        "kebab" => name.trim_matches('_').replace('_', "-"),
        _ => return None,
    })
}

/// The model of DataclassDTO[Model] and the config written beside it.
fn model_of(dto: &Val) -> Option<(Val, Option<Val>)> {
    let made = |of: &Val| {
        let (_, args) = generic_of(of)?;
        let (model, marks) = unwrapped(args.first()?);
        let config = marks
            .into_iter()
            .find(|m| called(m).is_some_and(|(_, w)| w.ends_with("Config")));
        Some((model, config))
    };
    match dto {
        Val::Class(class) => {
            let own = class.find_fixed("config");
            let base = class
                .line_up()
                .iter()
                .find_map(|c| c.bases.iter().find_map(&made));
            let (model, config) = base?;
            Some((model, own.or(config)))
        }
        other => made(other),
    }
}

impl Py {
    pub fn dto_schema(&self, schema: &Value, dto: &Val, data: bool) -> Value {
        let Some((model, config)) = model_of(dto) else {
            return unknown_schema();
        };
        let set = |key: &str| {
            config
                .as_ref()
                .and_then(|c| named(c, key))
                .filter(|v| !v.is_nothing())
        };
        let texts = |key: &str| -> Option<Vec<String>> {
            let Some(val) = set(key) else {
                return Some(Vec::new());
            };
            val.items().iter().map(Val::as_str).collect()
        };
        let renamed: Option<Vec<(String, String)>> = match set("rename_fields") {
            Some(val @ Val::Map(_)) => val
                .entries()
                .into_iter()
                .map(|(k, v)| Some((k, v.as_str()?)))
                .collect(),
            Some(_) => None,
            None => Some(Vec::new()),
        };
        // Names that are not known could be left out or changed.
        let (Some(only), Some(without), Some(renamed)) =
            (texts("include"), texts("exclude"), renamed)
        else {
            return unknown_schema();
        };
        let scope = Rc::clone(&self.module_at(0).scope);
        let mut marks = Marks::new();
        self.dto_marks(&model, &mut marks, 0);
        let shape = Shape {
            strategy: set("rename_strategy"),
            partial: set("partial").and_then(|p| p.as_bool()) == Some(true),
            deepest: set("max_nested_depth")
                .and_then(|d| d.as_int())
                .and_then(|d| usize::try_from(d).ok())
                .unwrap_or(1),
            data,
            marks,
        };
        let whole = self.type_schema(&model, &scope);
        let names = Names {
            only,
            without,
            renamed,
        };
        let Some(cut) = self.dto_object(&whole, &shape, &names, 0) else {
            return unknown_schema();
        };
        if cut == self.settled(&whole) {
            return schema.clone();
        }
        self.put_in(schema, &whole, &cut, 0)
    }

    /// The same schema with the model replaced wherever it stands.
    fn put_in(&self, schema: &Value, model: &Value, cut: &Value, depth: usize) -> Value {
        if schema == model {
            return cut.clone();
        }
        if depth > 6 {
            return schema.clone();
        }
        match schema {
            Value::Object(map) if map.contains_key("$ref") => {
                // A page of the model has its own schema.
                let whole = self.settled(schema);
                let next = self.put_in(&whole, model, cut, depth + 1);
                if next == whole {
                    schema.clone()
                } else {
                    next
                }
            }
            Value::Object(map) => Value::Object(
                map.iter()
                    .map(|(k, v)| (k.clone(), self.put_in(v, model, cut, depth + 1)))
                    .collect(),
            ),
            Value::Array(list) => Value::Array(
                list.iter()
                    .map(|v| self.put_in(v, model, cut, depth + 1))
                    .collect(),
            ),
            other => other.clone(),
        }
    }

    /// The fields of a model that are left; none when it is nested too deep.
    fn dto_object(
        &self,
        schema: &Value,
        shape: &Shape,
        names: &Names,
        depth: usize,
    ) -> Option<Value> {
        if depth > shape.deepest {
            return None;
        }
        let whole = self.settled(schema);
        let Some(props) = whole.get("properties").and_then(Value::as_object) else {
            return Some(schema.clone());
        };
        let marks = schema
            .get("$ref")
            .and_then(Value::as_str)
            .and_then(|r| shape.marks.get(r));
        let needed = |name: &str| {
            whole
                .get("required")
                .and_then(Value::as_array)
                .is_some_and(|l| l.iter().any(|n| n == name))
        };
        let mut out = Map::new();
        let mut required = Vec::new();
        for (name, field) in props {
            let mark = marks
                .and_then(|m| m.iter().find(|(n, _)| n == name))
                .map(|(_, m)| m.as_str());
            let hidden = match mark {
                Some("private") => true,
                Some("read-only") => shape.data,
                Some("write-only") => !shape.data,
                _ => false,
            };
            if hidden || !names.keeps(name) {
                continue;
            }
            let Some(field) = self.dto_part(field, shape, &names.below(name), depth) else {
                continue;
            };
            let label = names
                .renamed
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
                .or_else(|| Some(self.dto_name(name, shape.strategy.as_ref()?)))
                .unwrap_or_else(|| name.clone());
            if needed(name) && !shape.partial {
                required.push(json!(label));
            }
            out.insert(label, field);
        }
        let mut done = whole.clone();
        done["properties"] = Value::Object(out);
        if let Some(map) = done.as_object_mut() {
            map.shift_remove("required");
            if !required.is_empty() {
                map.insert("required".to_owned(), Value::Array(required));
            }
        }
        Some(done)
    }

    fn dto_name(&self, name: &str, how: &Val) -> String {
        let made = match how.as_str() {
            Some(word) => by_strategy(name, &word),
            None if how.is_callable() => {
                let given = Given {
                    args: vec![Val::str(name)],
                    ..Given::default()
                };
                self.call_val(how, given, None).as_str()
            }
            None => None,
        };
        made.unwrap_or_else(|| {
            self.note(|r| {
                r.remark("The names of the fields are changed by code that could not be followed.")
            });
            name.to_owned()
        })
    }

    /// The type of a field. The items of a list are called 0, the values of a
    /// table 1, and the choices of a union by their number.
    fn dto_part(
        &self,
        schema: &Value,
        shape: &Shape,
        names: &Names,
        depth: usize,
    ) -> Option<Value> {
        if let Some(items) = schema.get("items") {
            let mut out = schema.clone();
            out["items"] = self.dto_part(items, shape, &names.below("0"), depth)?;
            return Some(out);
        }
        if let Some(inner) = schema.get("additionalProperties").filter(|v| v.is_object()) {
            let mut out = schema.clone();
            out["additionalProperties"] = self.dto_part(inner, shape, &names.below("1"), depth)?;
            return Some(out);
        }
        if let Some(choices) = schema.get("anyOf").and_then(Value::as_array) {
            let mut done = Vec::new();
            for (i, one) in choices.iter().enumerate() {
                done.push(self.dto_part(one, shape, &names.below(&i.to_string()), depth)?);
            }
            return Some(if done == *choices {
                schema.clone()
            } else {
                any_of(done)
            });
        }
        let whole = self.settled(schema);
        if whole.get("properties").is_none() {
            return Some(schema.clone());
        }
        let done = self.dto_object(schema, shape, names, depth + 1)?;
        Some(if done == whole { schema.clone() } else { done })
    }

    /// Fields with dto_field("private") and the like, in all classes a model
    /// uses.
    fn dto_marks(&self, ty: &Val, out: &mut Marks, depth: usize) {
        if depth > 8 {
            return;
        }
        if let Val::Class(class) = ty {
            let scope = Rc::clone(&self.module_at(0).scope);
            let of = self.type_schema(ty, &scope);
            let Some(key) = of.get("$ref").and_then(Value::as_str).map(str::to_owned) else {
                return;
            };
            if out.contains_key(&key) {
                return;
            }
            out.insert(key.clone(), Vec::new());
            let mut found = Vec::new();
            for (name, ty, default) in self.typed_fields(class) {
                if let Some(mark) = mark_in(&ty, 0).or_else(|| mark_in(default.as_ref()?, 0)) {
                    found.push((name, mark));
                }
                self.dto_marks(&ty, out, depth + 1);
            }
            out.insert(key, found);
        } else if let Some((_, args, _)) = ty.as_call() {
            for one in args {
                self.dto_marks(one, out, depth + 1);
            }
        }
    }

    /// Names, types and values of the fields as they are written.
    fn typed_fields(&self, class: &Rc<Class>) -> Vec<(String, Val, Option<Val>)> {
        let mut out = Vec::new();
        for owner in class.line_up() {
            let scope = self.class_scope(&owner);
            for (name, ty, default, _) in self.annotated(&owner) {
                let ty = match self.eval(&ty, &scope) {
                    Val::Str(text) => self.eval_text(&text, &scope),
                    other => other,
                };
                out.push((name, ty, default.map(|d| self.eval(&d, &scope))));
            }
            for (name, val) in owner.statics.borrow().iter() {
                if val.as_call().is_some() && !out.iter().any(|(n, _, _)| n == name) {
                    out.push((name.clone(), Val::Nothing, Some(val.clone())));
                }
            }
        }
        out
    }
}

/// The word in a dto_field(...) somewhere in a type or a value.
fn mark_in(val: &Val, depth: usize) -> Option<String> {
    let (_, args, given) = val.as_call().filter(|_| depth < 6)?;
    if called(val).is_some_and(|(_, word)| word == "dto_field") {
        let word = args.first().cloned().or_else(|| named(val, "mark"))?;
        return Some(
            word.as_str()
                .unwrap_or_else(|| word.words())
                .to_lowercase()
                .replace('_', "-"),
        );
    }
    args.iter()
        .chain(given.iter().map(|(_, v)| v))
        .find_map(|v| mark_in(v, depth + 1))
}

#[cfg(test)]
mod tests {
    use super::by_strategy;

    #[test]
    fn names_by_strategy() {
        let name = |how: &str| by_strategy("first_house_no", how);
        assert_eq!(name("camel").as_deref(), Some("firstHouseNo"));
        assert_eq!(name("pascal").as_deref(), Some("FirstHouseNo"));
        assert_eq!(name("kebab").as_deref(), Some("first-house-no"));
        assert_eq!(name("upper").as_deref(), Some("FIRST_HOUSE_NO"));
        assert_eq!(name("other"), None);
    }
}
