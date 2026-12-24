//! Swift types as schemas: Codable structs, Fluent models and enums.

use std::rc::Rc;

use serde_json::json;

use crate::langs::tokens::lex::Tok;
use crate::langs::tokens::out::{Basic, Lang, Of, Prop, Shape};
use crate::langs::tokens::syn::{Attr, Kind, Program, Ty, TypeDecl, E, X};

pub(crate) struct Swift;

/// Wrappers of an answer that say nothing about its content.
pub(super) const LATER: &[&str] = &["EventLoopFuture", "Future", "Task", "EventLoopPromise"];

fn integer(format: &str) -> Basic {
    Basic::Value(json!({"type": "integer", "format": format}))
}

fn text(format: &str) -> Basic {
    Basic::Value(json!({"type": "string", "format": format}))
}

impl Lang for Swift {
    fn basic(&self, t: &Ty) -> Basic {
        let first = || t.args.first().cloned().unwrap_or_default();
        match t.name.as_str() {
            "String" | "Substring" | "Character" | "StaticString" => {
                Basic::Value(json!({"type": "string"}))
            }
            "Int" | "Int64" | "UInt" | "UInt64" | "UInt32" => integer("int64"),
            "Int32" | "Int16" | "Int8" | "UInt16" | "UInt8" => integer("int32"),
            "Double" | "TimeInterval" | "CGFloat" => {
                Basic::Value(json!({"type": "number", "format": "double"}))
            }
            "Float" => Basic::Value(json!({"type": "number", "format": "float"})),
            "Decimal" => Basic::Value(json!({"type": "number"})),
            "Bool" => Basic::Value(json!({"type": "boolean"})),
            "UUID" => text("uuid"),
            "Date" => text("date-time"),
            "URL" | "URI" => text("uri"),
            "Data" => text("byte"),
            // An uploaded file.
            "File" => text("binary"),
            "?" | "Optional" | "EventLoopFuture" | "Future" | "Task" => Basic::Same(first()),
            "[]" | "Array" | "Set" | "ContiguousArray" | "Siblings" | "Children" => {
                Basic::List(first())
            }
            "{}" | "Dictionary" => Basic::Map(t.args.last().cloned().unwrap_or_default()),
            "()" => Basic::Tuple(t.args.clone()),
            "" | "Any" | "AnyObject" | "fn" | "Self" | "Void" | "JSON" => Basic::Unknown,
            _ => Basic::Named,
        }
    }

    fn shape(&self, p: &Program, d: &TypeDecl) -> Shape {
        match d.kind {
            Kind::Alias => d.tuple.first().cloned().map_or(Shape::Unknown, Shape::Same),
            Kind::Open => Shape::Unknown,
            Kind::Enum => cases(d),
            Kind::Struct => structure(p, d),
        }
    }

    fn type_of(&self, p: &Program, x: &X) -> Option<Ty> {
        if let Some(ty) = queried(p, x) {
            return Some(ty);
        }
        match &x.e {
            // How a number or a date is written.
            E::Dot(Some(base), name, _) if &**name == "description" => {
                let of = self.type_of(p, base)?;
                matches!(self.basic(&of), Basic::Value(_)).then(|| Ty::new("String", Vec::new()))
            }
            E::Call(f, args) => match &f.e {
                // `decode(User.self)` and the like give what they are told.
                E::Name(..) | E::Dot(..) => {
                    let path = f.path().or_else(|| match &f.e {
                        E::Dot(_, name, _) => Some(name.to_string()),
                        _ => None,
                    })?;
                    let name = path.rsplit('.').next()?;
                    if ["decode", "get", "require", "next", "read", "convert"].contains(&name) {
                        return args.iter().find_map(|a| metatype(&a.v));
                    }
                    ["String", "Int", "Double", "Bool", "UUID", "Date"]
                        .contains(&path.as_str())
                        .then(|| Ty::new(&path, Vec::new()))
                }
                _ => None,
            },
            _ => None,
        }
    }

    fn result<'t>(&self, t: &'t Ty) -> &'t Ty {
        t.inside(LATER)
    }
}

/// What a Fluent query gives: `User.query(on: db).filter(..).all()`.
fn queried(p: &Program, x: &X) -> Option<Ty> {
    let E::Call(f, _) = &x.e else { return None };
    let E::Dot(Some(base), last, _) = &f.e else {
        return None;
    };
    let mut from = base;
    let mut started = matches!(&**last, "find" | "query");
    while let E::Call(f, _) = &from.e {
        let E::Dot(Some(base), name, _) = &f.e else {
            return None;
        };
        started |= &**name == "query";
        from = base;
    }
    let E::Name(parts, _) = &from.e else {
        return None;
    };
    let [model] = &parts[..] else { return None };
    if !started || !p.types.contains_key(model) {
        return None;
    }
    let one = Ty::new(model, Vec::new());
    match &**last {
        "all" => Some(Ty::new("[]", vec![one])),
        "find" | "first" => Some(Ty::new("?", vec![one])),
        "paginate" | "page" => Some(Ty::new("Page", vec![one])),
        "count" => Some(Ty::new("Int", Vec::new())),
        _ => None,
    }
}

/// `User.self` as the type `User`; also `[User].self`.
pub(super) fn metatype(x: &X) -> Option<Ty> {
    let E::Dot(Some(base), name, _) = &x.e else {
        return match &x.e {
            E::Name(parts, gens)
                if parts.len() > 1 && parts.last().is_some_and(|l| &**l == "self") =>
            {
                Some(Ty::new(&parts[parts.len() - 2], gens.clone()))
            }
            _ => None,
        };
    };
    if &**name != "self" {
        return None;
    }
    written(base)
}

/// A type written where a value could be.
fn written(x: &X) -> Option<Ty> {
    match &x.e {
        E::List(items) => Some(Ty::new("[]", vec![written(items.first()?)?])),
        E::Map(pairs) => {
            let (k, v) = pairs.first()?;
            Some(Ty::new("{}", vec![written(k)?, written(v)?]))
        }
        E::Name(parts, gens) => Some(Ty::new(parts.last()?, gens.clone())),
        E::Dot(Some(_), name, gens) => {
            let mut ty = Ty::new(name, gens.clone());
            ty.path = x.path()?;
            Some(ty)
        }
        _ => None,
    }
}

fn cases(d: &TypeDecl) -> Shape {
    if d.variants.is_empty() {
        return Shape::Unknown;
    }
    if d.variants
        .iter()
        .any(|v| !v.tuple.is_empty() || !v.fields.is_empty())
    {
        // Written as an object with one key per case.
        let all = d
            .variants
            .iter()
            .map(|v| {
                let mut inner: Vec<Prop> = v
                    .tuple
                    .iter()
                    .enumerate()
                    .map(|(i, t)| Prop::new(&format!("_{i}"), t.clone(), true))
                    .collect();
                inner.extend(
                    v.fields
                        .iter()
                        .map(|f| Prop::new(&f.name, f.ty.clone(), true)),
                );
                let mut prop = Prop::new(&v.name, Ty::default(), true);
                prop.of = Of::Shape(Shape::Object(inner));
                Shape::Object(vec![prop])
            })
            .collect();
        return Shape::Any(all);
    }
    if d.supers.iter().any(|s| s.name.contains("Int")) {
        let mut next = 0;
        let mut all = Vec::new();
        for v in &d.variants {
            if let Some(E::Num(n)) = v.value.as_ref().map(|x| &x.e) {
                next = *n;
            }
            all.push(next);
            next += 1;
        }
        return Shape::Value(json!({"type": "integer", "enum": all}));
    }
    Shape::Texts(
        d.variants
            .iter()
            .map(|v| match v.value.as_ref().map(|x| &x.e) {
                Some(E::Str(s)) => s.to_string(),
                _ => v.name.to_string(),
            })
            .collect(),
    )
}

/// The names of `CodingKeys`, when the type has its own.
fn keys(p: &Program, d: &TypeDecl) -> Option<Vec<(Rc<str>, String)>> {
    let inside = has(&d.src, "CodingKeys");
    let all = p.types.get("CodingKeys")?;
    let own = all
        .iter()
        .filter(|k| inside && k.file == d.file && k.line >= d.line)
        .min_by_key(|k| k.line)?;
    let names = own.variants.iter().map(|v| {
        let shown = match v.value.as_ref().map(|x| &x.e) {
            Some(E::Str(s)) => s.to_string(),
            _ => v.name.to_string(),
        };
        (Rc::clone(&v.name), shown)
    });
    Some(names.collect())
}

fn has(toks: &[Tok], word: &str) -> bool {
    toks.iter().any(|t| t.is(word))
}

fn structure(p: &Program, d: &TypeDecl) -> Shape {
    let keys = keys(p, d);
    let mut props: Vec<Prop> = Vec::new();
    for parent in &d.supers {
        let real = p
            .types
            .get(parent.name.as_str())
            .is_some_and(|all| all.iter().any(|t| t.kind == Kind::Struct));
        if real && parent.name != *d.name {
            let mut prop = Prop::new("", parent.clone(), false);
            prop.flat = true;
            props.push(prop);
        }
    }
    for f in &d.fields {
        let wrapper = f.attrs.iter().find(|a| {
            matches!(
                a.last(),
                "ID" | "Field"
                    | "OptionalField"
                    | "Parent"
                    | "OptionalParent"
                    | "Children"
                    | "OptionalChild"
                    | "Siblings"
                    | "Timestamp"
                    | "Enum"
                    | "OptionalEnum"
                    | "Group"
                    | "Boolean"
            )
        });
        let mut ty = f.ty.clone();
        if ty.name.is_empty() {
            let guessed = f.default.as_ref().map(|x| match &x.e {
                E::Str(_) | E::Cat(_) => "String",
                E::Num(_) => "Int",
                E::Bool(_) => "Bool",
                _ => "",
            });
            ty = Ty::new(guessed.unwrap_or(""), Vec::new());
        }
        let mut name = f.name.to_string();
        if let Some(keys) = &keys {
            let Some((_, shown)) = keys.iter().find(|(n, _)| *n == f.name) else {
                continue;
            };
            name.clone_from(shown);
        }
        let optional = ty.is(&["?", "Optional"]);
        let mut prop = Prop::new(&name, ty, !optional);
        prop.doc = f.doc.as_deref().map(str::to_owned);
        match wrapper.map(Attr::last) {
            // Fluent writes a parent as an object with its id.
            Some("Parent" | "OptionalParent") => {
                let id = Prop::new("id", Ty::new("UUID", Vec::new()), false);
                prop.of = Of::Shape(Shape::Object(vec![id]));
                prop.required = wrapper.is_some_and(|a| a.last() == "Parent");
            }
            // Only there when it was loaded with the model.
            Some("Children" | "OptionalChild" | "Siblings" | "Timestamp") => prop.required = false,
            _ => {}
        }
        props.push(prop);
    }
    if props.is_empty() {
        return Shape::Unknown;
    }
    Shape::Object(props)
}
