//! Colander schemas: classes of nodes, and nodes put together by hand.

use std::rc::Rc;

use serde_json::{json, Value};

use super::interp::Py;
use super::types::{called, last, literal, named, with_text, FieldOf};
use crate::langs::script::record::{nullable, string_schema};
use crate::langs::script::value::{Class, Val};
use crate::model::{any_of, is_unknown_schema, object_schema, unknown_schema};

/// Classes of nodes that a repository builds its own on.
pub(super) fn is_node_class(name: &str) -> bool {
    matches!(
        last(name),
        "SchemaNode"
            | "Schema"
            | "MappingSchema"
            | "SequenceSchema"
            | "TupleSchema"
            | "RequestSchema"
    )
}

/// Gives a setting of a node by its name.
type Setting<'a> = Box<dyn Fn(&str) -> Option<Val> + 'a>;

impl Py {
    /// A node and whether it has to be sent. None for anything else.
    pub fn colander_node(&self, val: &Val) -> Option<(Value, bool)> {
        let (schema, setting): (Value, Setting<'_>) = match val {
            Val::Inst(inst) => {
                let class = Rc::clone(&inst.class);
                let schema = self.class_schema(&class);
                (
                    schema,
                    Box::new(move |key| val.entry(key).or_else(|| class.find_fixed(key))),
                )
            }
            // @colander.instantiate() leaves the object behind.
            Val::Class(class) => {
                let class = Rc::clone(class);
                let made = class.decorators.iter().find_map(|(d, _)| {
                    called(d)
                        .filter(|(p, n)| p == "colander" && n == "instantiate")
                        .map(|_| d.clone())
                })?;
                let schema = self.class_schema(&class);
                (
                    schema,
                    Box::new(move |key| named(&made, key).or_else(|| class.find_fixed(key))),
                )
            }
            _ => {
                let (pkg, word) = called(val)?;
                if pkg != "colander" {
                    return None;
                }
                let (_, args, _) = val.as_call()?;
                let schema = match word.as_str() {
                    "SchemaNode" => {
                        let typ = named(val, "typ").or_else(|| args.first().cloned());
                        self.colander_type(typ.as_ref(), args.get(1..).unwrap_or_default())
                    }
                    "Schema" | "MappingSchema" => self.colander_table(args),
                    "SequenceSchema" => self.colander_list(args),
                    _ => return None,
                };
                (schema, Box::new(move |key| named(val, key)))
            }
        };
        let mut schema = schema;
        for check in setting("validator")
            .into_iter()
            .chain(setting("validators"))
        {
            self.colander_check(&mut schema, &check);
        }
        let text = setting("description").and_then(|d| d.as_str());
        if text.is_some() {
            schema = with_text(schema, text.as_deref());
        }
        let missing = setting("missing").filter(|m| !matches!(m, Val::Nothing));
        let needed = missing.as_ref().is_none_or(|m| is_word(m, "required"));
        match missing {
            Some(Val::Null) => schema = nullable(schema),
            Some(default) if default.to_json().is_some() => self.set_default(&mut schema, &default),
            _ => {}
        }
        Some((schema, needed))
    }

    /// The schema of a class of nodes.
    pub fn colander_class(&self, class: &Rc<Class>) -> Value {
        let list = class
            .outside_bases()
            .iter()
            .any(|(_, n)| last(n) == "SequenceSchema");
        let kind = class.find_fixed("schema_type");
        let plain = class
            .outside_bases()
            .iter()
            .any(|(_, n)| last(n) == "SchemaNode");
        if let (Some(kind), true) = (&kind, plain) {
            let made = self.colander_type(Some(kind), &[]);
            let object = made.get("type") == Some(&json!("object"));
            if !object {
                return made;
            }
        }
        let fields = self.colander_fields(class);
        if list
            || class
                .outside_bases()
                .iter()
                .any(|(_, n)| last(n) == "TupleSchema")
        {
            let parts: Vec<Value> = fields.into_iter().map(|f| f.schema).collect();
            if list {
                return json!({"type": "array", "items": parts.into_iter().next().unwrap_or_else(unknown_schema)});
            }
            let count = parts.len();
            return json!({"type": "array", "items": any_of(parts), "minItems": count, "maxItems": count});
        }
        let needed = fields
            .iter()
            .filter(|f| f.required)
            .map(|f| f.name.clone())
            .collect();
        let mut out = object_schema(
            fields.into_iter().map(|f| (f.name, f.schema)).collect(),
            needed,
        );
        // unknown = 'raise' and schema_type = lambda: Mapping(unknown='preserve')
        let unknown = class
            .find_method("schema_type")
            .map(|f| f.nd.text().to_owned())
            .or_else(|| kind.map(|k| k.words()))
            .unwrap_or_default();
        if unknown.contains("raise") {
            out["additionalProperties"] = json!(false);
        } else if unknown.contains("preserve") {
            out["additionalProperties"] = json!(true);
        }
        out
    }

    pub fn colander_fields(&self, class: &Rc<Class>) -> Vec<FieldOf> {
        let mut out: Vec<(String, FieldOf)> = Vec::new();
        for owner in class.line_up().iter().rev() {
            for (name, val) in owner.statics.borrow().iter() {
                let Some((schema, required)) = self.colander_node(val) else {
                    continue;
                };
                let label = node_name(val).unwrap_or_else(|| name.clone());
                let field = FieldOf {
                    name: label,
                    schema,
                    required,
                };
                match out.iter_mut().find(|(n, _)| n == name) {
                    Some(slot) => slot.1 = field,
                    None => out.push((name.clone(), field)),
                }
            }
        }
        out.into_iter().map(|(_, f)| f).collect()
    }

    fn colander_table(&self, nodes: &[Val]) -> Value {
        let mut fields = Vec::new();
        let mut needed = Vec::new();
        for node in nodes {
            let (Some(name), Some((schema, must))) = (node_name(node), self.colander_node(node))
            else {
                continue;
            };
            if must {
                needed.push(name.clone());
            }
            fields.push((name, schema));
        }
        object_schema(fields, needed)
    }

    fn colander_list(&self, nodes: &[Val]) -> Value {
        let one = nodes.first().and_then(|n| self.colander_node(n));
        json!({"type": "array", "items": one.map_or_else(unknown_schema, |(s, _)| s)})
    }

    /// String(), or the type without brackets.
    fn colander_type(&self, typ: Option<&Val>, nodes: &[Val]) -> Value {
        let Some(typ) = typ else {
            return unknown_schema();
        };
        let word = called(typ)
            .map(|(_, n)| n)
            .or_else(|| typ.ext_name().map(|(_, n)| last(&n).to_owned()))
            .unwrap_or_default();
        match word.as_str() {
            "String" | "Str" | "GlobalObject" => string_schema(),
            "Integer" | "Int" => json!({"type": "integer"}),
            "Float" | "Number" | "Decimal" | "Money" => json!({"type": "number"}),
            "Boolean" | "Bool" => json!({"type": "boolean"}),
            "DateTime" => json!({"type": "string", "format": "date-time"}),
            "Date" => json!({"type": "string", "format": "date"}),
            "Time" => json!({"type": "string", "format": "time"}),
            "Mapping" => {
                let mut out = if nodes.is_empty() {
                    json!({"type": "object"})
                } else {
                    self.colander_table(nodes)
                };
                let unknown = named(typ, "unknown").and_then(|u| u.as_str());
                match unknown.as_deref() {
                    Some("raise") => out["additionalProperties"] = json!(false),
                    Some("preserve") => out["additionalProperties"] = json!(true),
                    _ => {}
                }
                out
            }
            "Sequence" | "Seq" => self.colander_list(nodes),
            "List" | "Set" => json!({"type": "array", "items": unknown_schema()}),
            "Tuple" => {
                let parts: Vec<Value> = nodes
                    .iter()
                    .filter_map(|n| self.colander_node(n))
                    .map(|(s, _)| s)
                    .collect();
                let count = parts.len();
                json!({"type": "array", "items": any_of(parts), "minItems": count, "maxItems": count})
            }
            "Enum" => {
                let class = named(typ, "enum_cls").or_else(|| typ.as_call()?.1.first().cloned());
                match class {
                    // Names are what is sent, unless another attribute is named.
                    Some(Val::Class(class)) => {
                        let by_value =
                            named(typ, "attr").and_then(|a| a.as_str()).as_deref() == Some("value");
                        let vals: Vec<Val> = self
                            .enum_values(&class)
                            .into_iter()
                            .map(|(n, v)| if by_value { v } else { Val::str(n) })
                            .collect();
                        literal(&vals)
                    }
                    _ => unknown_schema(),
                }
            }
            _ => unknown_schema(),
        }
    }

    fn colander_check(&self, schema: &mut Value, check: &Val) {
        if schema.get("$ref").is_some() || is_unknown_schema(schema) {
            return;
        }
        if is_word(check, "url") {
            schema["format"] = json!("uri");
            return;
        }
        if is_word(check, "uuid") {
            schema["format"] = json!("uuid");
            return;
        }
        let (Some((_, args, _)), Some((_, word))) = (check.as_call(), called(check)) else {
            return;
        };
        let part = |i: usize, key: &str| {
            named(check, key)
                .or_else(|| args.get(i).cloned())
                .and_then(|v| v.to_json())
                .filter(|v| !v.is_null())
        };
        let (low, high) = if schema.get("type") == Some(&json!("array")) {
            ("minItems", "maxItems")
        } else {
            ("minLength", "maxLength")
        };
        let mut put = |key: &str, val: Option<Value>| {
            if let Some(val) = val {
                schema[key] = val;
            }
        };
        match word.as_str() {
            "Length" => {
                put(low, part(0, "min"));
                put(high, part(1, "max"));
            }
            "Range" => {
                put("minimum", part(0, "min"));
                put("maximum", part(1, "max"));
            }
            "OneOf" => put("enum", part(0, "choices").filter(Value::is_array)),
            "ContainsOnly" => {
                if let Some(list) = part(0, "choices").filter(Value::is_array) {
                    schema["items"]["enum"] = list;
                }
            }
            "Regex" => put("pattern", part(0, "regex").filter(Value::is_string)),
            "Email" => put("format", Some(json!("email"))),
            "All" => {
                for one in args {
                    self.colander_check(schema, one);
                }
            }
            _ => {}
        }
    }
}

/// The name a node was given, instead of that of its attribute.
fn node_name(val: &Val) -> Option<String> {
    match val {
        Val::Inst(_) => val.entry("name")?.as_str(),
        _ => named(val, "name")?.as_str(),
    }
    .filter(|n| !n.is_empty())
}

fn is_word(val: &Val, word: &str) -> bool {
    val.as_call().is_none()
        && val
            .ext_name()
            .is_some_and(|(p, n)| p == "colander" && last(&n) == word)
}
