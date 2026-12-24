//! Dart types as schemas: plain classes, json_serializable, freezed and the
//! models of Serverpod and Conduit.

use std::rc::Rc;

use serde_json::json;

use crate::langs::tokens::lex::{split, Dialect, Tok};
use crate::langs::tokens::out::{Basic, Lang, Of, Prop, Shape};
use crate::langs::tokens::parse;
use crate::langs::tokens::syn::{
    walk_all, Attr, Field, Kind, Prm, Program, Ty, TypeDecl, Variant, E, X,
};

pub(crate) struct Dart;

pub(super) const LATER: &[&str] = &["Future", "FutureOr"];

fn text(format: &str) -> Basic {
    Basic::Value(json!({"type": "string", "format": format}))
}

impl Lang for Dart {
    fn basic(&self, t: &Ty) -> Basic {
        let first = || t.args.first().cloned().unwrap_or_default();
        match t.name.as_str() {
            "String" | "BigInt" => Basic::Value(json!({"type": "string"})),
            "int" => Basic::Value(json!({"type": "integer", "format": "int64"})),
            "double" => Basic::Value(json!({"type": "number", "format": "double"})),
            "num" => Basic::Value(json!({"type": "number"})),
            "bool" => Basic::Value(json!({"type": "boolean"})),
            "DateTime" => text("date-time"),
            "Uri" => text("uri"),
            "UuidValue" => text("uuid"),
            "ByteData" | "Uint8List" => text("byte"),
            "Duration" => Basic::Value(json!({"type": "integer"})),
            "?" | "Future" | "FutureOr" | "Stream" => Basic::Same(first()),
            "List" | "Iterable" | "Set" | "ManagedSet" => {
                if t.args.is_empty() {
                    Basic::List(Ty::new("dynamic", Vec::new()))
                } else {
                    Basic::List(first())
                }
            }
            "Map" => Basic::Map(t.args.get(1).cloned().unwrap_or_default()),
            "()" => Basic::Tuple(t.args.clone()),
            "" | "dynamic" | "Object" | "void" | "Null" | "var" | "fn" | "Function" | "never" => {
                Basic::Unknown
            }
            _ => Basic::Named,
        }
    }

    fn shape(&self, p: &Program, d: &TypeDecl) -> Shape {
        match d.kind {
            Kind::Alias => d.tuple.first().cloned().map_or(Shape::Unknown, Shape::Same),
            Kind::Open => Shape::Unknown,
            Kind::Enum => texts(d),
            Kind::Struct => structure(p, d, 0),
        }
    }

    fn type_of(&self, p: &Program, x: &X) -> Option<Ty> {
        let of = |name: &str| Some(Ty::new(name, Vec::new()));
        match &x.e {
            E::Call(f, _) => {
                let (base, last, gens) = match &f.e {
                    E::Dot(Some(base), last, gens) => (Some(base), last, gens),
                    E::Name(parts, gens) => (None, parts.last()?, gens),
                    _ => return None,
                };
                let owner = base.and_then(|b| b.path()).unwrap_or_default();
                match (owner.as_str(), &**last) {
                    (
                        "int" | "double" | "num" | "bool" | "DateTime" | "Uri",
                        "parse" | "tryParse",
                    ) => of(&owner),
                    ("DateTime", "now") => of("DateTime"),
                    // `context.read<Store>()`
                    (_, "read" | "watch") if gens.len() == 1 => gens.first().cloned(),
                    ("Uuid" | "uuid" | "_uuid", "v4") => of("String"),
                    // `User.db.find(session)` of Serverpod
                    (
                        db,
                        "find" | "findFirstRow" | "findById" | "insertRow" | "updateRow" | "insert"
                        | "update",
                    ) if db.ends_with(".db") => {
                        let model = db.strip_suffix(".db")?;
                        if !p.types.contains_key(model) {
                            return None;
                        }
                        let one = Ty::new(model, Vec::new());
                        Some(match &**last {
                            "find" | "insert" | "update" => Ty::new("List", vec![one]),
                            "findFirstRow" | "findById" => Ty::new("?", vec![one]),
                            _ => one,
                        })
                    }
                    (_, "toString" | "toIso8601String" | "toHexString") => of("String"),
                    (_, "Query") if !gens.is_empty() => Some(Ty::new("Query", gens.clone())),
                    _ => None,
                }
            }
            E::Dot(Some(_), name, _) if &**name == "length" => of("int"),
            _ => None,
        }
    }

    fn method_type(&self, owner: &Ty, name: &str) -> Option<Ty> {
        let first = owner.args.first().cloned();
        match (owner.name.as_str(), name) {
            // Conduit's queries
            ("Query", "fetch" | "update") => Some(Ty::new("List", vec![first?])),
            ("Query", "fetchOne" | "updateOne") => Some(Ty::new("?", vec![first?])),
            ("Query", "insert") => first,
            ("Query", "delete") => Some(Ty::new("int", Vec::new())),
            (
                "List" | "Iterable" | "Set",
                "where" | "toList" | "take" | "skip" | "toSet" | "followedBy",
            ) => Some(owner.clone()),
            (
                "List" | "Iterable" | "Set",
                "firstWhere" | "singleWhere" | "elementAt" | "lastWhere",
            ) => first,
            ("Map", "remove") => owner.args.get(1).cloned(),
            _ => None,
        }
    }

    fn result<'t>(&self, t: &'t Ty) -> &'t Ty {
        t.inside(LATER)
    }
}

/// The value given by name inside an annotation.
fn stated(a: &Attr, name: &str) -> Option<X> {
    let inner = match a.args.first() {
        Some(g) if a.args.len() == 1 && g.group("(") => g.kids(),
        _ => &a.args,
    };
    split(inner, ",").into_iter().find_map(|part| {
        let fits = part.first()?.is(name) && part.get(1)?.is(":");
        fits.then(|| parse::expr(Dialect::Dart, 0, &part[2..]))
    })
}

fn texts(d: &TypeDecl) -> Shape {
    let value = |v: &Variant| {
        let a = v.attrs.iter().find(|a| a.last() == "JsonValue")?;
        first_text(&a.args)
    };
    let all = d
        .variants
        .iter()
        .map(|v| value(v).unwrap_or_else(|| v.name.to_string()));
    Shape::Texts(all.collect())
}

fn first_text(toks: &[Tok]) -> Option<String> {
    toks.iter()
        .find_map(|t| t.text().map(str::to_owned).or_else(|| first_text(t.kids())))
}

/// `fieldRename: FieldRename.snake`
fn renamed(name: &str, style: &str) -> String {
    let split_by = |mark: char| {
        let mut out = String::new();
        for c in name.chars() {
            if c.is_ascii_uppercase() && !out.is_empty() {
                out.push(mark);
            }
            out.push(c.to_ascii_lowercase());
        }
        out
    };
    match style {
        "snake" => split_by('_'),
        "kebab" => split_by('-'),
        "screamingSnake" => split_by('_').to_uppercase(),
        "pascal" => {
            let mut chars = name.chars();
            let first = chars.next().map(|c| c.to_ascii_uppercase());
            first.into_iter().chain(chars).collect()
        }
        _ => name.to_owned(),
    }
}

/// How the fields of a class are renamed.
fn style(d: &TypeDecl) -> String {
    d.attr(&["JsonSerializable", "Freezed"])
        .and_then(|a| stated(a, "fieldRename"))
        .and_then(|x| x.path())
        .and_then(|p| p.rsplit('.').next().map(str::to_owned))
        .unwrap_or_default()
}

fn structure(p: &Program, d: &TypeDecl, depth: u8) -> Shape {
    if depth > 6 {
        return Shape::Unknown;
    }
    let style = style(d);
    if let Some(props) = written(p, d) {
        return Shape::Object(props);
    }
    // freezed: the class is described by its constructor.
    let frozen = d.attr(&["freezed", "Freezed", "unfreezed"]).is_some();
    if frozen {
        let made: Vec<_> = p
            .methods(&d.name)
            .filter(|f| f.has("ctor") && f.has("factory") && &*f.name != "fromJson")
            .collect();
        let of = |params: &[Prm]| {
            params
                .iter()
                .map(|p| from_param(p, &style))
                .collect::<Vec<Prop>>()
        };
        return match &made[..] {
            [] => Shape::Unknown,
            [one] => Shape::Object(of(&one.params)),
            all => Shape::Any(all.iter().map(|f| Shape::Object(of(&f.params))).collect()),
        };
    }
    let mut props: Vec<Prop> = Vec::new();
    // A Conduit entity keeps its columns in another class.
    if let Some(table) = d.supers.iter().find(|s| s.is(&["ManagedObject"])) {
        let columns = table.args.first().and_then(|t| p.decl(&t.name, d.file));
        for f in columns.iter().flat_map(|c| &c.fields) {
            let mut prop = Prop::new(&f.name, f.ty.clone(), false);
            prop.doc = f.doc.as_ref().map(ToString::to_string);
            props.push(prop);
        }
        for f in d
            .fields
            .iter()
            .filter(|f| f.attrs.iter().any(|a| a.last() == "Serialize"))
        {
            props.push(Prop::new(&f.name, f.ty.clone(), false));
        }
        return Shape::Object(props);
    }
    for s in &d.supers {
        let Some(parent) = p.decl(&s.name, d.file).filter(|_| s.name != *d.name) else {
            continue;
        };
        // An interface only promises what the class has itself.
        if parent.kind == Kind::Struct && parent.name != d.name {
            if let Shape::Object(more) = structure(p, parent, depth + 1) {
                props.extend(more);
            }
        }
    }
    for f in &d.fields {
        if let Some(prop) = from_field(p, d, f, &style) {
            props.retain(|old| old.name != prop.name);
            props.push(prop);
        }
    }
    if props.is_empty() {
        return Shape::Unknown;
    }
    Shape::Object(props)
}

/// Whether `@JsonKey` keeps a field out of the JSON.
fn hidden(a: &Attr) -> bool {
    let is = |name: &str, value: bool| {
        stated(a, name).is_some_and(|x| matches!(x.e, E::Bool(b) if b == value))
    };
    is("ignore", true) || (is("includeToJson", false) && is("includeFromJson", false))
}

fn from_field(p: &Program, d: &TypeDecl, f: &Field, style: &str) -> Option<Prop> {
    let key = f.attrs.iter().find(|a| a.last() == "JsonKey");
    if f.name.starts_with('_') || key.is_some_and(hidden) {
        return None;
    }
    let mut ty = f.ty.clone();
    if ty.name.is_empty() {
        ty = f.default.as_ref().and_then(literal).unwrap_or_default();
    }
    // A constructor may give a value of its own.
    let given = p
        .methods(&d.name)
        .filter(|m| m.name == d.name)
        .flat_map(|m| &m.params)
        .find(|prm| prm.name() == &*f.name);
    let filled = f.default.is_some()
        || given.is_some_and(|g| g.default.is_some())
        || key.is_some_and(|a| stated(a, "defaultValue").is_some());
    let required = !ty.is(&["?", ""]) && !filled;
    let name = key
        .and_then(named)
        .unwrap_or_else(|| renamed(&f.name, style));
    let mut prop = nullable(Prop::new(&name, ty, required));
    prop.doc = f.doc.as_ref().map(ToString::to_string);
    Some(prop)
}

/// A value that may be missing is written as null.
fn nullable(mut prop: Prop) -> Prop {
    if matches!(&prop.of, Of::Ty(ty) if ty.is(&["?"])) {
        prop.more.insert("nullable".to_owned(), json!(true));
    }
    prop
}

fn named(a: &Attr) -> Option<String> {
    match &stated(a, "name")?.e {
        E::Str(s) => Some(s.to_string()),
        _ => None,
    }
}

fn from_param(prm: &Prm, style: &str) -> Prop {
    let key = prm.attrs.iter().find(|a| a.last() == "JsonKey");
    let filled = prm.default.is_some() || prm.attrs.iter().any(|a| a.last() == "Default");
    let name = key
        .and_then(named)
        .unwrap_or_else(|| renamed(prm.name(), style));
    nullable(Prop::new(
        &name,
        prm.ty.clone(),
        !prm.ty.is(&["?"]) && !filled,
    ))
}

fn literal(x: &X) -> Option<Ty> {
    let name = match &x.e {
        E::Str(_) | E::Cat(_) => "String",
        E::Num(_) => "int",
        E::Bool(_) => "bool",
        _ => return None,
    };
    Some(Ty::new(name, Vec::new()))
}

/// The keys a hand-written `toJson` gives.
fn written(p: &Program, d: &TypeDecl) -> Option<Vec<Prop>> {
    let f = p
        .methods(&d.name)
        .find(|f| matches!(&*f.name, "toJson" | "toMap" | "asMap") && !f.has("static"))?;
    let mut given: Option<X> = None;
    let body = f.body();
    walk_all(&body, &mut |x| {
        if let E::Map(pairs) = &x.e {
            if given.is_none() && !pairs.is_empty() {
                given = Some(Rc::clone(x));
            }
        }
    });
    let given = given?;
    let E::Map(pairs) = &given.e else { return None };
    keys(d, pairs)
}

fn keys(d: &TypeDecl, pairs: &[(X, X)]) -> Option<Vec<Prop>> {
    let mut out = Vec::new();
    for (k, v) in pairs {
        let (key, sure) = match &k.e {
            E::Branch(_, arms) => (arms.first()?.body.last()?, false),
            _ => (k, true),
        };
        let E::Str(key) = &key.e else { return None };
        let ty = value_type(d, v);
        let required = sure && !ty.is(&["?"]);
        let mut prop = nullable(Prop::new(key, ty, required));
        if let E::Map(inner) = &v.e {
            prop.of = Of::Shape(Shape::Object(keys(d, inner)?));
        }
        prop.doc = field_in(d, v).and_then(|f| f.doc.as_ref().map(ToString::to_string));
        out.push(prop);
    }
    Some(out)
}

/// The field a value is made from: `owner?.toJson()`, `this.id`.
fn field_in<'d>(d: &'d TypeDecl, v: &X) -> Option<&'d Field> {
    match &v.e {
        E::Name(parts, _) => {
            let [name] = &parts[..] else { return None };
            d.fields.iter().find(|f| f.name == *name)
        }
        E::Dot(Some(base), name, _) => {
            if base.path().as_deref() == Some("this") {
                return d.fields.iter().find(|f| f.name == *name);
            }
            None
        }
        _ => None,
    }
}

fn value_type(d: &TypeDecl, v: &X) -> Ty {
    if let Some(f) = field_in(d, v) {
        return f.ty.clone();
    }
    match &v.e {
        E::Call(f, args) => {
            let E::Dot(Some(base), name, _) = &f.e else {
                return Ty::default();
            };
            let of = value_type(d, base);
            let text = Ty::new("String", Vec::new());
            match &**name {
                "toString" | "toIso8601String" if of.is(&["?"]) => Ty::new("?", vec![text]),
                "toString" | "toIso8601String" => text,
                "toJson" | "toMap" | "asMap" | "toList" | "toUtc" | "toLocal" => of,
                // `posts.map((p) => p.toJson())`
                "map" => {
                    let json = args.iter().any(|a| match &a.v.e {
                        E::Fun(f) => f
                            .src
                            .iter()
                            .any(|t| t.is("toJson") || t.is("toMap") || t.is("asMap")),
                        _ => false,
                    });
                    if json {
                        of
                    } else {
                        Ty::new("List", Vec::new())
                    }
                }
                _ => Ty::default(),
            }
        }
        // `role.name`, `createdAt.millisecondsSinceEpoch`
        E::Dot(Some(base), name, _) => match &**name {
            "name" => value_type(d, base),
            "millisecondsSinceEpoch" | "inSeconds" | "inMilliseconds" | "length" | "index" => {
                Ty::new("int", Vec::new())
            }
            _ => Ty::default(),
        },
        E::Bin(op, a, _) if &**op == "??" => value_type(d, a).inside(&["?"]).clone(),
        // `[for (final p in posts) p.toJson()]`
        E::List(all) => {
            let same = match all.first().map(|x| &x.e) {
                Some(E::Loop(names, Some(over), body)) => body.last().and_then(|x| {
                    let one = match &x.e {
                        E::Call(f, _) => match &f.e {
                            E::Dot(Some(b), n, _)
                                if matches!(&**n, "toJson" | "toMap" | "asMap") =>
                            {
                                b
                            }
                            _ => return None,
                        },
                        _ => x,
                    };
                    (one.path().as_deref() == names.first().map(|n| &**n))
                        .then(|| value_type(d, over))
                }),
                Some(_) => all
                    .first()
                    .and_then(literal)
                    .map(|t| Ty::new("List", vec![t])),
                None => None,
            };
            same.unwrap_or_else(|| Ty::new("List", Vec::new()))
        }
        _ => literal(v).unwrap_or_default(),
    }
}
