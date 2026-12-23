//! What Ruby classes look like as JSON: tables of Rails, Grape entities,
//! serializers and structs.

use std::rc::Rc;

use serde_json::json;

use super::parse::{ask, block_of, labelled, plain, Class, Ruby};
use crate::langs::tokens::out::{binary, Basic, Built, Lang, Of, Prop, Shape};
use crate::langs::tokens::syn::{Arg, Ex, Program, Ty, TypeDecl, E, X};

pub(super) struct RubyLang<'r>(pub &'r Ruby);

/// `post_comments` as `PostComments`, `admin/posts` as `Admin.Posts`.
pub(super) fn camel(name: &str) -> String {
    let word = |w: &str| {
        let mut chars = w.chars();
        let first = chars.next().map(|c| c.to_uppercase().collect::<String>());
        first.unwrap_or_default() + chars.as_str()
    };
    let part = |p: &str| p.split('_').map(word).collect::<String>();
    name.split('/').map(part).collect::<Vec<_>>().join(".")
}

pub(super) fn snake(name: &str) -> String {
    let mut out = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_uppercase() && i > 0 {
            out.push('_');
        }
        out.extend(c.to_lowercase());
    }
    out
}

const IRREGULAR: &[(&str, &str)] = &[
    ("people", "person"),
    ("children", "child"),
    ("men", "man"),
    ("women", "woman"),
    ("mice", "mouse"),
    ("oxen", "ox"),
    ("movies", "movie"),
    ("shoes", "shoe"),
    ("statuses", "status"),
    ("aliases", "alias"),
    ("buses", "bus"),
    ("indices", "index"),
    ("vertices", "vertex"),
    ("matrices", "matrix"),
    ("quizzes", "quiz"),
    ("databases", "database"),
    ("analyses", "analysis"),
    ("crises", "crisis"),
    ("lives", "life"),
    ("media", "medium"),
    ("data", "datum"),
];

const SAME: &[&str] = &[
    "news",
    "series",
    "species",
    "equipment",
    "information",
    "rice",
    "money",
    "fish",
    "sheep",
    "jeans",
    "police",
];

/// The singular of a word the way Rails finds it.
pub(super) fn singular(word: &str) -> String {
    let (head, last) = word.rsplit_once('_').map_or(("", word), |(h, l)| (h, l));
    let whole = |one: &str| {
        if head.is_empty() {
            one.to_owned()
        } else {
            format!("{head}_{one}")
        }
    };
    if SAME.contains(&last) {
        return word.to_owned();
    }
    if let Some((_, one)) = IRREGULAR.iter().find(|(many, _)| *many == last) {
        return whole(one);
    }
    if let Some(stem) = last.strip_suffix("ies").filter(|s| s.len() > 1) {
        return whole(&format!("{stem}y"));
    }
    if let Some(stem) = last.strip_suffix("ves").filter(|s| s.ends_with(['l', 'r'])) {
        return whole(&format!("{stem}f"));
    }
    for end in ["sses", "xes", "ches", "shes"] {
        if last.ends_with(end) {
            return whole(&last[..last.len() - 2]);
        }
    }
    match last.strip_suffix('s') {
        Some(stem) if !last.ends_with("ss") && !last.ends_with("us") => whole(stem),
        _ => word.to_owned(),
    }
}

pub(crate) fn plural(word: &str) -> String {
    let (head, last) = word.rsplit_once('_').map_or(("", word), |(h, l)| (h, l));
    let whole = |all: &str| {
        if head.is_empty() {
            all.to_owned()
        } else {
            format!("{head}_{all}")
        }
    };
    if SAME.contains(&last) {
        return word.to_owned();
    }
    if let Some((many, _)) = IRREGULAR.iter().find(|(_, one)| *one == last) {
        return whole(many);
    }
    let vowel = last
        .chars()
        .rev()
        .nth(1)
        .is_some_and(|c| "aeiou".contains(c));
    if let Some(stem) = last.strip_suffix('y').filter(|_| !vowel) {
        return whole(&format!("{stem}ies"));
    }
    if last.ends_with('s') && !last.ends_with("ss") {
        return word.to_owned();
    }
    if ["ss", "x", "ch", "sh"].iter().any(|e| last.ends_with(e)) {
        return whole(&format!("{last}es"));
    }
    whole(&format!("{last}s"))
}

const MODELS: &[&str] = &["ApplicationRecord", "ActiveRecord.Base"];

/// Calls that give one record of a model.
const ONE: &[&str] = &[
    "find",
    "find_by",
    "find_by!",
    "new",
    "create",
    "create!",
    "first",
    "first!",
    "last",
    "last!",
    "take",
    "find_or_create_by",
    "find_or_create_by!",
    "find_or_initialize_by",
    "build",
    "sample",
];

/// Calls that give some of the records.
const SOME: &[&str] = &[
    "all",
    "where",
    "order",
    "limit",
    "offset",
    "includes",
    "joins",
    "preload",
    "eager_load",
    "page",
    "per",
    "recent",
    "published",
    "reorder",
    "distinct",
    "not",
    "select",
    "reject",
    "sort_by",
    "to_a",
    "with_attached_image",
    "none",
    "active",
    "reverse",
    "rewhere",
    "left_joins",
    "paginate",
];

impl RubyLang<'_> {
    fn ty(name: &str) -> Ty {
        Ty::new(name, Vec::new())
    }

    fn list(of: Ty) -> Ty {
        Ty::new("[]", vec![of])
    }

    /// The table of a model, as it stands in `db/schema.rb`.
    fn table(&self, model: &str) -> Option<&Rc<TypeDecl>> {
        let last = model.rsplit('.').next().unwrap_or(model);
        self.0
            .p
            .types
            .get(self.0.plural(&snake(last)).as_str())?
            .first()
    }

    fn model(&self, name: &str) -> bool {
        self.0.p.is_a(name, MODELS) && self.0.p.types.contains_key(name)
    }

    /// The type of `name` on a value of a known type.
    fn member(&self, owner: &Ty, name: &str) -> Option<Ty> {
        if owner.is(&["[]"]) {
            let of = owner.arg(0)?;
            if ONE.contains(&name) {
                return Some(of.clone());
            }
            if SOME.contains(&name) {
                return Some(owner.clone());
            }
            return Self::by_name(name);
        }
        if matches!(name, "reload" | "tap" | "as_json" | "decorate") {
            return Some(owner.clone());
        }
        let column = self
            .table(&owner.name)
            .and_then(|t| t.fields.iter().find(|f| *f.name == *name))
            .map(|f| f.ty.clone());
        column
            .or_else(|| self.linked(name))
            .or_else(|| Self::by_name(name))
    }

    /// `user.posts` when there is a model for posts.
    fn linked(&self, name: &str) -> Option<Ty> {
        let one = self.0.singular(name);
        let model = self.0.class(&camel(&one), "")?.name.clone();
        if !self.model(&model) {
            return None;
        }
        Some(if one == name {
            Self::ty(&model)
        } else {
            Self::list(Self::ty(&model))
        })
    }

    /// What some methods give whatever they are called on.
    fn by_name(name: &str) -> Option<Ty> {
        Some(Self::ty(match name {
            "to_i" | "count" | "size" | "length" => "integer",
            "to_f" => "float",
            "message" | "to_s" | "strip" | "upcase" | "downcase" | "capitalize" | "strftime"
            | "iso8601" | "titleize" | "hex" | "uuid" | "full_messages_for" => "string",
            "full_messages" => return Some(Self::list(Self::ty("string"))),
            _ if name.ends_with('?') => "boolean",
            _ => return None,
        }))
    }

    /// How the usual methods of hashes and lists put a value together.
    fn made(x: &X) -> Option<Built> {
        const SAME: &[&str] = &[
            "to_h",
            "to_a",
            "symbolize_keys",
            "deep_symbolize_keys",
            "stringify_keys",
            "freeze",
            "dup",
            "with_indifferent_access",
            "clone",
            "compact",
            "presence",
            "sort",
            "sort_by",
            "reverse",
            "uniq",
            "select",
            "filter",
            "reject",
            "take",
            "drop",
            "shuffle",
            "as_json",
            "attributes",
            "html_safe",
            "compact_blank",
            "lazy",
            "force",
            "each",
            "tap",
            "flatten",
            "to_unsafe_h",
            "to_hash",
            "abs",
        ];
        let (on, name, args) = ask(x)?;
        let texts = || Built::Value(json!({"type": "array", "items": {"type": "string"}}));
        let Some(on) = on else {
            let kind = match name {
                "Integer" => "integer",
                "Float" => "number",
                "String" => "string",
                "Array" => return Some(Built::Same(Rc::clone(plain(args).next()?))),
                _ => return None,
            };
            return Some(Built::Value(json!({"type": kind})));
        };
        let on = Rc::clone(on);
        let block = block_of(args);
        let names = || -> Option<Vec<String>> {
            plain(args)
                .map(|x| match &x.e {
                    E::Str(s) => Some(s.to_string()),
                    _ => None,
                })
                .collect()
        };
        Some(match name {
            "merge" | "merge!" | "deep_merge" | "reverse_merge" | "with_defaults" => {
                let mut all: Vec<X> = plain(args).cloned().collect();
                all.extend(hash_of(args, x.line));
                if name.starts_with("merge") || name == "deep_merge" {
                    all.insert(0, on);
                } else {
                    all.push(on);
                }
                Built::Joined(all)
            }
            "map" | "collect" | "flat_map" | "filter_map" => Built::Mapped(on, Rc::clone(block?)),
            "first" | "last" | "min" | "max" | "sample" | "min_by" | "max_by" | "detect"
                if plain(args).next().is_none() =>
            {
                Built::Element(on)
            }
            "first" | "last" | "sample" | "min" | "max" => Built::Same(on),
            "slice" => Built::Kept(on, names()?, true),
            "except" | "without" => Built::Kept(on, names()?, false),
            "keys" | "split" | "chars" | "lines" | "scan" => texts(),
            "join" | "inspect" | "to_json" | "to_xml" | "gsub" | "sub" | "tr" | "squish" => {
                Built::Value(json!({"type": "string"}))
            }
            "round" | "floor" | "ceil" if plain(args).next().is_none() => {
                Built::Value(json!({"type": "integer"}))
            }
            "to_s" | "to_i" | "to_f" => return None,
            _ if SAME.contains(&name) => Built::Same(on),
            _ => return None,
        })
    }

    pub fn evident(&self, x: &X) -> Option<Ty> {
        // Only the last calls of a very long chain can matter.
        self.evident_at(x, 12)
    }

    fn evident_at(&self, x: &X, steps: u32) -> Option<Ty> {
        match &x.e {
            E::Not(_) => return Some(Self::ty("boolean")),
            E::Bin(op, ..) if matches!(&**op, "==" | "!=" | "<" | ">" | "<=" | ">=") => {
                return Some(Self::ty("boolean"));
            }
            _ => {}
        }
        let (on, name, args) = ask(x)?;
        let Some(on) = on else {
            let user = matches!(name, "current_user" | "current_account") && args.is_empty();
            return user
                .then(|| self.linked(name.trim_start_matches("current_")))
                .flatten();
        };
        if let E::Name(parts, _) = &on.e {
            let last = parts.last()?;
            if last.starts_with(|c: char| c.is_ascii_uppercase()) {
                if matches!(
                    (&**last, name),
                    ("Time" | "DateTime", "now" | "current") | ("Time", "zone")
                ) {
                    return Some(Self::ty("datetime"));
                }
                let class = self.0.class(&parts.join("."), "").map(|c| c.name.as_str());
                let class = class.or_else(|| self.0.p.types.contains_key(last).then_some(&**last));
                if let Some(class) = class.filter(|c| self.model(c)) {
                    if ONE.contains(&name) {
                        return Some(Self::ty(class));
                    }
                    return SOME.contains(&name).then(|| Self::list(Self::ty(class)));
                }
                if let (Some(class), "new" | "represent") = (class, name) {
                    return Some(Self::ty(class));
                }
                return Self::by_name(name);
            }
        }
        let known = if steps > 0 {
            self.evident_at(on, steps - 1)
        } else {
            None
        };
        match known {
            Some(ty) => self.member(&ty, name),
            None => self.linked(name).or_else(|| Self::by_name(name)),
        }
    }

    /// What an entity shows, after what its parents show.
    fn keys(&self, p: &Program, d: &TypeDecl, c: &Class, open: &mut Vec<Rc<str>>) -> Vec<Prop> {
        let mut own = exposed(&c.body);
        self.settled(&mut own, &d.name);
        if own.is_empty() || open.contains(&d.name) {
            return Vec::new();
        }
        open.push(Rc::clone(&d.name));
        let mut all = Vec::new();
        for parent in &d.supers {
            let up = p.decl(&parent.name, d.file).filter(|u| u.name != d.name);
            if let Some((up, c)) = up.and_then(|u| Some((u, self.class(u)?))) {
                all.extend(self.keys(p, up, c, open));
            }
        }
        open.pop();
        all.extend(own);
        all
    }

    /// Written names of classes as the ones they stand for.
    fn settled(&self, all: &mut [Prop], around: &str) {
        for prop in all {
            match &mut prop.of {
                Of::Ty(ty) => *ty = known(self.0, ty, around),
                Of::Shape(Shape::Object(inner)) => self.settled(inner, around),
                _ => {}
            }
        }
    }

    fn class(&self, d: &TypeDecl) -> Option<&Rc<Class>> {
        self.0
            .classes
            .iter()
            .find(|c| c.file == d.file && c.line == d.line)
    }
}

/// The class of the program a written type stands for; others keep their last word.
pub(super) fn known(r: &Ruby, ty: &Ty, around: &str) -> Ty {
    let last = ty.name.rsplit('.').next().unwrap_or(&ty.name);
    let usual = matches!(RubyLang(r).basic(&Ty::new(last, Vec::new())), Basic::Named);
    let class = r
        .class(&ty.name, around)
        .filter(|_| usual && !ty.name.is_empty());
    let args = ty.args.iter().map(|a| known(r, a, around)).collect();
    Ty::new(class.map_or(last, |c| c.name.as_str()), args)
}

/// The type a Grape `type:` or `using:` names.
pub(super) fn named(x: &X) -> Ty {
    match &x.e {
        E::Name(parts, _) => Ty::new(&parts.join("."), Vec::new()),
        E::Str(s) => Ty::new(&s.replace("::", "."), Vec::new()),
        // `Array[Integer]`
        E::Index(_, args) => {
            let inner = args.first().map(|a| named(&a.v)).unwrap_or_default();
            Ty::new("[]", vec![inner])
        }
        E::List(all) => {
            let inner = all.first().map(named).unwrap_or_default();
            Ty::new("[]", vec![inner])
        }
        _ => Ty::default(),
    }
}

/// `expose`, `attributes` and what else names a key of the answer.
fn exposed(body: &[X]) -> Vec<Prop> {
    let mut out: Vec<Prop> = Vec::new();
    for x in body {
        let Some((_, name, args)) = ask(x) else {
            continue;
        };
        match name {
            "expose" | "attribute" | "attributes" | "field" | "fields" | "node" => {}
            "has_many" | "has_one" | "belongs_to" => {}
            "with_options" => {
                out.extend(
                    block_of(args)
                        .map(|f| exposed(&f.body()))
                        .unwrap_or_default(),
                );
                continue;
            }
            _ => continue,
        }
        let documented = labelled(args, "documentation").or_else(|| labelled(args, "using"));
        let doc = match documented.map(|d| &d.e) {
            Some(E::Map(all)) => all.clone(),
            _ => Vec::new(),
        };
        let said = |key: &str| {
            let is = |k: &X| matches!(&k.e, E::Str(s) if &**s == key);
            doc.iter().find(|(k, _)| is(k)).map(|(_, v)| v)
        };
        for key in plain(args) {
            let E::Str(key) = &key.e else { continue };
            let title = match labelled(args, "as")
                .or_else(|| labelled(args, "key"))
                .map(|x| &x.e)
            {
                Some(E::Str(s)) => Rc::clone(s),
                _ => Rc::clone(key),
            };
            let using = ["using", "with", "serializer"]
                .iter()
                .find_map(|l| labelled(args, l));
            let mut ty = using
                .or_else(|| said("type"))
                .or_else(|| labelled(args, "format_with"))
                .map(named)
                .unwrap_or_default();
            let many = matches!(said("is_array").map(|v| &v.e), Some(E::Bool(true)));
            if many && !ty.is(&["[]"]) {
                ty = Ty::new("[]", vec![ty]);
            }
            let sure = labelled(args, "if").is_none() && labelled(args, "unless").is_none();
            let mut prop = Prop::new(&title, ty, sure);
            if let Some(E::Str(text)) = said("desc").map(|v| &v.e) {
                prop.doc = Some(text.to_string());
            }
            if let Some(f) = block_of(args) {
                let inner = exposed(&f.body());
                if !inner.is_empty() {
                    prop.of = Of::Shape(Shape::Object(inner));
                }
            }
            out.push(prop);
        }
    }
    out
}

/// The arguments with names as one hash.
pub(super) fn hash_of(args: &[Arg], line: u32) -> Option<X> {
    let mk = |e: E| Rc::new(Ex { e, line });
    let pairs: Vec<(X, X)> = args
        .iter()
        .filter_map(|a| Some((a.label.as_ref()?, &a.v)))
        .filter(|(name, _)| &***name != "do")
        .map(|(name, v)| (mk(E::Str(Rc::clone(name))), Rc::clone(v)))
        .collect();
    (!pairs.is_empty()).then(|| mk(E::Map(pairs)))
}

impl Lang for RubyLang<'_> {
    fn unsaid(&self) -> bool {
        true
    }

    fn built(&self, x: &X) -> Option<Built> {
        Self::made(x)
    }

    fn basic(&self, ty: &Ty) -> Basic {
        Basic::Value(match ty.name.as_str() {
            "" | "json" | "jsonb" | "JSON" | "JsonArray" | "Object" => return Basic::Unknown,
            "[]" => return Basic::List(ty.arg(0).cloned().unwrap_or_default()),
            "string" | "text" | "String" | "Symbol" | "citext" | "inet" | "decimal" | "Text" => {
                json!({"type": "string"})
            }
            "integer" | "bigint" | "Integer" | "int" | "references" | "belongs_to" | "Fixnum" => {
                json!({"type": "integer"})
            }
            "float" | "Float" | "BigDecimal" | "Numeric" | "number" | "Double" => {
                json!({"type": "number"})
            }
            "boolean" | "Boolean" | "TrueClass" => json!({"type": "boolean"}),
            "datetime" | "timestamp" | "timestamptz" | "DateTime" | "Time" => {
                json!({"type": "string", "format": "date-time"})
            }
            "date" | "Date" => json!({"type": "string", "format": "date"}),
            "uuid" => json!({"type": "string", "format": "uuid"}),
            "File" | "UploadedFile" => binary(),
            "Hash" | "hash" => json!({"type": "object"}),
            "Array" | "array" | "Set" => return Basic::List(Ty::default()),
            _ => return Basic::Named,
        })
    }

    fn shape(&self, p: &Program, d: &TypeDecl) -> Shape {
        // `has_many` of a model links tables; in a serializer it is a key.
        let model = p.is_a(&d.name, MODELS);
        if let Some(c) = self.class(d).filter(|_| !model) {
            let own = self.keys(p, d, c, &mut Vec::new());
            if !own.is_empty() {
                return Shape::Object(own);
            }
        }
        let fields = match self.table(&d.name).filter(|_| model) {
            Some(table) => &table.fields,
            None => &d.fields,
        };
        // Variables of an instance say nothing about its JSON.
        let props: Vec<Prop> = fields
            .iter()
            .filter(|f| !f.name.starts_with('@') && !f.name.starts_with("encrypted_"))
            .map(|f| Prop::new(&f.name, f.ty.clone(), true))
            .collect();
        if props.is_empty() {
            Shape::Unknown
        } else {
            Shape::Object(props)
        }
    }

    fn type_of(&self, _: &Program, x: &X) -> Option<Ty> {
        self.evident(x)
    }

    fn method_type(&self, owner: &Ty, name: &str) -> Option<Ty> {
        self.member(owner, name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_in_both_numbers() {
        for (many, one) in [
            ("posts", "post"),
            ("categories", "category"),
            ("addresses", "address"),
            ("boxes", "box"),
            ("people", "person"),
            ("news", "news"),
            ("line_items", "line_item"),
            ("wolves", "wolf"),
        ] {
            assert_eq!(singular(many), one);
        }
        assert_eq!(plural("category"), "categories");
        assert_eq!(plural("line_item"), "line_items");
        assert_eq!(camel("admin/line_items"), "Admin.LineItems");
    }
}
