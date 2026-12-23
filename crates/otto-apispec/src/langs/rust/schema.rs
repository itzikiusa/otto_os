//! Rust types as JSON sees them: the basic ones and what serde makes of the rest.

use std::rc::Rc;

use serde_json::{json, Map, Value};

use super::handler::derives;
use crate::langs::tokens::lex::{split, Tok, K};
use crate::langs::tokens::out::{Basic, Lang, Of, Prop, Shape};
use crate::langs::tokens::syn::{Attr, Field, Kind, Program, Ty, TypeDecl, Variant, E, X};

pub(crate) struct Rust;

/// Types that only hold another one and are not seen from outside.
const WRAPPERS: &[&str] = &[
    "Box",
    "Rc",
    "Arc",
    "RefCell",
    "Cell",
    "Mutex",
    "RwLock",
    "Cow",
    "Option",
    "Json",
    "JsonBody",
    "Form",
    "FormBody",
    "Query",
    "Path",
    "Valid",
    "Validated",
    "Secret",
    "SecretBox",
    "Some",
    "TypedBody",
    "LazyLock",
    "OnceCell",
    "Reverse",
    "Wrapping",
    "Omittable",
    "MaybeUndefined",
    "Loose",
    "Strict",
    "Lenient",
    "LossyHeader",
    "MultipartForm",
    "TypedMultipart",
    "Text",
];

impl Lang for Rust {
    fn basic(&self, ty: &Ty) -> Basic {
        let first = || ty.args.first().cloned().unwrap_or_default();
        if ty.is(WRAPPERS) && !ty.args.is_empty() {
            return Basic::Same(first());
        }
        let v = |v: Value| Basic::Value(v);
        match ty.name.as_str() {
            "String" | "str" | "char" | "Cow" | "PathBuf" | "OsString" | "SmolStr"
            | "CompactString" | "SecretString" | "ByteString" | "FastStr" | "KString"
            | "ArcStr" => v(json!({"type": "string"})),
            "Url" | "Uri" | "Origin" => v(json!({"type": "string", "format": "uri"})),
            "bool" => v(json!({"type": "boolean"})),
            "i8" | "i16" | "i32" | "NonZeroI32" => v(json!({"type": "integer", "format": "int32"})),
            "u8" | "u16" | "u32" | "NonZeroU32" | "NonZeroU16" | "NonZeroU8" => {
                v(json!({"type": "integer", "format": "int32", "minimum": 0}))
            }
            "i64" | "isize" | "NonZeroI64" => v(json!({"type": "integer", "format": "int64"})),
            "u64" | "usize" | "NonZeroU64" | "NonZeroUsize" => {
                v(json!({"type": "integer", "format": "int64", "minimum": 0}))
            }
            "i128" => v(json!({"type": "integer"})),
            "u128" => v(json!({"type": "integer", "minimum": 0})),
            "f32" => v(json!({"type": "number", "format": "float"})),
            "f64" => v(json!({"type": "number", "format": "double"})),
            "Number" => v(json!({"type": "number"})),
            "Decimal" | "BigDecimal" => v(json!({"type": "string", "format": "decimal"})),
            "Uuid" => v(json!({"type": "string", "format": "uuid"})),
            "Ulid" => v(json!({"type": "string", "format": "ulid"})),
            "DateTime"
            | "NaiveDateTime"
            | "OffsetDateTime"
            | "PrimitiveDateTime"
            | "DateTimeUtc"
            | "DateTimeWithTimeZone"
            | "Timestamp"
            | "Zoned" => v(json!({"type": "string", "format": "date-time"})),
            "NaiveDate" | "Date" => v(json!({"type": "string", "format": "date"})),
            "NaiveTime" | "Time" => v(json!({"type": "string", "format": "time"})),
            "IpAddr" => v(json!({"type": "string", "format": "ip"})),
            "Ipv4Addr" => v(json!({"type": "string", "format": "ipv4"})),
            "Ipv6Addr" => v(json!({"type": "string", "format": "ipv6"})),
            "SocketAddr" => v(json!({"type": "string"})),
            "Email" | "EmailAddress" => v(json!({"type": "string", "format": "email"})),
            "Password" => v(json!({"type": "string", "format": "password"})),
            "ObjectId" => v(json!({
                "type": "object",
                "properties": {"$oid": {"type": "string"}},
                "required": ["$oid"],
            })),
            "Bytes" | "BytesMut" | "TempFile" | "Upload" | "FieldData" | "NamedTempFile"
            | "FilePart" | "Binary" => v(json!({"type": "string", "format": "binary"})),
            "Base64" => v(json!({"type": "string", "format": "byte"})),
            // Any JSON at all.
            "Value" | "RawValue" | "JsonValue" | "Any" => v(json!({})),
            "Map" if ty.args.len() < 2 => v(json!({"type": "object"})),
            "Document" => v(json!({"type": "object"})),
            "PhantomData" => v(json!({"nullable": true})),
            "Vec" | "VecDeque" | "HashSet" | "BTreeSet" | "IndexSet" | "[]" | "SmallVec"
            | "LinkedList" | "BinaryHeap" | "Array" | "FxHashSet" | "AHashSet" | "ArrayVec"
            | "ThinVec" => Basic::List(first()),
            "HashMap" | "BTreeMap" | "IndexMap" | "DashMap" | "FxHashMap" | "AHashMap" | "Map" => {
                Basic::Map(ty.args.get(1).cloned().unwrap_or_default())
            }
            "()" if ty.args.is_empty() => v(json!({"nullable": true})),
            "()" => Basic::Tuple(ty.args.clone()),
            "" | "fn" | "!" | "?" | "{}" => Basic::Unknown,
            _ => Basic::Named,
        }
    }

    fn shape(&self, p: &Program, d: &TypeDecl) -> Shape {
        if d.kind == Kind::Alias {
            return d.tuple.first().cloned().map_or(Shape::Unknown, Shape::Same);
        }
        // Written by hand: what comes out is not in the declaration.
        let by_hand = p.types.get(&d.name).is_some_and(|all| {
            all.iter()
                .any(|t| t.kind == Kind::Open && t.extends(&["Serialize", "Serializer"]))
        });
        if by_hand || d.kind == Kind::Open {
            return Shape::Unknown;
        }
        let set = Settings::of(&d.attrs);
        match d.kind {
            Kind::Enum => enumeration(d, &set),
            _ if !d.fields.is_empty() => {
                if set.has("transparent") {
                    return Shape::Same(d.fields[0].ty.clone());
                }
                let mut all = properties(&d.fields, &set);
                // In the documents of poem-openapi such a field only may be missing.
                if derives(d, "Object") {
                    for prop in &mut all {
                        prop.more.shift_remove("nullable");
                    }
                }
                Shape::Object(all)
            }
            _ => match d.tuple.len() {
                0 if d.src.is_empty() => Shape::Object(Vec::new()),
                1 => Shape::Same(d.tuple[0].clone()),
                _ => Shape::Same(Ty::new("()", d.tuple.clone())),
            },
        }
    }

    fn type_of(&self, _: &Program, x: &X) -> Option<Ty> {
        // `x.parse::<T>()`, `from_str::<T>(..)`, `T::from(..)` and collections.
        match &x.e {
            E::Call(f, _) => match &f.e {
                // What Gotham took apart for the handler: `Trip::borrow_from(&state)`.
                E::Name(parts, _)
                    if matches!(
                        parts.last().map(|n| &**n),
                        Some("borrow_from" | "take_from")
                    ) =>
                {
                    let owner = parts.len().checked_sub(2).and_then(|i| parts.get(i))?;
                    Some(Ty::new(owner, Vec::new()))
                }
                E::Dot(_, name, gens) if !gens.is_empty() && &**name != "collect" => {
                    gens.first().cloned()
                }
                E::Name(parts, _) if parts.last().is_some_and(|n| &**n == "now") => {
                    Some(Ty::new("DateTime", Vec::new()))
                }
                E::Name(parts, _) if parts.last().is_some_and(|n| &**n == "new_v4") => {
                    Some(Ty::new("Uuid", Vec::new()))
                }
                E::Dot(_, name, _)
                    if matches!(&**name, "to_string" | "to_owned" | "to_rfc3339") =>
                {
                    Some(Ty::new("String", Vec::new()))
                }
                E::Dot(_, name, _) if matches!(&**name, "len" | "count") => {
                    Some(Ty::new("usize", Vec::new()))
                }
                _ => None,
            },
            _ => None,
        }
    }

    fn method_type(&self, owner: &Ty, name: &str) -> Option<Ty> {
        // Files that were sent, as the frameworks hold them.
        let of = match (owner.name.as_str(), name) {
            ("Request", "file" | "first_file") => "FilePart",
            ("TempFile" | "FilePart" | "Upload" | "NamedTempFile", "size") => "u64",
            (
                "TempFile" | "FilePart" | "Upload" | "NamedTempFile",
                "file_name" | "name" | "raw_name" | "content_type",
            ) => "String",
            ("Request", "param") => "String",
            // The claims of loco's login.
            ("JWT" | "JWTWithUser", "claims") => "UserClaims",
            ("UserClaims", "pid") => "String",
            ("String" | "str", "trim" | "to_lowercase" | "to_uppercase" | "as_str" | "replace") => {
                "String"
            }
            (
                _,
                "is_empty" | "is_some" | "is_none" | "is_ok" | "is_err" | "contains"
                | "contains_key",
            ) => "bool",
            _ => return None,
        };
        Some(Ty::new(of, Vec::new()))
    }

    fn strict(&self) -> bool {
        true
    }

    fn result<'t>(&self, ty: &'t Ty) -> &'t Ty {
        ty.inside(&["Result", "Option", "ApiResult", "AppResult"])
    }
}

/// The keys of `#[serde(..)]` and the attributes that follow it.
pub(crate) struct Settings {
    all: Vec<(String, Rc<[Tok]>)>,
}

impl Settings {
    pub fn of(attrs: &[Attr]) -> Self {
        Self::from(
            attrs,
            &[
                "serde",
                "oai",
                "schema",
                "salvo",
                "multipart",
                "field",
                "gotham",
            ],
        )
    }

    pub fn from(attrs: &[Attr], names: &[&str]) -> Self {
        let mut all = Vec::new();
        for a in attrs.iter().filter(|a| names.contains(&a.last())) {
            pairs(&a.args, &mut all);
        }
        Self { all }
    }

    pub fn has(&self, key: &str) -> bool {
        self.all.iter().any(|(k, _)| k == key)
    }

    pub fn toks(&self, key: &str) -> Option<&[Tok]> {
        self.all.iter().find(|(k, _)| k == key).map(|(_, v)| &**v)
    }

    pub fn text(&self, key: &str) -> Option<&str> {
        self.toks(key)?.first()?.text()
    }

    pub fn number(&self, key: &str) -> Option<i64> {
        let t = self.toks(key)?.first()?;
        t.s.replace('_', "").parse().ok()
    }
}

/// `key = value`, `key(..)` and `key` between commas.
pub(crate) fn pairs(args: &[Tok], out: &mut Vec<(String, Rc<[Tok]>)>) {
    for part in split(args, ",") {
        let Some(key) = part[0].id() else { continue };
        match part.get(1) {
            Some(t) if t.is("=") => out.push((key.to_owned(), Rc::from(&part[2..]))),
            Some(g) if g.k == K::G => {
                // `rename(serialize = "x")` and `schema(rename = "x")`
                let given = g.kids().iter().position(|t| t.is("serialize"));
                match given {
                    Some(at) => {
                        let value = &g.kids()[(at + 2).min(g.kids().len())..];
                        out.push((key.to_owned(), Rc::from(value)));
                    }
                    None => {
                        out.push((key.to_owned(), Rc::from(g.kids())));
                        if matches!(key, "schema" | "serde") {
                            pairs(g.kids(), out);
                        }
                    }
                }
            }
            _ => out.push((key.to_owned(), Rc::from(&[][..]))),
        }
    }
}

/// A name in the style serde is told to use.
pub(crate) fn renamed(name: &str, rule: Option<&str>) -> String {
    let name = name.strip_prefix("r#").unwrap_or(name);
    let Some(rule) = rule else {
        return name.to_owned();
    };
    let mut words: Vec<String> = Vec::new();
    for part in name.split('_').filter(|p| !p.is_empty()) {
        let mut word = String::new();
        for c in part.chars() {
            let starts = c.is_uppercase() && word.chars().last().is_some_and(char::is_lowercase);
            let single = c.is_uppercase() && word.len() == 1;
            if starts || single {
                words.push(std::mem::take(&mut word));
            }
            word.push(c);
        }
        words.push(word);
    }
    let low: Vec<String> = words.iter().map(|w| w.to_lowercase()).collect();
    let title = |w: &String| {
        let mut c = w.chars();
        c.next()
            .map(|f| f.to_uppercase().collect::<String>() + c.as_str())
            .unwrap_or_default()
    };
    match rule {
        "camelCase" => low
            .iter()
            .enumerate()
            .map(|(i, w)| if i == 0 { w.clone() } else { title(w) })
            .collect(),
        "PascalCase" => low.iter().map(title).collect(),
        "snake_case" => low.join("_"),
        "SCREAMING_SNAKE_CASE" => low.join("_").to_uppercase(),
        "kebab-case" => low.join("-"),
        "SCREAMING-KEBAB-CASE" => low.join("-").to_uppercase(),
        "lowercase" => name.to_lowercase(),
        "UPPERCASE" => name.to_uppercase(),
        _ => name.to_owned(),
    }
}

fn properties(fields: &[Field], set: &Settings) -> Vec<Prop> {
    let rule = set.text("rename_all");
    fields
        .iter()
        .filter_map(|f| {
            let own = Settings::of(&f.attrs);
            if own.has("skip") || own.has("skip_serializing") && own.has("skip_deserializing") {
                return None;
            }
            let name = own
                .text("rename")
                .or_else(|| own.text("field_name"))
                .or_else(|| own.text("name"))
                .map_or_else(|| renamed(&f.name, rule), str::to_owned);
            let optional = f.ty.is(&["Option", "MaybeUndefined"])
                || own.has("default")
                || own.has("skip_serializing_if")
                || own.has("skip_serializing")
                || set.has("default");
            let mut prop = Prop::new(&name, f.ty.clone(), !optional);
            prop.flat = own.has("flatten");
            prop.doc = f.doc.as_deref().map(str::to_owned);
            prop.more = limits(&f.attrs, &f.ty);
            if f.ty.is(&["Option"]) && !own.has("skip_serializing_if") {
                prop.more.insert("nullable".to_owned(), json!(true));
            }
            if let Some(to) = own.text("into").or_else(|| own.text("value_type")) {
                prop.of = Of::Ty(Ty::new(to, Vec::new()));
            }
            Some(prop)
        })
        .collect()
}

/// Limits set by `validator`, `garde` and `poem-openapi`.
fn limits(attrs: &[Attr], ty: &Ty) -> Map<String, Value> {
    let mut out = Map::new();
    let set = Settings::from(attrs, &["validate", "garde", "oai"]);
    let list = ty
        .inside(&["Option"])
        .is(&["Vec", "HashSet", "BTreeSet", "[]"]);
    let (min, max) = if list {
        ("minItems", "maxItems")
    } else {
        ("minLength", "maxLength")
    };
    let mut inner = Vec::new();
    for key in ["length", "range"] {
        let Some(toks) = set.toks(key) else { continue };
        inner.clear();
        pairs(toks, &mut inner);
        for (name, value) in &inner {
            let Some(n) = value.first().and_then(|t| t.s.parse::<i64>().ok()) else {
                continue;
            };
            let word = match (key, name.as_str()) {
                ("length", "min") => min,
                ("length", "max") => max,
                (_, "min") => "minimum",
                (_, "max") => "maximum",
                _ => continue,
            };
            out.insert(word.to_owned(), json!(n));
        }
    }
    for (key, word) in [("min_length", "minLength"), ("max_length", "maxLength")] {
        if let Some(n) = set.number(key) {
            out.insert(word.to_owned(), json!(n));
        }
    }
    for (key, format) in [("email", "email"), ("url", "uri")] {
        if set.has(key) {
            out.insert("format".to_owned(), json!(format));
        }
    }
    out
}

fn enumeration(d: &TypeDecl, set: &Settings) -> Shape {
    let rule = set.text("rename_all");
    let mut plain = Vec::new();
    let mut other = Vec::new();
    // `#[repr(u8)]` with `Serialize_repr` gives numbers.
    let numbers = d
        .attrs
        .iter()
        .any(|a| a.last() == "derive" && a.args.iter().any(|t| t.is("Serialize_repr")));
    if numbers {
        let all: Vec<i64> = d
            .variants
            .iter()
            .filter_map(|v| match v.value.as_ref().map(|x| &x.e) {
                Some(E::Num(n)) => Some(*n),
                _ => None,
            })
            .collect();
        return Shape::Value(json!({"type": "integer", "enum": all}));
    }
    let tag = set.text("tag").or_else(|| set.text("discriminator_name"));
    let union = d
        .attrs
        .iter()
        .any(|a| a.last() == "derive" && a.args.iter().any(|t| t.is("Union")));
    let untagged = set.has("untagged") || (union && tag.is_none());
    for v in &d.variants {
        let own = Settings::of(&v.attrs);
        if own.has("skip") {
            continue;
        }
        let name = own
            .text("rename")
            .or_else(|| own.text("mapping"))
            .map_or_else(|| renamed(&v.name, rule), str::to_owned);
        if untagged || own.has("untagged") {
            other.push(content(v, &own).unwrap_or(Shape::Value(json!({"nullable": true}))));
            continue;
        }
        let Some(tag) = tag else {
            match content(v, &own) {
                None => plain.push(name),
                Some(shape) => other.push(Shape::Object(vec![held(&name, shape)])),
            }
            continue;
        };
        let mut props = vec![held(tag, Shape::Texts(vec![name]))];
        match (set.text("content"), content(v, &own)) {
            (_, None) => {}
            (Some(key), Some(shape)) => props.push(held(key, shape)),
            (None, Some(Shape::Object(more))) => props.extend(more),
            (None, Some(Shape::Same(ty))) => {
                let mut prop = Prop::new("value", ty, true);
                prop.flat = true;
                props.push(prop);
            }
            (None, Some(_)) => {}
        }
        other.push(Shape::Object(props));
    }
    if other.is_empty() {
        return Shape::Texts(plain);
    }
    if !plain.is_empty() {
        other.insert(0, Shape::Texts(plain));
    }
    Shape::Any(other)
}

fn held(name: &str, shape: Shape) -> Prop {
    let mut prop = Prop::new(name, Ty::default(), true);
    prop.of = Of::Shape(shape);
    prop
}

/// What a variant carries; nothing for a plain one.
fn content(v: &Variant, own: &Settings) -> Option<Shape> {
    if !v.fields.is_empty() {
        return Some(Shape::Object(properties(&v.fields, own)));
    }
    match v.tuple.len() {
        0 => None,
        1 => Some(Shape::Same(v.tuple[0].clone())),
        _ => Some(Shape::Same(Ty::new("()", v.tuple.clone()))),
    }
}

#[cfg(test)]
mod tests {
    use super::super::items::add_file;
    use super::*;
    use crate::langs::tokens::out::Sink;

    fn schema(src: &str, name: &str) -> (Value, Value) {
        let mut p = Program::default();
        add_file(&mut p, "src/a.rs", src);
        let mut sink = Sink::new(&p, &Rust);
        let v = sink.schema(&Ty::new(name, Vec::new()), 0);
        let own = sink
            .found
            .components
            .schemas
            .get(name)
            .cloned()
            .unwrap_or_default();
        (v, own)
    }

    #[test]
    fn names_follow_the_rule() {
        for (name, rule, want) in [
            ("first_name", "camelCase", "firstName"),
            ("InProgress", "snake_case", "in_progress"),
            ("InProgress", "SCREAMING_SNAKE_CASE", "IN_PROGRESS"),
            ("InProgress", "kebab-case", "in-progress"),
            ("InProgress", "lowercase", "inprogress"),
            ("first_name", "PascalCase", "FirstName"),
        ] {
            assert_eq!(renamed(name, Some(rule)), want);
        }
    }

    #[test]
    fn a_struct_with_serde_attributes() {
        let (v, own) = schema(
            "#[derive(Serialize)] #[serde(rename_all = \"camelCase\")]
             struct Order { order_id: u32, #[serde(rename = \"T\")] total: Option<f64>,
               #[serde(skip)] secret: String, #[serde(flatten)] base: Base, lines: Vec<Line> }
             struct Base { owner: String }
             struct Line(String);",
            "Order",
        );
        assert_eq!(v["$ref"], "#/components/schemas/Order");
        let props = own["properties"].as_object().expect("properties");
        let mut names: Vec<&str> = props.keys().map(String::as_str).collect();
        names.sort_unstable();
        assert_eq!(names, ["T", "lines", "orderId", "owner"]);
        assert_eq!(own["required"], json!(["orderId", "owner", "lines"]));
        assert_eq!(own["properties"]["lines"]["items"]["type"], "string");
    }

    #[test]
    fn enums_by_their_tag() {
        let (_, own) = schema(
            "#[serde(rename_all = \"lowercase\")] enum State { Open, Closed }",
            "State",
        );
        assert_eq!(own["enum"], json!(["open", "closed"]));
        let (_, own) = schema(
            "#[serde(tag = \"kind\")] enum Shape { Dot, Round { r: f64 }, Box(Side) }
             struct Side { a: u32 }",
            "Shape",
        );
        let all = own["anyOf"].as_array().expect("anyOf");
        assert_eq!(all.len(), 3);
        assert_eq!(all[1]["properties"]["kind"]["enum"], json!(["Round"]));
        assert!(all[2]["properties"].get("a").is_some());
    }

    #[test]
    fn an_alias_of_the_same_name_does_not_loop() {
        let (v, _) = schema(
            "type Value = std::collections::HashMap<String, u8>;",
            "Value",
        );
        assert_eq!(v["type"], "object");
    }
}
