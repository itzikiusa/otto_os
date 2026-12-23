//! Routes of Laravel that stand on the controllers, with the package
//! `spatie/laravel-route-attributes`: `#[Get('pens')]`, `#[Prefix('v1')]`.

use std::rc::Rc;

use super::host::{PhpHost, VERBS};
use super::symfony::{notes, Note};
use crate::langs::tokens::eval::{host_guard, Guard, Interp, Route};
use crate::langs::tokens::syn::{Kind, TypeDecl, E};
use crate::langs::tokens::value::{Call, V};

const PACKAGE: &str = "RouteAttributes";

/// The values of an attribute, with their names.
struct Told {
    name: String,
    line: u32,
    args: Vec<(Option<Rc<str>>, V)>,
}

impl Told {
    fn get(&self, name: &str, at: usize) -> V {
        let own = self.args.iter().find(|(n, _)| n.as_deref() == Some(name));
        let own = own.or_else(|| self.args.get(at).filter(|(n, _)| n.is_none()));
        own.map(|(_, v)| v.clone()).unwrap_or_default()
    }
}

fn told(it: &mut Interp<'_>, all: Vec<Note>, file: u32) -> Vec<Told> {
    let env = it.outside(file);
    let one = |n: Note| Told {
        args: n
            .args
            .iter()
            .map(|a| (a.label.clone(), it.eval(&a.v, &env)))
            .collect(),
        name: n.name,
        line: n.line,
    };
    all.into_iter().map(one).collect()
}

/// What the settings of the package put around the classes of folders.
fn folders(it: &mut Interp<'_>) -> Vec<(String, V)> {
    let p = it.p;
    let own = |file: u32| p.rel(file).ends_with("config/route-attributes.php");
    let Some((file, x)) = p.top.iter().find_map(|(file, x)| match &x.e {
        E::Return(Some(v)) if own(*file) => Some((*file, v)),
        _ => None,
    }) else {
        return Vec::new();
    };
    let env = it.outside(file);
    let V::Map(all) = it.eval(x, &env).at("directories") else {
        return Vec::new();
    };
    all.iter()
        .filter_map(|(k, v)| Some((k.text()?, v.clone())))
        .collect()
}

impl PhpHost {
    /// Add the routes of all controllers that have such attributes.
    pub fn attributes(&self, it: &mut Interp<'_>) {
        let p = it.p;
        let mut all: Vec<&Rc<TypeDecl>> = p.types.values().flatten().collect();
        all.retain(|d| d.kind == Kind::Struct && p.uses(d.file, &[PACKAGE]));
        if all.is_empty() {
            return;
        }
        all.sort_by_key(|d| (d.file, d.line));
        let folders = folders(it);
        for d in all {
            self.attributes_of(it, d, &folders);
        }
    }

    fn attributes_of(&self, it: &mut Interp<'_>, d: &TypeDecl, folders: &[(String, V)]) {
        let p = it.p;
        let above = told(it, notes(p, d.file, &d.attrs, None, d.line), d.file);
        let call = |it: &mut Interp<'_>, line: u32| Call {
            args: Vec::new(),
            xs: &[],
            gens: &[],
            env: it.outside(d.file),
            line,
        };
        let c = call(it, d.line);
        let V::Node(mut node) = it.node("laravel") else {
            return;
        };
        let rel = p.rel(d.file);
        let around = folders.iter().filter(|(dir, _)| rel.contains(dir.as_str()));
        let around = around.max_by_key(|(dir, _)| dir.len()).map(|(_, v)| v);
        if let Some(own) = around.filter(|v| matches!(v, V::Map(_))) {
            let guards = Self::guards_of(&own.at("middleware"));
            let prefix = own.at("prefix").text().unwrap_or_default();
            if let V::Node(n) = it.child(node, Ok(prefix), guards, &c) {
                node = n;
            }
        }
        let find = |name: &str| above.iter().find(|t| t.name == name);
        let prefix = find("Prefix").map(|t| t.get("prefix", 0));
        let mut guards: Vec<Guard> = Vec::new();
        for t in above.iter().filter(|t| t.name == "Middleware") {
            guards.extend(Self::guards_of(&t.get("middleware", 0)));
        }
        let hosts = find("Domain").map(|t| t.get("domain", 0));
        guards.extend(hosts.and_then(|v| host_guard(&v)));
        let prefix = prefix.and_then(|v| v.text()).unwrap_or_default();
        let V::Node(node) = it.child(node, Ok(prefix), guards, &c) else {
            return;
        };
        for t in &above {
            let kind = match (t.name.as_str(), t.get("apiResource", 1)) {
                ("ApiResource", _) | ("Resource", V::Bool(true)) => "apiResource",
                ("Resource", _) => "resource",
                _ => continue,
            };
            let c = call(it, t.line);
            let v = it.rec(
                "resource",
                &c,
                vec![
                    ("kind", V::str(kind)),
                    ("class", V::str(&d.name)),
                    ("path", t.get("resource", 0)),
                ],
            );
            if let V::Rec(r) = &v {
                for option in ["only", "except", "parameters", "shallow"] {
                    r.set(option, t.get(option, usize::MAX));
                }
                self.hold(node, r);
            }
        }
        // The attributes of the class are those of its only action.
        self.add_told(it, node, d, "__invoke", &above);
        let own = p.methods(&d.name).filter(|f| f.file == d.file);
        for f in own.collect::<Vec<_>>() {
            let all = told(it, notes(p, f.file, &f.attrs, None, f.line), f.file);
            self.add_told(it, node, d, &f.name, &all);
        }
    }

    fn add_told(&self, it: &mut Interp<'_>, node: usize, d: &TypeDecl, action: &str, all: &[Told]) {
        let mut guards: Vec<Guard> = Vec::new();
        for t in all.iter().filter(|t| t.name == "Middleware") {
            guards.extend(Self::guards_of(&t.get("middleware", 0)));
        }
        for t in all {
            let lower = t.name.to_lowercase();
            let (methods, at) = match t.name.as_str() {
                "Any" => (Vec::new(), 0),
                "Route" => {
                    let all = t.get("methods", 0).items();
                    let all = all.into_iter().filter_map(|v| v.text());
                    (all.map(|m| m.to_uppercase()).collect(), 1)
                }
                _ if VERBS.contains(&lower.as_str()) => (vec![t.name.to_uppercase()], 0),
                _ => continue,
            };
            let c = Call {
                args: Vec::new(),
                xs: &[],
                gens: &[],
                env: it.outside(d.file),
                line: t.line,
            };
            let path = t.get("uri", at).text().ok_or_else(|| "uri".to_owned());
            let handler = Self::method_of(it, &c, Some(&d.name), Some(action));
            let mut guards = guards.clone();
            guards.extend(Self::guards_of(&t.get("middleware", at + 2)));
            let extra = it.rec("route", &c, Vec::new());
            it.route(
                node,
                Route {
                    methods,
                    path,
                    file: d.file,
                    line: t.line,
                    handler,
                    guards,
                    extra,
                },
            );
        }
    }
}
