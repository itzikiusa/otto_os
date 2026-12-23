//! API Platform: routes that a class has because it is a resource, stated with
//! attributes, in comments, or in YAML and XML files.

use serde_yaml::Value as Yaml;

use super::symfony::{notes, text_in, Front, Note};
use super::xml::{elements, Node};
use crate::langs::ruby::plural;
use crate::langs::tokens::syn::{Kind, Program, TypeDecl, E, X};

/// A route of a resource.
#[derive(Debug)]
pub(super) struct Offer {
    pub file: String,
    pub line: u32,
    pub path: String,
    pub method: &'static str,
    /// Whether it gives a list.
    pub many: bool,
    pub class: String,
}

/// What a resource or one of its operations says about itself.
#[derive(Clone, Default, Debug)]
struct Said {
    template: Option<String>,
    prefix: Option<String>,
    short: Option<String>,
    /// `Get`, `GetCollection`, or a method with a mark for a list.
    kind: Option<(&'static str, bool)>,
    /// A route of a controller serves it.
    elsewhere: bool,
    line: u32,
}

/// One `ApiResource`; no operations stands for the usual ones.
#[derive(Default)]
struct Resource {
    own: Said,
    ops: Option<Vec<Said>>,
}

/// How the library is set up.
pub(super) struct Setup {
    /// The first number of its version.
    pub version: u32,
    /// `pen-caps` instead of `pen_caps`.
    pub dashes: bool,
    pub fronts: Vec<Front>,
}

fn method_named(name: &str) -> Option<&'static str> {
    Some(match name.to_uppercase().as_str() {
        "GET" => "GET",
        "POST" => "POST",
        "PUT" => "PUT",
        "PATCH" => "PATCH",
        "DELETE" => "DELETE",
        _ => return None,
    })
}

/// The kind an operation has by its class.
fn kind_of(class: &str) -> Option<(&'static str, bool)> {
    let last = class.rsplit(['\\', '.']).next().unwrap_or(class);
    match last {
        "GetCollection" => Some(("GET", true)),
        "Get" | "Post" | "Put" | "Patch" | "Delete" => method_named(last).map(|m| (m, false)),
        _ => None,
    }
}

/// The options of a `Said` by their names in all versions.
fn fill(out: &mut Said, name: &str, text: Option<String>) {
    match name {
        "uriTemplate" | "path" => out.template = text.or(out.template.take()),
        "routePrefix" | "route_prefix" => out.prefix = text.or(out.prefix.take()),
        "shortName" => out.short = text.or(out.short.take()),
        "method" => {
            let method = text.as_deref().and_then(method_named);
            let many = out.kind.is_some_and(|(_, many)| many);
            out.kind = method.map(|m| (m, many)).or(out.kind);
        }
        "routeName" | "route_name" => out.elsewhere = true,
        _ => {}
    }
}

fn word(x: &X) -> Option<&str> {
    match &x.e {
        E::Str(s) => Some(s),
        _ => None,
    }
}

/// Reads the values of one class.
struct Reader<'r> {
    p: &'r Program,
    d: &'r TypeDecl,
}

impl Reader<'_> {
    fn text(&self, x: &X) -> Option<String> {
        text_in(self.p, x, Some(&self.d.name), self.d.file)
    }

    fn options<'x>(&self, all: impl Iterator<Item = (&'x str, &'x X)>, line: u32) -> Said {
        let mut out = Said {
            line,
            ..Said::default()
        };
        for (name, x) in all {
            if name == "attributes" {
                if let E::Map(inner) = &x.e {
                    for (k, v) in inner {
                        fill(&mut out, word(k).unwrap_or(""), self.text(v));
                    }
                }
            }
            fill(&mut out, name, self.text(x));
        }
        out
    }

    /// `new Get(uriTemplate: '/x')`
    fn made(&self, x: &X) -> Option<Said> {
        let E::Call(f, args) = &x.e else { return None };
        let kind = kind_of(&f.path()?)?;
        let named = args
            .iter()
            .filter_map(|a| Some((a.label.as_deref()?, &a.v)));
        let mut out = self.options(named, x.line);
        out.kind = Some(kind);
        Some(out)
    }

    /// `collectionOperations={"get", "sum"={"method"="GET", "path"="/x"}}`
    fn older(&self, x: &X, many: bool) -> Vec<Said> {
        let all: Vec<(Option<String>, &X)> = match &x.e {
            E::List(all) => all.iter().map(|v| (None, v)).collect(),
            E::Map(all) => all
                .iter()
                .map(|(k, v)| (word(k).map(str::to_owned), v))
                .collect(),
            _ => Vec::new(),
        };
        let one = |(name, x): (Option<String>, &X)| {
            let name = name.or_else(|| self.text(x))?;
            let mut out = match &x.e {
                E::Map(all) => {
                    let named = all.iter().filter_map(|(k, v)| Some((word(k)?, v)));
                    self.options(named, x.line)
                }
                _ => Said {
                    line: x.line,
                    ..Said::default()
                },
            };
            let method = out.kind.map(|(m, _)| m).or_else(|| method_named(&name))?;
            out.kind = Some((method, many && method == "GET"));
            // A list, or something new in it, is behind the name alone.
            if many && method != "GET" && method != "POST" && out.template.is_none() {
                return None;
            }
            Some(out)
        };
        all.into_iter().filter_map(one).collect()
    }

    fn resource(&self, note: &Note) -> Resource {
        let named = note
            .args
            .iter()
            .filter_map(|a| Some((a.label.as_deref()?, &a.v)));
        let own = self.options(named, note.line);
        let given = |name: &str| {
            let all = note.args.iter();
            all.filter(|a| a.label.as_deref() == Some(name))
                .map(|a| &a.v)
                .next()
        };
        let mut ops = given("operations").map(|x| {
            let all = match &x.e {
                E::List(all) => all.clone(),
                E::Map(all) => all.iter().map(|(_, v)| v.clone()).collect(),
                _ => Vec::new(),
            };
            all.iter().filter_map(|x| self.made(x)).collect()
        });
        let (many, one) = (given("collectionOperations"), given("itemOperations"));
        if ops.is_none() && (many.is_some() || one.is_some()) {
            // What is not stated has the usual operations.
            let usual = |many: bool| {
                let all = usual(2).into_iter();
                all.filter(move |(m, list)| (*list || *m == "POST") == many)
                    .map(|kind| Said {
                        kind: Some(kind),
                        line: note.line,
                        ..Said::default()
                    })
                    .collect::<Vec<_>>()
            };
            let mut all = many.map_or_else(|| usual(true), |x| self.older(x, true));
            all.extend(one.map_or_else(|| usual(false), |x| self.older(x, false)));
            ops = Some(all);
        }
        Resource { own, ops }
    }
}

/// The operations a resource has when it names none.
fn usual(version: u32) -> Vec<(&'static str, bool)> {
    let mut all = vec![
        ("GET", false),
        ("GET", true),
        ("POST", false),
        ("DELETE", false),
    ];
    if version < 4 {
        all.push(("PUT", false));
    }
    if version > 2 {
        all.push(("PATCH", false));
    }
    all
}

fn snake(name: &str) -> String {
    let mut out = String::new();
    let mut low = false;
    for c in name.chars() {
        if c.is_uppercase() && low {
            out.push('_');
        }
        low = c.is_lowercase() || c.is_ascii_digit();
        out.extend(c.to_lowercase());
    }
    out
}

/// The name of the property that tells one object from another.
fn identifier(p: &Program, d: &TypeDecl) -> String {
    for f in &d.fields {
        let own = f.attrs.iter().any(|a| {
            let marked = a
                .args
                .windows(3)
                .any(|w| w[0].is("identifier") && w[2].is("true"));
            a.last() == "ApiProperty" && marked
        });
        if own {
            return f.name.trim_start_matches('$').to_owned();
        }
    }
    let ids: Vec<&str> = d
        .fields
        .iter()
        .filter(|f| f.attrs.iter().any(|a| a.last() == "Id"))
        .map(|f| f.name.trim_start_matches('$'))
        .collect();
    match (
        &ids[..],
        d.supers.first().and_then(|s| p.decl(&s.name, d.file)),
    ) {
        ([one], _) => (*one).to_owned(),
        ([], Some(above)) if above.file != d.file && above.kind == Kind::Struct => {
            let one = above
                .fields
                .iter()
                .find(|f| f.attrs.iter().any(|a| a.last() == "Id"));
            one.map_or("id", |f| f.name.trim_start_matches('$'))
                .to_owned()
        }
        _ => "id".to_owned(),
    }
}

/// The class a resource is for, and where it is stated.
struct Place<'c> {
    class: &'c str,
    file: &'c str,
    id: String,
    /// An enumeration can only be read.
    fixed: bool,
}

fn offers(place: &Place<'_>, all: Vec<Resource>, setup: &Setup, out: &mut Vec<Offer>) {
    let none = [Front::default()];
    let fronts = if setup.fronts.is_empty() {
        &none[..]
    } else {
        &setup.fronts
    };
    for r in all {
        let usual = || {
            let all = usual(setup.version).into_iter();
            all.filter(|(m, _)| !place.fixed || *m == "GET")
                .map(|kind| Said {
                    kind: Some(kind),
                    line: r.own.line,
                    ..Said::default()
                })
                .collect()
        };
        for op in r.ops.clone().unwrap_or_else(usual) {
            let Some((method, many)) = op.kind.filter(|_| !op.elsewhere) else {
                continue;
            };
            let short = op.short.as_deref().or(r.own.short.as_deref());
            let template = op.template.as_ref().or(r.own.template.as_ref());
            let path = match template {
                Some(stated) => stated
                    .trim_end_matches("{._format}")
                    .trim_end_matches(".{_format}")
                    .to_owned(),
                None => {
                    let mut name = plural(&snake(short.unwrap_or(place.class)));
                    if setup.dashes {
                        name = name.replace('_', "-");
                    }
                    let one = !many && method != "POST";
                    let behind = one.then(|| format!("/{{{}}}", place.id));
                    format!("/{name}{}", behind.unwrap_or_default())
                }
            };
            let prefix = op.prefix.as_ref().or(r.own.prefix.as_ref());
            let path = match prefix.map(|p| p.trim_matches('/')) {
                Some(p) if !p.is_empty() => format!("/{p}/{}", path.trim_start_matches('/')),
                _ => path,
            };
            for front in fronts {
                for (_, path) in front.around(&vec![(None, path.clone())]) {
                    out.push(Offer {
                        file: place.file.to_owned(),
                        line: op.line.max(r.own.line.min(1)),
                        path,
                        method,
                        many,
                        class: place.class.to_owned(),
                    });
                }
            }
        }
    }
}

/// The resources among the classes of the program.
pub(super) fn in_code(p: &Program, setup: &Setup) -> Vec<Offer> {
    let mut out = Vec::new();
    let mut classes: Vec<_> = p.types.values().flatten().collect();
    classes.sort_by_key(|d| (d.file, d.line));
    for d in classes.iter().filter(|d| p.uses(d.file, &["ApiPlatform"])) {
        let reader = Reader { p, d };
        let mut all: Vec<Resource> = Vec::new();
        let mut open = false;
        for note in notes(p, d.file, &d.attrs, d.doc.as_deref(), d.line) {
            if note.name == "ApiResource" {
                let one = reader.resource(&note);
                open = one.ops.is_none();
                all.push(one);
            } else if let Some(kind) = kind_of(&note.name) {
                // An operation beside the resource it belongs to.
                let named = note
                    .args
                    .iter()
                    .filter_map(|a| Some((a.label.as_deref()?, &a.v)));
                let mut op = reader.options(named, note.line);
                op.kind = Some(kind);
                if all.is_empty() || !open {
                    all.push(Resource::default());
                    open = true;
                }
                if let Some(last) = all.last_mut() {
                    last.ops.get_or_insert_with(Vec::new).push(op);
                }
            }
        }
        let place = Place {
            class: &d.name,
            file: p.rel(d.file),
            id: identifier(p, d),
            fixed: d.kind == Kind::Enum,
        };
        offers(&place, all, setup, &mut out);
    }
    out
}

fn from_yaml(v: &Yaml, line: u32) -> Said {
    let mut out = Said {
        line,
        ..Said::default()
    };
    for (k, v) in v.as_mapping().into_iter().flatten() {
        fill(
            &mut out,
            k.as_str().unwrap_or(""),
            v.as_str().map(str::to_owned),
        );
        if k.as_str() == Some("class") {
            out.kind = v.as_str().and_then(kind_of);
        }
    }
    out
}

fn from_xml(node: &Node) -> Said {
    let mut out = Said {
        line: node.line,
        ..Said::default()
    };
    for (k, v) in &node.attrs {
        fill(&mut out, k, Some(v.clone()));
    }
    for k in node.kids.iter().filter(|k| k.name == "attribute") {
        fill(
            &mut out,
            k.attr("name").unwrap_or(""),
            Some(k.text.trim().to_owned()),
        );
    }
    if let Some(class) = node.attr("class") {
        out.kind = kind_of(class).or(out.kind);
    }
    out
}

/// The name of a class; `%shop.model.pen.class%` is the one called Pen.
fn short(class: &str) -> String {
    let inner = class.trim_matches('%');
    if inner.len() == class.len() {
        return class.rsplit('\\').next().unwrap_or(class).to_owned();
    }
    let parts: Vec<&str> = inner.split('.').collect();
    let word = parts.iter().rev().nth(1).copied().unwrap_or(inner);
    word.split('_')
        .map(|w| {
            let (first, rest) = w.split_at(w.chars().next().map_or(0, char::len_utf8));
            first.to_uppercase() + rest
        })
        .collect()
}

/// The resources a YAML or XML file states.
pub(super) fn in_file(p: &Program, rel: &str, text: &str, setup: &Setup) -> Vec<Offer> {
    let mut found: Vec<(String, Resource)> = Vec::new();
    if rel.ends_with(".xml") {
        let root = elements(text);
        let all = root.kids.iter().filter(|k| k.name == "resources");
        for r in all.flat_map(|k| &k.kids).filter(|k| k.name == "resource") {
            let mut ops: Option<Vec<Said>> = None;
            for group in &r.kids {
                let many = group.name == "collectionOperations";
                if many || matches!(&*group.name, "operations" | "itemOperations") {
                    let into = ops.get_or_insert_with(Vec::new);
                    for k in &group.kids {
                        let mut one = from_xml(k);
                        let name = k.attr("name").and_then(method_named);
                        let method = one.kind.map(|(m, _)| m).or(name);
                        if group.name != "operations" {
                            one.kind = method.map(|m| (m, many && m == "GET"));
                        }
                        into.push(one);
                    }
                }
            }
            let class = short(r.attr("class").unwrap_or(""));
            let own = from_xml(r);
            found.push((class, Resource { own, ops }));
        }
    } else if let Ok(all) = serde_yaml::from_str::<Yaml>(text) {
        let all = all.get("resources").unwrap_or(&all);
        for (class, v) in all.as_mapping().into_iter().flatten() {
            let Some(class) = class.as_str().filter(|c| c.contains('\\')) else {
                continue;
            };
            let at = text.lines().position(|l| l.contains(class));
            let line = at.map_or(1, |i| i as u32 + 1);
            let each = match v {
                Yaml::Sequence(all) => all.clone(),
                one => vec![one.clone()],
            };
            for v in each {
                let mut ops: Option<Vec<Said>> = None;
                for (group, many) in [
                    ("operations", None),
                    ("collectionOperations", Some(true)),
                    ("itemOperations", Some(false)),
                ] {
                    let Some(given) = v.get(group) else { continue };
                    let into = ops.get_or_insert_with(Vec::new);
                    for (k, v) in given.as_mapping().into_iter().flatten() {
                        let name = k.as_str().unwrap_or("");
                        let mut one = from_yaml(v, line);
                        let known = one.kind.or_else(|| kind_of(name));
                        one.kind = match many {
                            None => known,
                            Some(many) => known
                                .map(|(m, _)| m)
                                .or_else(|| method_named(name))
                                .map(|m| (m, many && m == "GET")),
                        };
                        into.push(one);
                    }
                }
                let own = from_yaml(&v, line);
                found.push((short(class), Resource { own, ops }));
            }
        }
    }
    let mut out = Vec::new();
    for (class, r) in found {
        let d = p.decl(&class, 0);
        let place = Place {
            class: &class,
            file: rel,
            id: d.map_or_else(|| "id".to_owned(), |d| identifier(p, d)),
            fixed: d.is_some_and(|d| d.kind == Kind::Enum),
        };
        offers(&place, vec![r], setup, &mut out);
    }
    out
}
