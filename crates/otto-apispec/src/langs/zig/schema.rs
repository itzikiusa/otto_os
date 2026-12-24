//! Zig types as schemas, as `std.json` reads and writes them.

use serde_json::json;

use crate::langs::tokens::out::{Basic, Lang, Of, Prop, Shape};
use crate::langs::tokens::syn::{Kind, Program, Ty, TypeDecl, Variant, E, X};

pub(crate) struct Zig;

fn text() -> Basic {
    Basic::Value(json!({"type": "string"}))
}

impl Lang for Zig {
    fn basic(&self, t: &Ty) -> Basic {
        let first = || t.args.first().cloned().unwrap_or_default();
        let last = || t.args.last().cloned().unwrap_or_default();
        match t.name.as_str() {
            "string" => text(),
            "bool" => Basic::Value(json!({"type": "boolean"})),
            "f16" | "f32" => Basic::Value(json!({"type": "number", "format": "float"})),
            "f64" | "f80" | "f128" | "comptime_float" => {
                Basic::Value(json!({"type": "number", "format": "double"}))
            }
            "usize" | "isize" | "i64" | "u64" | "u32" | "comptime_int" => {
                Basic::Value(json!({"type": "integer", "format": "int64"}))
            }
            "?" | "!" => Basic::Same(first()),
            "[]" if t.args.first().is_some_and(|a| a.is(&["u8"])) => text(),
            "[]" | "ArrayList" | "ArrayListUnmanaged" | "Managed" | "BoundedArray"
            | "MultiArrayList" => Basic::List(first()),
            "StringHashMap"
            | "StringArrayHashMap"
            | "StringHashMapUnmanaged"
            | "ArrayHashMap"
            | "StringArrayHashMapUnmanaged"
            | "AutoHashMap"
            | "BufMap" => Basic::Map(last()),
            "Parsed" => Basic::Same(first()),
            "" | "void" | "anytype" | "type" | "noreturn" | "Value" | "ObjectMap" | "anyopaque" => {
                Basic::Unknown
            }
            name if number(name) => Basic::Value(json!({"type": "integer", "format": "int32"})),
            _ => Basic::Named,
        }
    }

    fn shape(&self, p: &Program, d: &TypeDecl) -> Shape {
        if p.method(&d.name, "jsonStringify").is_some() {
            return Shape::Unknown;
        }
        match d.kind {
            Kind::Struct => {
                let props: Vec<Prop> = d
                    .fields
                    .iter()
                    .map(|f| {
                        let maybe = f.ty.is(&["?"]);
                        let sure = f.default.is_none() && !maybe;
                        let mut prop = Prop::new(&f.name, f.ty.clone(), sure);
                        if maybe {
                            prop.more.insert("nullable".to_owned(), json!(true));
                        }
                        prop.doc = f.doc.as_deref().map(str::to_owned);
                        prop
                    })
                    .collect();
                Shape::Object(props)
            }
            Kind::Enum if d.variants.is_empty() => Shape::Unknown,
            Kind::Enum if d.variants.iter().all(|v| v.tuple.is_empty()) => {
                Shape::Texts(d.variants.iter().map(|v| v.name.to_string()).collect())
            }
            Kind::Enum => {
                // An object with the name of the case as its only key.
                let one = |v: &Variant| {
                    let mut prop =
                        Prop::new(&v.name, v.tuple.first().cloned().unwrap_or_default(), true);
                    if v.tuple.is_empty() {
                        prop.of = Of::Value(json!({"type": "object"}));
                    }
                    Shape::Object(vec![prop])
                };
                Shape::Any(d.variants.iter().map(one).collect())
            }
            _ => Shape::Unknown,
        }
    }

    fn type_in(&self, x: &X) -> Option<Ty> {
        written(x)
    }

    fn type_of(&self, _: &Program, x: &X) -> Option<Ty> {
        let E::Call(f, args) = &x.e else { return None };
        let name = match &f.e {
            E::Name(parts, _) => parts.last()?,
            E::Dot(_, name, _) => name,
            _ => return None,
        };
        match &**name {
            "parseFromSlice"
            | "parseFromSliceLeaky"
            | "parseFromTokenSource"
            | "parseFromTokenSourceLeaky"
            | "parseFromValue"
            | "parseFromValueLeaky"
            | "parseInt"
            | "parseUnsigned"
            | "parseFloat"
            | "@as" => written(&args.first()?.v),
            "json" | "expectParams" | "stringToEnum" if args.len() < 3 => written(&args.first()?.v)
                .filter(|t| t.is(&["[]"]) || t.name.starts_with(|c: char| c.is_ascii_uppercase())),
            "allocPrint" | "allocPrintZ" | "bufPrint" | "bufPrintZ" | "param" | "header"
            | "getHeader" | "getParamSlice" | "dupe" => Some(Ty::new("string", Vec::new())),
            "timestamp" | "milliTimestamp" => Some(Ty::new("i64", Vec::new())),
            _ => None,
        }
    }

    fn method_type(&self, owner: &Ty, name: &str) -> Option<Ty> {
        match name {
            "items" | "toOwnedSlice" if owner.name.contains("rrayList") => {
                Some(Ty::new("[]", owner.args.clone()))
            }
            "get" | "getPtr" | "fetchRemove" if owner.name.contains("HashMap") => {
                owner.args.last().cloned()
            }
            "len" => Some(Ty::new("usize", Vec::new())),
            // What was parsed is kept in this field.
            "value" => Some(owner.clone()),
            _ => None,
        }
    }
}

/// `u8`, `i17`
fn number(name: &str) -> bool {
    name.strip_prefix(['u', 'i'])
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// A type written where a value could be: `User`, `models.User`, `[]User`,
/// `std.ArrayList(User)`.
pub(super) fn written(x: &X) -> Option<Ty> {
    match &x.e {
        E::Name(parts, gens) => Some(Ty::new(parts.last()?, gens.clone())),
        E::Dot(Some(_), name, _) => {
            let mut ty = Ty::new(name, Vec::new());
            ty.path = x.path()?;
            Some(ty)
        }
        E::Call(f, args) => {
            let mut ty = written(f)?;
            ty.args = args.iter().filter_map(|a| written(&a.v)).collect();
            Some(ty)
        }
        _ => None,
    }
}
