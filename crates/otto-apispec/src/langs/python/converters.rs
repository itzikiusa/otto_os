//! Types a repository adds to the path syntax of its framework: converters on
//! Flask's url_map, Django's register_converter, Falcon's router options,
//! Starlette's convertors, Sanic's patterns and Bottle's filters.

use std::rc::Rc;

use serde_json::{json, Value};

use super::interp::{Given, Py};
use super::paths::{own_types, regex_schema, Dialect, Form};
use crate::langs::script::record::string_schema;
use crate::langs::script::value::{Class, Val};

impl Py {
    /// Remember a type under the word that stands in paths.
    pub fn keep_converter(&self, family: &str, word: &str, val: Val) {
        self.shared
            .borrow_mut()
            .insert(format!("converter:{family}:{word}"), val);
    }

    /// Give the parameters of a path the types the repository made for them.
    /// The remarks say which could not be read.
    pub fn own_converters(
        &self,
        family: &str,
        dialect: Dialect,
        raw: &str,
        forms: &mut [Form],
    ) -> Vec<String> {
        let mut remarks = Vec::new();
        for own in own_types(dialect, raw) {
            let found = self.converter_named(family, &own.word);
            let schema = match &found {
                Some(val) => self.converter_schema(val, &own.setting),
                // The setting of these is the pattern itself, whoever made them;
                // Sanic takes a pattern in the same place.
                None if matches!(own.word.as_str(), "regex" | "re") && !own.setting.is_empty()
                    || dialect == Dialect::Sanic =>
                {
                    continue;
                }
                None => None,
            };
            if schema.is_none() {
                remarks.push(format!(
                    "The type {} of {} could not be read, so it is described as text.",
                    own.word, own.param
                ));
            }
            let schema = schema.unwrap_or_else(string_schema);
            let turned = found.as_ref().and_then(|f| self.turned_by(f));
            for form in forms.iter_mut() {
                if let Some(turned) = turned.as_ref().filter(|t| **t != schema) {
                    form.turned.push((own.param.clone(), turned.clone()));
                }
                form.types.retain(|(name, _)| *name != own.param);
                form.types.push((own.param.clone(), schema.clone()));
            }
        }
        remarks
    }

    fn converter_named(&self, family: &str, word: &str) -> Option<Val> {
        let kept = self
            .shared
            .borrow()
            .get(&format!("converter:{family}:{word}"))
            .cloned();
        if kept.is_some() {
            return kept;
        }
        let holder = match family {
            "flask" => "url_map",
            "falcon" => "router_options",
            _ => return None,
        };
        let routers = self.routers.borrow().clone();
        routers
            .iter()
            .filter_map(|r| r.prop(holder)?.entry("converters")?.entry(word))
            .next_back()
    }

    /// What a converter of the repository makes of the text.
    fn turned_by(&self, val: &Val) -> Option<Value> {
        let class = match val {
            Val::Class(class) => Rc::clone(class),
            Val::Inst(inst) => Rc::clone(&inst.class),
            // A filter of Bottle: pattern, what is made of the text, and back.
            Val::Func(_) => {
                let text = || Given::of(vec![Val::shaped(string_schema())]);
                let parts = self
                    .apart(|| self.call_val(val, Given::of(vec![Val::Null]), None))
                    .items();
                let to_python = parts.get(1).filter(|p| p.is_callable())?;
                let mut schema = json!({});
                self.sub_record(|| {
                    schema = self.schema_of(&self.call_val(to_python, text(), None))
                });
                return schema.get("type").is_some().then_some(schema);
            }
            _ => return None,
        };
        let func = ["to_python", "convert"]
            .iter()
            .find_map(|name| class.find_method(name))?;
        let text = Given::of(vec![Val::shaped(string_schema())]);
        let made = self.apart(|| self.call_func(&func, text, Some(self.stand_in(&class)), None));
        let schema = self.schema_of(&made);
        schema.get("type").is_some().then_some(schema)
    }

    /// What a converter lets through. None when that is not in the code.
    fn converter_schema(&self, val: &Val, setting: &str) -> Option<Value> {
        match val {
            Val::Class(class) => converter_class(class, setting),
            Val::Inst(inst) => converter_class(&inst.class, setting),
            // Sanic: a pattern and what it is turned into.
            Val::Map(_) => {
                let pattern = val.entry("pattern").and_then(|p| p.as_str());
                let schema = pattern.map(|p| regex_schema(&p).unwrap_or_else(string_schema));
                let cast = val.entry("cast").map(|c| c.words()).unwrap_or_default();
                match (schema, made_type(&cast)) {
                    (Some(schema), Some(kind)) => Some(with_type(schema, &kind)),
                    (None, kind) => kind,
                    (schema, None) => schema,
                }
            }
            // Bottle: a function that gives the pattern first.
            Val::Func(_) => {
                let given = Given::of(vec![Val::str(setting)]);
                let made = self.apart(|| self.call_val(val, given, None));
                let pattern = made.items().first()?.as_str()?;
                Some(regex_schema(&pattern).unwrap_or_else(string_schema))
            }
            other => {
                let (_, name) = other.ext_name()?;
                library_rule(name.rsplit('.').next().unwrap_or(&name), setting)
            }
        }
    }
}

fn converter_class(class: &Rc<Class>, setting: &str) -> Option<Value> {
    let turned = ["to_python", "convert"]
        .iter()
        .find_map(|name| class.find_method(name))
        .and_then(|func| {
            let stated = func.nd.field_text("return_type");
            made_type(&stated).or_else(|| {
                let code = func.nd.text();
                ["int", "float", "UUID", "Decimal"]
                    .iter()
                    .find(|word| {
                        code.contains(&format!("return {word}("))
                            || code.contains(&format!("return uuid.{word}("))
                            || code.contains(&format!("return decimal.{word}("))
                    })
                    .and_then(|word| made_type(word))
            })
        });
    let pattern = class
        .find_fixed("regex")
        .and_then(|r| r.as_str())
        .or_else(|| {
            // self.regex = items[0]
            let init = class.find_method("__init__")?;
            init.nd
                .text()
                .contains("self.regex")
                .then(|| quoted(setting))?
        });
    let base = class
        .outside_bases()
        .iter()
        .find_map(|(_, name)| library_rule(name.rsplit('.').next().unwrap_or(name), setting));
    let schema = match pattern {
        Some(pattern) => regex_schema(&pattern).unwrap_or_else(string_schema),
        None => match (&turned, base) {
            (Some(kind), None) => return Some(kind.clone()),
            (_, Some(base)) => base,
            (None, None) => return None,
        },
    };
    Some(match turned {
        Some(kind) => with_type(schema, &kind),
        None => schema,
    })
}

/// A pattern keeps its place next to the type its text is turned into.
fn with_type(schema: Value, kind: &Value) -> Value {
    if schema.get("type") != Some(&json!("string")) || schema.get("enum").is_some() {
        return schema;
    }
    let mut out = kind.clone();
    if let Some(pattern) = schema.get("pattern") {
        out["pattern"] = pattern.clone();
    }
    out
}

fn made_type(word: &str) -> Option<Value> {
    let word = word.rsplit(['.', ' ']).next().unwrap_or(word);
    Some(match word {
        "int" => json!({"type": "integer"}),
        "float" | "Decimal" => json!({"type": "number"}),
        "UUID" => json!({"type": "string", "format": "uuid"}),
        "date" => json!({"type": "string", "format": "date"}),
        "datetime" => json!({"type": "string", "format": "date-time"}),
        "str" => string_schema(),
        _ => return None,
    })
}

/// The converters the frameworks bring along, as a base of another one.
fn library_rule(name: &str, setting: &str) -> Option<Value> {
    Some(match name {
        "IntegerConverter" | "IntConverter" | "IntegerConvertor" => json!({"type": "integer"}),
        "FloatConverter" | "NumberConverter" | "FloatConvertor" => json!({"type": "number"}),
        "UUIDConverter" | "UUIDConvertor" => json!({"type": "string", "format": "uuid"}),
        "DateTimeConverter" => json!({"type": "string", "format": "date-time"}),
        "SlugConverter" => json!({"type": "string", "pattern": "^[-a-zA-Z0-9_]+$"}),
        "UnicodeConverter" | "StringConverter" | "StringConvertor" | "PathConverter"
        | "PathConvertor" => string_schema(),
        "AnyConverter" => {
            let words: Vec<&str> = setting
                .split(',')
                .map(|w| w.trim().trim_matches(['"', '\'']))
                .filter(|w| !w.is_empty())
                .collect();
            if words.is_empty() {
                string_schema()
            } else {
                json!({"type": "string", "enum": words})
            }
        }
        _ => return None,
    })
}

/// The first text in quotes among the settings of a converter.
fn quoted(setting: &str) -> Option<String> {
    let start = setting.find(['"', '\''])?;
    let mark = setting[start..].chars().next()?;
    let rest = &setting[start + 1..];
    Some(rest[..rest.find(mark)?].replace("\\\\", "\\"))
}
