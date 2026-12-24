//! PHP types, documentation comments and validation rules as schemas.

use std::collections::HashMap;
use std::rc::Rc;

use serde_json::{json, Map, Value};

use super::eloquent::{model, result, Tables, MODELS};
use super::items::{documented, written};
use crate::langs::tokens::lex::Tok;
use crate::langs::tokens::out::{Basic, Built, Lang, Prop, Shape};
use crate::langs::tokens::syn::{
    walk_all, Attr, Ex, Field, Func, Kind, Program, Ty, TypeDecl, E, X,
};
use crate::model;

#[derive(Default)]
pub(crate) struct Php {
    /// The tables the migrations of Laravel make.
    pub tables: Tables,
    /// The entity of each repository of Doctrine.
    pub repositories: HashMap<String, String>,
}

/// Any value; nothing in the program says more about it.
const ANY: &str = "\0any";
/// The repository Doctrine makes for the entity in its argument.
const REPOSITORY: &str = "\0repository";

impl Php {
    /// What the repositories of the program are for.
    pub fn read_repositories(&mut self, p: &Program) {
        let mut classes: Vec<_> = p.types.values().flatten().collect();
        classes.sort_by_key(|d| (d.file, d.line));
        for d in classes {
            // `#[ORM\Entity(repositoryClass: PlotRepository::class)]`
            for a in d.attrs.iter().filter(|a| a.last() == "Entity") {
                let class = a
                    .args
                    .iter()
                    .filter_map(Tok::id)
                    .find(|w| w.ends_with("Repository"));
                if let Some(class) = class.and_then(|c| c.rsplit('\\').next()) {
                    self.repositories
                        .insert(class.to_owned(), d.name.to_string());
                }
            }
            let words = [
                "ServiceEntityRepository",
                "EntityRepository",
                "DocumentRepository",
            ];
            if !p.is_a(&d.name, &words) {
                continue;
            }
            let doc = d.doc.as_deref().and_then(|t| t.split("Repository<").nth(1));
            let told = doc
                .and_then(|t| t.split('>').next())
                .map(|t| t.trim().to_owned());
            let handed = || {
                let made = p.method(&d.name, "__construct")?;
                let mut found = None;
                walk_all(&made.body(), &mut |x| {
                    if let E::Call(_, args) = &x.e {
                        let class = args.iter().find_map(|a| class_in(&a.v));
                        found = found.take().or(class.map(|t| t.name));
                    }
                });
                found
            };
            if let Some(of) = told.or_else(handed) {
                let of = of.rsplit('\\').next().unwrap_or(&of).to_owned();
                self.repositories.insert(d.name.to_string(), of);
            }
        }
    }
}

/// The class in `X::class`.
pub(super) fn class_in(x: &X) -> Option<Ty> {
    let E::Name(parts, _) = &x.e else { return None };
    match &parts[..] {
        [.., class, last] if &**last == "class" => Some(Ty::new(class, Vec::new())),
        _ => None,
    }
}

fn scalar(name: &str) -> Option<Value> {
    Some(match name.to_ascii_lowercase().as_str() {
        "int" | "integer" | "positive-int" | "non-negative-int" => json!({"type": "integer"}),
        "float" | "double" => json!({"type": "number"}),
        "string" | "stringable" | "non-empty-string" | "class-string" | "numeric-string" => {
            json!({"type": "string"})
        }
        "bool" | "boolean" | "true" | "false" => json!({"type": "boolean"}),
        "datetime" | "datetimeinterface" | "datetimeimmutable" | "carbon" | "carbonimmutable" => {
            json!({"type": "string", "format": "date-time"})
        }
        "uuid" | "uuidinterface" | "ulid" => json!({"type": "string", "format": "uuid"}),
        "uploadedfile" | "uploadedfileinterface" => json!({"type": "string", "format": "binary"}),
        _ => return None,
    })
}

impl Lang for Php {
    fn basic(&self, t: &Ty) -> Basic {
        let first = || t.args.first().cloned().unwrap_or_default();
        if let Some(v) = scalar(&t.name) {
            return Basic::Value(v);
        }
        match t.name.as_str() {
            ANY => Basic::Value(json!({})),
            "?" => Basic::Same(first()),
            "[]" => Basic::List(first()),
            "{}" => Basic::Map(first()),
            "Collection" | "ArrayCollection" | "LazyCollection" if !t.args.is_empty() => {
                Basic::List(first())
            }
            "|" => {
                let all: Option<Vec<Value>> = t.args.iter().map(|a| scalar(&a.name)).collect();
                all.map_or(Basic::Unknown, |all| Basic::Value(model::any_of(all)))
            }
            "" | "mixed" | "array" | "object" | "iterable" | "void" | "never" | "callable"
            | "stdClass" | "Collection" | "self" | "static" | "Closure" => Basic::Unknown,
            _ => Basic::Named,
        }
    }

    fn shape(&self, p: &Program, d: &TypeDecl) -> Shape {
        if d.kind == Kind::Enum {
            return cases(d);
        }
        if p.is_a(&d.name, MODELS) {
            return model(p, &self.tables, d);
        }
        let own_form = ["jsonSerialize", "toArray", "normalize"]
            .iter()
            .find_map(|m| p.method(&d.name, m));
        if let Some(f) = own_form {
            let resource = p.is_a(&d.name, RESOURCES);
            let of = if resource { shown_model(p, d) } else { None };
            let of =
                of.unwrap_or_else(|| Ty::new(if resource { ANY } else { &d.name }, Vec::new()));
            // `return parent::toArray($request);`
            let same = f.body().iter().any(|x| match &x.e {
                E::Return(Some(v)) => matches!(&v.e, E::Call(g, _) if g.path().is_some_and(|p| p.starts_with("parent."))),
                _ => false,
            });
            if same && resource {
                return if of.is(&[ANY]) {
                    Shape::Unknown
                } else {
                    Shape::Same(of)
                };
            }
            // Its own fields say more than `get_object_vars($this)`.
            let vars = f.src.iter().any(|t| t.is("get_object_vars"));
            if !vars {
                return Shape::Written(Rc::clone(f), Some((Rc::from("$this"), of)));
            }
        }
        if d.kind != Kind::Struct {
            return Shape::Unknown;
        }
        let mut props: Vec<Prop> = Vec::new();
        let mut above = Some(d);
        for _ in 0..5 {
            let Some(d) = above else { break };
            for f in &d.fields {
                let known = props.iter().any(|p| p.name == *f.name);
                if !known && shown(p, d, f) {
                    props.push(prop(p, d, f));
                }
            }
            let next = d.supers.iter().filter_map(|s| p.decl(&s.name, d.file));
            above = next.map(|d| &**d).find(|d| d.kind == Kind::Struct);
        }
        if props.is_empty() {
            return Shape::Unknown;
        }
        Shape::Object(props)
    }

    fn type_of(&self, p: &Program, x: &X) -> Option<Ty> {
        let E::Call(f, args) = &x.e else { return None };
        if let Some(ty) = result(p, x) {
            return Some(ty);
        }
        let text = || Some(Ty::new("string", Vec::new()));
        match &f.e {
            E::Name(parts, _) => match &*parts[parts.len() - 1] {
                "strtoupper" | "strtolower" | "trim" | "ltrim" | "rtrim" | "sprintf"
                | "implode" | "join" | "date" | "gmdate" | "substr" | "mb_substr"
                | "json_encode" | "uniqid" | "bin2hex" | "str_replace" | "preg_replace"
                | "ucfirst" | "ucwords" | "lcfirst" | "md5" | "sha1" | "hash" | "strrev"
                | "str_repeat" | "str_pad" | "nl2br" | "number_format" | "basename" | "dirname"
                | "file_get_contents" | "htmlspecialchars" | "strip_tags" | "strval"
                | "base64_encode" | "urlencode" | "rawurlencode" | "mb_strtoupper"
                | "mb_strtolower" | "__" | "trans" | "route" | "url" | "asset" | "gettype"
                | "get_class" | "phpversion" => text(),
                "count" | "sizeof" | "intval" | "time" | "strlen" | "mb_strlen"
                | "substr_count" | "random_int" | "rand" | "mt_rand" | "crc32" | "filesize"
                | "intdiv" | "ord" | "strtotime" | "memory_get_usage" => {
                    Some(Ty::new("int", Vec::new()))
                }
                "floatval" | "round" | "microtime" | "sqrt" | "floor" | "ceil" => {
                    Some(Ty::new("float", Vec::new()))
                }
                "boolval" | "in_array" | "isset" | "empty" | "is_null" | "is_array"
                | "is_numeric" | "is_string" | "is_int" | "file_exists" | "array_key_exists"
                | "str_contains" | "str_starts_with" | "str_ends_with" | "checkdate"
                | "preg_match" => Some(Ty::new("bool", Vec::new())),
                "now" => Some(Ty::new("DateTime", Vec::new())),
                _ => {
                    let [.., owner, name] = &parts[..] else {
                        return None;
                    };
                    if !p.is_a(owner, RESOURCES) || p.method(owner, name).is_some() {
                        return None;
                    }
                    let own = Ty::new(owner, Vec::new());
                    match &**name {
                        "make" => Some(own),
                        "collection" => Some(Ty::new("[]", vec![own])),
                        _ => None,
                    }
                }
            },
            E::Dot(Some(_), name, _) => match &**name {
                "format" | "toDateString" | "toDateTimeString" | "toIso8601String"
                | "toISOString" | "toRfc3339String" | "diffForHumans" | "plainTextToken" => text(),
                "getTimestamp" => Some(Ty::new("int", Vec::new())),
                "exists" => Some(Ty::new("bool", Vec::new())),
                "getRepository" => Some(Ty::new(REPOSITORY, vec![class_in(&args.first()?.v)?])),
                // `$manager->find(Plot::class, $id)`
                "find" if args.len() > 1 => Some(Ty::new("?", vec![class_in(&args[0].v)?])),
                _ => None,
            },
            _ => None,
        }
    }

    fn nullable(&self, p: &Program, d: &TypeDecl, name: &str) -> bool {
        let field = |name: &str| d.fields.iter().find(|f| *f.name == *name);
        if let Some(f) = field(name) {
            return may_be_null(f, None);
        }
        let Some(g) = p.method(&d.name, name) else {
            return false;
        };
        let bare = ["get", "is", "has"]
            .iter()
            .find_map(|w| name.strip_prefix(w))
            .unwrap_or(name);
        let mut bare = bare.to_owned();
        if let Some(first) = bare.get_mut(0..1) {
            first.make_ascii_lowercase();
        }
        match field(&bare) {
            Some(f) => may_be_null(f, Some(g)),
            None => g.ret.as_ref().is_some_and(|t| t.is(&["?"])),
        }
    }

    fn result<'t>(&self, ty: &'t Ty) -> &'t Ty {
        ty.inside(&["?"])
    }

    fn unsaid(&self) -> bool {
        true
    }

    fn method_type(&self, owner: &Ty, name: &str) -> Option<Ty> {
        // Methods that give the object back.
        const SAME: &[&str] = &[
            "fill",
            "forceFill",
            "refresh",
            "fresh",
            "load",
            "loadMissing",
            "loadCount",
            "makeVisible",
            "makeHidden",
            "replicate",
        ];
        let of = match self.repositories.get(&owner.name) {
            Some(of) => Some(Ty::new(of, Vec::new())),
            None => owner
                .args
                .first()
                .filter(|_| owner.is(&[REPOSITORY]))
                .cloned(),
        };
        if let Some(of) = of {
            return match name {
                "find" | "findOneBy" => Some(Ty::new("?", vec![of])),
                "findAll" | "findBy" => Some(Ty::new("[]", vec![of])),
                "count" => Some(Ty::new("int", Vec::new())),
                _ if name.starts_with("findOneBy") => Some(Ty::new("?", vec![of])),
                _ if name.starts_with("findBy") => Some(Ty::new("[]", vec![of])),
                _ => None,
            };
        }
        match name {
            _ if SAME.contains(&name) => Some(owner.clone()),
            "getClientOriginalName"
            | "getClientFilename"
            | "getClientMimeType"
            | "getClientMediaType"
            | "getClientOriginalExtension"
            | "getMimeType"
            | "extension"
            | "hashName" => Some(Ty::new("string", Vec::new())),
            "getSize" => Some(Ty::new("int", Vec::new())),
            _ => None,
        }
    }

    fn built(&self, x: &X) -> Option<Built> {
        let E::Call(f, args) = &x.e else { return None };
        let arg = |i: usize| args.get(i).map(|a| Rc::clone(&a.v));
        let text = || Built::Value(json!({"type": "array", "items": {"type": "string"}}));
        match &f.e {
            E::Name(parts, _) => {
                let [name] = &parts[..] else { return None };
                Some(match &**name {
                    "array_fill" => Built::Items(arg(2)?),
                    "array_map" => match &args.first()?.v.e {
                        E::Fun(g) => Built::Mapped(arg(1)?, Rc::clone(g)),
                        _ => return None,
                    },
                    "array_merge" | "array_replace" => {
                        Built::Joined(args.iter().map(|a| Rc::clone(&a.v)).collect())
                    }
                    "array_values"
                    | "array_filter"
                    | "array_slice"
                    | "array_reverse"
                    | "array_unique"
                    | "iterator_to_array"
                    | "collect"
                    | "array_pad"
                    | "min"
                    | "max"
                    | "abs"
                    | "array_diff_key"
                    | "array_intersect_key" => Built::Same(arg(0)?),
                    "current" | "reset" | "end" | "array_shift" | "array_pop" => {
                        Built::Element(arg(0)?)
                    }
                    "explode" | "str_split" | "file" => text(),
                    "range" => Built::Value(json!({"type": "array", "items": {"type": "integer"}})),
                    "json_decode" | "array_sum" => Built::Value(json!({})),
                    "array_keys" => Built::Value(json!({"type": "array", "items": {}})),
                    "compact" => {
                        let all = args.iter().filter_map(|a| match &a.v.e {
                            E::Str(s) => {
                                let e =
                                    E::Name(vec![Rc::from(format!("${s}").as_str())], Vec::new());
                                Some((Rc::clone(&a.v), Rc::new(Ex { e, line: a.v.line })))
                            }
                            _ => None,
                        });
                        let e = E::Map(all.collect());
                        Built::Same(Rc::new(Ex { e, line: x.line }))
                    }
                    _ => return None,
                })
            }
            E::Dot(Some(on), name, _) => {
                let this = matches!(&on.e, E::Name(parts, _) if &*parts[0] == "$this");
                match (&**name, args.first().map(|a| &a.v.e)) {
                    (
                        "when" | "whenNotNull" | "whenLoaded" | "whenHas" | "whenCounted"
                        | "mergeWhen" | "whenPivotLoaded",
                        _,
                    ) if this => Some(Built::Maybe(
                        arg(1).or_else(|| arg(0).filter(|_| &**name == "whenNotNull")),
                    )),
                    ("merge", _) if this => Some(Built::Same(arg(0)?)),
                    ("map", Some(E::Fun(g))) => Some(Built::Mapped(Rc::clone(on), Rc::clone(g))),
                    (
                        "filter" | "values" | "sortBy" | "sortByDesc" | "take" | "unique"
                        | "reverse" | "toArray" | "jsonSerialize" | "all" | "each" | "getArrayCopy",
                        _,
                    ) => Some(Built::Same(Rc::clone(on))),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

/// What a class extends that shapes a model of Laravel.
pub(super) const RESOURCES: &[&str] = &["JsonResource", "ResourceCollection", "Resource"];

/// The model a resource class is about: `@mixin Album`, or by its name.
fn shown_model(p: &Program, d: &TypeDecl) -> Option<Ty> {
    let doc = d
        .doc
        .as_deref()
        .and_then(|t| t.split("@mixin").nth(1))
        .and_then(written);
    let by_name = || {
        d.name
            .strip_suffix("Resource")
            .map(|n| Ty::new(n, Vec::new()))
    };
    doc.or_else(by_name)
        .filter(|t| p.is_a(&t.name, MODELS) && p.types.contains_key(&*t.name))
}

fn cases(d: &TypeDecl) -> Shape {
    let mut numbers = Vec::new();
    let mut texts = Vec::new();
    for v in &d.variants {
        match v.value.as_ref().map(|x| &x.e) {
            Some(E::Num(n)) => numbers.push(*n),
            Some(E::Str(s)) => texts.push(s.to_string()),
            _ => texts.push(v.name.to_string()),
        }
    }
    if texts.is_empty() && !numbers.is_empty() {
        return Shape::Value(json!({"type": "integer", "enum": numbers}));
    }
    Shape::Texts(texts)
}

/// Whether a property leaves the class: it is public or has a getter.
fn shown(p: &Program, d: &TypeDecl, f: &Field) -> bool {
    let is = |m: &str| f.mods.iter().any(|x| &**x == m);
    let hidden = f
        .attrs
        .iter()
        .any(|a| matches!(a.last(), "Ignore" | "Exclude" | "Hidden"));
    if is("static") || hidden {
        return false;
    }
    if !is("private") && !is("protected") {
        return true;
    }
    getter(p, d, &f.name).is_some()
}

/// `getTitle` of `title`.
fn getter<'p>(p: &'p Program, d: &TypeDecl, name: &str) -> Option<&'p Func> {
    let mut name = name.to_owned();
    if let Some(first) = name.get_mut(0..1) {
        first.make_ascii_uppercase();
    }
    ["get", "is", "has"]
        .iter()
        .find_map(|w| p.method(&d.name, &format!("{w}{name}")))
        .map(|f| &**f)
}

/// Whether a property can be null. In an entity most types allow null only for
/// objects that are not saved yet, so there the column counts.
fn may_be_null(f: &Field, getter: Option<&Func>) -> bool {
    let columns: Vec<&Attr> = f
        .attrs
        .iter()
        .filter(|a| matches!(a.last(), "Column" | "JoinColumn" | "Id"))
        .collect();
    if !columns.is_empty() {
        return columns.iter().any(|a| {
            let is = |i: usize, word: &str| a.args.get(i).is_some_and(|t| t.is(word));
            (0..a.args.len()).any(|i| is(i, "nullable") && is(i + 1, ":") && is(i + 2, "true"))
        });
    }
    let doc = f.doc.as_deref().unwrap_or("");
    if doc.contains("Column(") {
        return doc.replace(' ', "").contains("nullable=true");
    }
    getter
        .and_then(|g| g.ret.as_ref())
        .unwrap_or(&f.ty)
        .is(&["?"])
}

fn prop(p: &Program, d: &TypeDecl, f: &Field) -> Prop {
    let ty = documented(&f.ty, f.doc.as_deref());
    let sure = f.default.is_none() && !ty.is(&["?"]) && !ty.name.is_empty();
    let named = f
        .attrs
        .iter()
        .find(|a| a.last() == "SerializedName")
        .and_then(|a: &Attr| a.args.iter().find_map(Tok::text));
    let mut out = Prop::new(named.unwrap_or(&f.name), ty, sure);
    if may_be_null(f, getter(p, d, &f.name)) {
        out.more.insert("nullable".to_owned(), json!(true));
    }
    out
}

/// `@property int $id` of a model.
pub(super) fn properties(d: &TypeDecl) -> Vec<Prop> {
    let doc = d.doc.as_deref().unwrap_or("");
    doc.lines()
        .filter_map(|line| {
            let line = line.trim().trim_start_matches('*').trim_start();
            let rest = line
                .strip_prefix("@property-read ")
                .or_else(|| line.strip_prefix("@property "))?;
            let ty = written(rest.trim_start())?;
            let name = rest.split('$').nth(1)?;
            let name = name.split_whitespace().next()?;
            let sure = !ty.is(&["?"]);
            let mut out = Prop::new(name, ty, sure);
            if !sure {
                out.more.insert("nullable".to_owned(), json!(true));
            }
            Some(out)
        })
        .collect()
}

/// One field of a set of validation rules.
pub(super) struct Rule {
    pub name: String,
    pub schema: Value,
    pub required: bool,
    pub file: bool,
}

/// `required|string|max:10` or the same as a list of texts.
pub(super) fn rule(name: &str, all: &[String]) -> Rule {
    let mut map = Map::new();
    let mut required = false;
    let mut file = false;
    let mut set = |k: &str, v: Value| {
        map.entry(k.to_owned()).or_insert(v);
    };
    let mut limits: Vec<(&str, &str)> = Vec::new();
    for one in all {
        let (word, arg) = one.split_once(':').unwrap_or((one, ""));
        match word.trim() {
            "required" => required = true,
            "string" | "alpha" | "alpha_num" | "alpha_dash" | "regex" | "ip" | "json" => {
                set("type", json!("string"));
            }
            "integer" | "int" | "digits" => set("type", json!("integer")),
            "numeric" | "decimal" => set("type", json!("number")),
            "boolean" | "bool" | "accepted" => set("type", json!("boolean")),
            "array" | "list" => set("type", json!("array")),
            "email" => {
                set("type", json!("string"));
                set("format", json!("email"));
            }
            "url" | "active_url" => {
                set("type", json!("string"));
                set("format", json!("uri"));
            }
            "uuid" => {
                set("type", json!("string"));
                set("format", json!("uuid"));
            }
            "date" => {
                set("type", json!("string"));
                set("format", json!("date-time"));
            }
            "date_format" => set("type", json!("string")),
            "file" | "image" | "mimes" | "mimetypes" => {
                file = true;
                set("type", json!("string"));
                set("format", json!("binary"));
            }
            "nullable" => set("nullable", json!(true)),
            "in" => {
                let all: Vec<&str> = arg.split(',').map(|s| s.trim_matches('"')).collect();
                set("enum", json!(all));
            }
            "min" | "max" => limits.push((word, arg)),
            "between" => {
                if let Some((low, high)) = arg.split_once(',') {
                    limits.push(("min", low));
                    limits.push(("max", high));
                }
            }
            _ => {}
        }
    }
    let kind = map
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    for (word, arg) in limits {
        let Ok(n) = arg.trim().parse::<i64>() else {
            continue;
        };
        let key = match (kind.as_str(), word) {
            ("integer" | "number", "min") => "minimum",
            ("integer" | "number", _) => "maximum",
            ("array", "min") => "minItems",
            ("array", _) => "maxItems",
            ("string", "min") if !file => "minLength",
            ("string", _) if !file => "maxLength",
            _ => continue,
        };
        map.insert(key.to_owned(), json!(n));
    }
    if map.contains_key("enum") && kind.is_empty() {
        map.insert("type".to_owned(), json!("string"));
    }
    let schema = if map.contains_key("type") {
        Value::Object(map)
    } else {
        model::unknown_schema()
    };
    Rule {
        name: name.to_owned(),
        schema,
        required,
        file,
    }
}

/// Rules with dots in their names as nested objects and lists.
pub(super) fn nested(rules: Vec<Rule>) -> Value {
    let mut order: Vec<String> = Vec::new();
    let mut groups: Vec<(Option<Rule>, Vec<Rule>)> = Vec::new();
    for mut r in rules {
        let (first, rest) = match r.name.split_once('.') {
            Some((first, rest)) => (first.to_owned(), Some(rest.to_owned())),
            None => (r.name.clone(), None),
        };
        let at = order.iter().position(|n| *n == first).unwrap_or_else(|| {
            order.push(first);
            groups.push((None, Vec::new()));
            order.len() - 1
        });
        match rest {
            Some(rest) => {
                r.name = rest;
                groups[at].1.push(r);
            }
            None => groups[at].0 = Some(r),
        }
    }
    let mut props = Vec::new();
    let mut required = Vec::new();
    let mut items = None;
    for (name, (own, inner)) in order.into_iter().zip(groups) {
        let needed = own.as_ref().is_some_and(|r| r.required);
        let schema = if inner.is_empty() {
            match own.map(|r| r.schema) {
                // A list needs to say what is in it.
                Some(mut v) if v.get("type").and_then(Value::as_str) == Some("array") => {
                    v["items"] = model::unknown_schema();
                    v
                }
                Some(v) => v,
                None => model::unknown_schema(),
            }
        } else {
            nested(inner)
        };
        if name == "*" {
            items = Some(schema);
            continue;
        }
        if needed {
            required.push(name.clone());
        }
        props.push((name, schema));
    }
    match items {
        Some(items) => json!({"type": "array", "items": items}),
        None => model::object_schema(props, required),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_become_a_schema() {
        let one = |name: &str, all: &str| {
            let all: Vec<String> = all.split('|').map(str::to_owned).collect();
            rule(name, &all)
        };
        let v = nested(vec![
            one("title", "required|string|max:80"),
            one("tags", "array"),
            one("tags.*", "string"),
            one("lines", "required|array"),
            one("lines.*.amount", "required|integer|between:1,9"),
            one("kind", "in:a,b"),
        ]);
        assert_eq!(v["properties"]["title"]["maxLength"], 80);
        assert_eq!(v["properties"]["tags"]["items"]["type"], "string");
        let amount = &v["properties"]["lines"]["items"]["properties"]["amount"];
        assert_eq!(amount["maximum"], 9);
        assert_eq!(v["properties"]["kind"]["enum"][1], "b");
        assert_eq!(v["required"], json!(["title", "lines"]));
    }
}
