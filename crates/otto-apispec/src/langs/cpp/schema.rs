//! C++ types as schemas: plain structs, oat++ objects and JSON macros.

use std::rc::Rc;

use serde_json::{json, Value};

use super::body::read_as;
use crate::langs::tokens::lex::{split, Dialect, Tok};
use crate::langs::tokens::out::{Basic, Lang, Prop, Shape};
use crate::langs::tokens::syn::{Kind, Program, Ty, TypeDecl, E, X};
use crate::langs::tokens::types::ty;

pub(crate) struct Cpp;

fn integer(format: &str) -> Basic {
    Basic::Value(json!({"type": "integer", "format": format}))
}

impl Lang for Cpp {
    fn basic(&self, t: &Ty) -> Basic {
        let first = || t.args.first().cloned().unwrap_or_default();
        match t.name.as_str() {
            "string" | "string_view" | "char" | "String" | "wstring" | "string_t" | "path"
            | "const_buffer" | "StringView" => Basic::Value(json!({"type": "string"})),
            "int" | "int32_t" | "Int32" | "v_int32" | "int16_t" | "int8_t" | "Int16" | "Int8"
            | "uint16_t" | "uint8_t" | "UInt16" | "UInt8" | "short" => integer("int32"),
            "long" | "int64_t" | "Int64" | "v_int64" | "uint64_t" | "uint32_t" | "UInt64"
            | "UInt32" | "size_t" | "ssize_t" | "Int64String" => integer("int64"),
            "double" | "Float64" => Basic::Value(json!({"type": "number", "format": "double"})),
            "float" | "Float32" => Basic::Value(json!({"type": "number", "format": "float"})),
            "bool" | "Boolean" => Basic::Value(json!({"type": "boolean"})),
            "uuid" => Basic::Value(json!({"type": "string", "format": "uuid"})),
            "optional" | "shared_ptr" | "unique_ptr" | "Object" | "atomic" | "Task" | "task"
            | "future" | "reference_wrapper" | "expected" | "Optional" | "SharedPtr"
            | "optional_ref" | "AsyncTask" => Basic::Same(first()),
            "vector" | "list" | "set" | "unordered_set" | "deque" | "array" | "span" | "List"
            | "Vector" | "UnorderedSet" | "initializer_list" | "forward_list" | "small_vector" => {
                Basic::List(first())
            }
            "map" | "unordered_map" | "Fields" | "UnorderedFields" | "flat_map" | "multimap" => {
                Basic::Map(t.args.last().cloned().unwrap_or_default())
            }
            "pair" | "tuple" => Basic::Tuple(t.args.clone()),
            // `Object::Ptr` of POCO is JSON, `User::Ptr` a type of the program.
            "Ptr" => match t.path.rsplit('.').nth(1) {
                None | Some("Object" | "Array") => Basic::Unknown,
                Some(of) => Basic::Same(Ty::new(of, Vec::new())),
            },
            "" | "auto" | "void" | "json" | "Value" | "wvalue" | "rvalue" | "value" | "Any"
            | "fn" | "any" | "variant" | "Var" | "decltype" | "Array" => Basic::Unknown,
            _ => Basic::Named,
        }
    }

    fn shape(&self, p: &Program, d: &TypeDecl) -> Shape {
        match d.kind {
            Kind::Alias => d.tuple.first().cloned().map_or(Shape::Unknown, Shape::Same),
            Kind::Open => Shape::Unknown,
            Kind::Enum => numbers(d),
            Kind::Struct => structure(p, d),
        }
    }

    fn type_of(&self, p: &Program, x: &X) -> Option<Ty> {
        // `user.dump()` and the like stay unknown; a built value names its type.
        let E::Call(f, args) = &x.e else { return None };
        if let E::Dot(Some(base), name, gens) = &f.e {
            return member(p, base, name, gens, args.is_empty());
        }
        let E::Name(parts, gens) = &f.e else {
            return None;
        };
        let last = parts.last()?;
        match (&**last, gens.first()) {
            (
                "make_shared"
                | "make_unique"
                | "static_cast"
                | "dynamic_pointer_cast"
                | "make_optional"
                | "cast_to"
                | "lexical_cast"
                | "any_cast"
                | "value_or"
                | "opt_value"
                | "get",
                Some(of),
            ) => Some(of.clone()),
            ("string" | "to_string" | "string_view", _) => Some(Ty::new("string", Vec::new())),
            ("stoi" | "atoi", _) => Some(Ty::new("int", Vec::new())),
            ("stol" | "stoll" | "stoul" | "stoull" | "atol", _) => {
                Some(Ty::new("long", Vec::new()))
            }
            ("stod" | "stof" | "atof", _) => Some(Ty::new("double", Vec::new())),
            ("createShared", _) if parts.len() > 1 && args.is_empty() => {
                Some(Ty::new(&parts[parts.len() - 2], Vec::new()))
            }
            _ => None,
        }
    }

    fn result<'t>(&self, t: &'t Ty) -> &'t Ty {
        t.inside(&["Task", "task", "future", "AsyncTask"])
    }
}

/// The type of what a method of a library gives.
fn member(p: &Program, base: &X, name: &str, gens: &[Ty], bare: bool) -> Option<Ty> {
    if p.named(name).any(|f| f.owner.is_some()) {
        return None;
    }
    let from = base.path().unwrap_or_default().to_ascii_lowercase();
    let from = from.rsplit('.').next().unwrap_or("");
    let of = match name {
        "size" | "length" if bare => "size_t",
        "get_param_value" | "get_header_value" | "getHeader" | "getCookie" | "get_path_param"
        | "substr" | "getPathVariable" | "getQueryParameter" => "string",
        "getParameter" | "getOptionalParameter" if gens.is_empty() => "string",
        "at" | "get" if matches!(from, "path_params" | "url_params") => "string",
        "get"
        | "as"
        | "getValue"
        | "optValue"
        | "convert"
        | "getParameter"
        | "getOptionalParameter" => {
            return gens.first().cloned();
        }
        _ if bare => return read_as(name, gens),
        _ => return None,
    };
    Some(Ty::new(of, Vec::new()))
}

/// An enum is written as its number unless something turns it into text.
fn numbers(d: &TypeDecl) -> Shape {
    // `ENUM(Name, v_int32, VALUE(A, 0, "a"))` is read where it is declared.
    let mut next = 0;
    let mut all = Vec::new();
    for v in &d.variants {
        if let Some(E::Num(n)) = v.value.as_ref().map(|x| &x.e) {
            next = *n;
        }
        all.push(next);
        next += 1;
    }
    if all.is_empty() {
        return Shape::Unknown;
    }
    Shape::Value(json!({"type": "integer", "enum": all}))
}

pub(super) fn macros<'t>(
    toks: &'t [Tok],
    names: &'t [&str],
) -> impl Iterator<Item = (usize, &'t [Tok])> {
    toks.iter().enumerate().filter_map(move |(i, t)| {
        let known = t.id().is_some_and(|id| names.contains(&id));
        let args = toks.get(i + 1).filter(|g| known && g.group("("))?;
        Some((i, args.kids()))
    })
}

fn structure(p: &Program, d: &TypeDecl) -> Shape {
    let mut props: Vec<Prop> = Vec::new();
    for parent in &d.supers {
        if p.types.contains_key(parent.name.as_str()) && parent.name != *d.name {
            let mut prop = Prop::new("", parent.clone(), false);
            prop.flat = true;
            props.push(prop);
        }
    }
    let own = dto_fields(d);
    if !own.is_empty() {
        props.extend(own);
        return Shape::Object(props);
    }
    // The macros of nlohmann's library name what is written.
    let listed: Vec<Rc<str>> = macros(
        &d.src,
        &[
            "NLOHMANN_DEFINE_TYPE_INTRUSIVE",
            "NLOHMANN_DEFINE_TYPE_INTRUSIVE_WITH_DEFAULT",
            "NLOHMANN_DEFINE_TYPE_INTRUSIVE_ONLY_SERIALIZE",
        ],
    )
    .flat_map(|(_, args)| {
        split(args, ",")
            .into_iter()
            .skip(1)
            .filter_map(|a| a[0].id())
    })
    .map(Rc::from)
    .collect();
    for f in &d.fields {
        let hidden = f.mods.iter().any(|m| &**m == "private");
        let fixed = f.mods.iter().any(|m| &**m == "static");
        let wanted = if listed.is_empty() {
            !hidden
        } else {
            listed.contains(&f.name)
        };
        if fixed || !wanted || f.ty.name.is_empty() {
            continue;
        }
        let required = !f.ty.is(&["optional", "Optional"]);
        let mut prop = Prop::new(&f.name, f.ty.clone(), required);
        prop.doc = f.doc.as_deref().map(str::to_owned);
        props.push(prop);
    }
    if props.is_empty() {
        return Shape::Unknown;
    }
    Shape::Object(props)
}

/// The fields of an oat++ object.
fn dto_fields(d: &TypeDecl) -> Vec<Prop> {
    let mut props: Vec<Prop> = Vec::new();
    for (_, args) in macros(&d.src, &["DTO_FIELD"]) {
        let parts = split(args, ",");
        let (Some(of), Some(name)) = (parts.first(), parts.get(1).and_then(|p| p[0].id())) else {
            continue;
        };
        let shown = parts.get(2).and_then(|p| p[0].text()).unwrap_or(name);
        let mut prop = Prop::new(shown, field_type(of), false);
        // Kept until the information about the field is read below.
        prop.more.insert("\0name".to_owned(), Value::from(name));
        props.push(prop);
    }
    for (i, args) in macros(&d.src, &["DTO_FIELD_INFO"]) {
        let name = args.first().and_then(Tok::id).unwrap_or("");
        let Some(body) = d.src.get(i + 2).filter(|g| g.group("{")) else {
            continue;
        };
        let known = |p: &&mut Prop| p.more.get("\0name").and_then(Value::as_str) == Some(name);
        let Some(prop) = props.iter_mut().find(known) else {
            continue;
        };
        let kids = body.kids();
        for (k, t) in kids.iter().enumerate() {
            let value = kids.get(k + 2).filter(|_| kids[k + 1].is("="));
            match (t.id(), value) {
                (Some("description"), Some(v)) => prop.doc = v.text().map(str::to_owned),
                (Some("required"), Some(v)) => prop.required = v.is("true"),
                _ => {}
            }
        }
    }
    for prop in &mut props {
        prop.more.shift_remove("\0name");
    }
    props
}

/// The type of a field; `Enum<T>::AsString` is the text of an enum.
fn field_type(toks: &[Tok]) -> Ty {
    if toks.iter().any(|t| t.is("Enum")) {
        let text = toks.iter().any(|t| t.is("AsString") || t.is("NotNull"));
        return Ty::new(if text { "String" } else { "Int32" }, Vec::new());
    }
    ty(Dialect::Cpp, toks)
}
