//! Files and modules that code finds by itself: folders of route files that
//! are listed, matched with a pattern or imported by name.

use std::rc::Rc;

use super::interp::{Given, Py};
use super::project::Target;
use crate::ast::Nd;
use crate::langs::script::clean_path;
use crate::langs::script::value::Val;

fn names(list: Vec<String>) -> Val {
    Val::list(list.into_iter().map(Val::str).collect())
}

/// The last part of a path, and its ending with the dot.
fn last_part(path: &str) -> (&str, &str, &str) {
    let name = path
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path);
    match name.rfind('.') {
        Some(at) if at > 0 => (name, &name[..at], &name[at..]),
        _ => (name, name, ""),
    }
}

fn parent_of(path: &str) -> String {
    match path.trim_end_matches('/').rsplit_once('/') {
        Some(("", _)) => "/".to_owned(),
        Some((dir, _)) => dir.to_owned(),
        None => String::new(),
    }
}

impl Py {
    /// path.parent, path.stem and path.name of a pathlib path.
    pub(super) fn path_part(&self, path: &str, name: &str) -> Option<Val> {
        if self.following() {
            return None;
        }
        let (whole, stem, ending) = last_part(path);
        Some(match name {
            "name" => Val::str(whole),
            "stem" => Val::str(stem),
            "suffix" => Val::str(ending),
            "parent" => Val::str(parent_of(path)),
            "parts" => names(
                path.split('/')
                    .filter(|p| !p.is_empty())
                    .map(str::to_owned)
                    .collect(),
            ),
            "parents" => {
                let mut out = vec![parent_of(path)];
                while out.last().is_some_and(|p| p.len() > 1) && out.len() < 40 {
                    let next = parent_of(out.last().map_or("", String::as_str));
                    out.push(next);
                }
                names(out)
            }
            _ => return None,
        })
    }

    /// path.glob('*.py') and the other methods of a pathlib path.
    pub(super) fn path_method(&self, path: &str, name: &str, given: &Given) -> Option<Val> {
        if self.following() {
            return None;
        }
        let first = given.args.first().and_then(Val::as_str);
        let sources = &self.project.sources;
        Some(match name {
            "resolve" | "absolute" | "expanduser" | "as_posix" => Val::str(path),
            "glob" | "rglob" => {
                let deep = if name == "rglob" { "**/" } else { "" };
                self.pattern_files(&format!("{path}/{deep}{}", first?))?
            }
            "iterdir" => {
                let dir = clean_path(path)?;
                names(
                    sources
                        .names_in(&dir)
                        .iter()
                        .map(|n| format!("/{dir}/{n}"))
                        .collect(),
                )
            }
            "joinpath" => {
                let more: Option<Vec<String>> = given.args.iter().map(Val::as_str).collect();
                Val::str(format!(
                    "{}/{}",
                    path.trim_end_matches('/'),
                    more?.join("/")
                ))
            }
            "relative_to" => {
                let base = clean_path(&first?)?;
                let own = clean_path(path)?;
                Val::str(own.strip_prefix(&base)?.trim_start_matches('/'))
            }
            "with_suffix" => {
                let (_, _, ending) = last_part(path);
                Val::str(format!("{}{}", path.strip_suffix(ending)?, first?))
            }
            "is_dir" => Val::Bool(sources.is_dir(&clean_path(path)?)),
            "is_file" => Val::Bool(sources.contains(&clean_path(path)?)),
            "exists" => {
                let own = clean_path(path)?;
                Val::Bool(sources.contains(&own) || sources.is_dir(&own))
            }
            _ => return None,
        })
    }

    fn pattern_files(&self, pattern: &str) -> Option<Val> {
        let rooted = pattern.starts_with('/');
        let pattern = clean_path(pattern)?;
        let mut found = self.project.sources.matching(&pattern)?;
        found.extend(self.project.sources.folders_matching(&pattern)?);
        found.sort();
        Some(names(
            found
                .into_iter()
                .map(|f| if rooted { format!("/{f}") } else { f })
                .collect(),
        ))
    }

    /// Functions that list files or load modules by their names.
    pub(super) fn finds_files(
        &self,
        pkg: &str,
        last: &str,
        given: &Given,
        at: Option<&Nd>,
    ) -> Option<Val> {
        let text = |i: usize| given.args.get(i).and_then(Val::as_str);
        let sources = &self.project.sources;
        Some(match (pkg, last) {
            ("glob", "glob" | "iglob") => self.pattern_files(&text(0)?)?,
            ("os", "walk") => {
                let top = clean_path(&text(0)?)?;
                let mut open = vec![top];
                let mut out = Vec::new();
                while let Some(dir) = open.pop() {
                    let (dirs, files): (Vec<String>, Vec<String>) =
                        sources.names_in(&dir).into_iter().partition(|n| {
                            sources
                                .is_dir(clean_path(&format!("{dir}/{n}")).as_deref().unwrap_or(n))
                        });
                    for name in dirs.iter().rev() {
                        open.push(clean_path(&format!("{dir}/{name}"))?);
                    }
                    out.push(Val::list(vec![
                        Val::str(format!("/{dir}")),
                        names(dirs),
                        names(files),
                    ]));
                    if out.len() > 2_000 {
                        return None;
                    }
                }
                Val::list(out)
            }
            ("os", "scandir") => {
                let dir = clean_path(&text(0)?)?;
                let entry = |name: &String| {
                    Val::map(vec![
                        ("name".to_owned(), Val::str(name)),
                        ("path".to_owned(), Val::str(format!("/{dir}/{name}"))),
                    ])
                };
                Val::list(sources.names_in(&dir).iter().map(entry).collect())
            }
            ("os", "splitext") if !self.following() => {
                let path = text(0)?;
                let (_, _, ending) = last_part(&path);
                let stem = path.strip_suffix(ending).unwrap_or(&path).to_owned();
                Val::list(vec![Val::str(stem), Val::str(ending)])
            }
            ("os", "split") if !self.following() => {
                let path = text(0)?;
                Val::list(vec![
                    Val::str(parent_of(&path)),
                    Val::str(last_part(&path).0),
                ])
            }
            ("os", "relpath") => {
                let own = clean_path(&text(0)?)?;
                let base = text(1).and_then(|b| clean_path(&b)).unwrap_or_default();
                Val::str(own.strip_prefix(&base)?.trim_start_matches('/'))
            }
            ("werkzeug", "import_string") => self.by_dotted_name(&text(0)?, at?)?,
            ("werkzeug", "find_modules") => {
                let nd = at?;
                let dotted = text(0)?;
                let dir = match self.project.resolve(&dotted, 0, &nd.f.rel) {
                    Target::File(rel) => rel.strip_suffix("/__init__.py")?.to_owned(),
                    Target::Folder(dir) => dir,
                    Target::Library(_) => return None,
                };
                let deep = given.name("recursive").and_then(|r| r.truthy()) == Some(true);
                let packages =
                    given.name("include_packages").and_then(|r| r.truthy()) == Some(true);
                let mut out: Vec<String> = Vec::new();
                for path in sources.below(&dir) {
                    let local = path.strip_prefix(&format!("{dir}/"))?;
                    let (name, package) = match local.strip_suffix("/__init__.py") {
                        Some(package) => (package, true),
                        None => match local.strip_suffix(".py") {
                            Some("__init__") | None => continue,
                            Some(name) => (name, false),
                        },
                    };
                    if name.contains('/') && !deep || package && !packages {
                        continue;
                    }
                    out.push(format!("{dotted}.{}", name.replace('/', ".")));
                }
                names(out)
            }
            // spec_from_file_location(name, path) with what follows it
            ("importlib", "spec_from_file_location") => {
                let path = clean_path(&given.get(1, "location")?.as_str()?)?;
                let module = self.load(&path)?;
                Val::map(vec![
                    ("%module".to_owned(), Val::Module(module.id)),
                    (
                        "name".to_owned(),
                        given.args.first().cloned().unwrap_or(Val::Nothing),
                    ),
                    ("loader".to_owned(), Val::map(Vec::new())),
                ])
            }
            ("importlib", "module_from_spec") => given.args.first()?.entry("%module")?,
            ("inspect", test @ ("isclass" | "isfunction")) => match given.args.first()? {
                Val::Class(_) => Val::Bool(test == "isclass"),
                Val::Func(_) => Val::Bool(test == "isfunction"),
                _ => return None,
            },
            ("inspect", "getmembers") => {
                let mut out = Vec::new();
                for (key, val) in self.members_of(given.args.first()?)? {
                    let kept = match given.get(1, "predicate") {
                        None => Some(true),
                        Some(test) => match test.ext_name() {
                            Some(("inspect", name)) => match name.as_str() {
                                "isclass" => Some(matches!(val, Val::Class(_))),
                                "isfunction" | "ismethod" | "iscoroutinefunction" | "isroutine" => {
                                    Some(matches!(val, Val::Func(_)))
                                }
                                "ismodule" => Some(matches!(val, Val::Module(_))),
                                _ => None,
                            },
                            _ => self
                                .call_val(&test, Given::of(vec![val.clone()]), at)
                                .truthy(),
                        },
                    };
                    if kept != Some(false) {
                        out.push(Val::list(vec![Val::str(key), val]));
                    }
                }
                Val::list(out)
            }
            _ => return None,
        })
    }

    /// 'package.module:name' and 'package.module.name'.
    pub(super) fn by_dotted_name(&self, dotted: &str, at: &Nd) -> Option<Val> {
        let whole = dotted.replace(':', ".");
        match self.project.resolve(&whole, 0, &at.f.rel) {
            Target::Library(_) => {}
            found => return Some(self.target_value(&found)),
        }
        if !whole.contains('.') {
            return Some(super::interp::library(&whole));
        }
        let (module, name) = whole.rsplit_once('.')?;
        match self.project.resolve(module, 0, &at.f.rel) {
            Target::File(rel) => self.module_name(self.load(&rel)?.id, name),
            _ => None,
        }
    }

    /// The names a module or class has, with their values.
    pub(super) fn members_of(&self, of: &Val) -> Option<Vec<(String, Val)>> {
        match of {
            Val::Module(id) => {
                let vars = self.module_at(*id).scope.vars.borrow().clone();
                let mut out: Vec<(String, Val)> = vars
                    .into_iter()
                    .map(|(k, v)| (k, self.settled_name(v)))
                    .collect();
                out.sort_by(|a, b| a.0.cmp(&b.0));
                Some(out)
            }
            Val::Class(class) => {
                let mut out = class.statics.borrow().clone();
                for near in class.line_up() {
                    for (name, func) in near.methods.borrow().iter() {
                        if !out.iter().any(|(n, _)| n == name) {
                            out.push((name.clone(), Val::Func(Rc::clone(func))));
                        }
                    }
                }
                Some(out)
            }
            Val::Inst(_) => {
                let names = self.names_of(of)?;
                Some(
                    names
                        .into_iter()
                        .map(|n| (n.clone(), self.get(of, &n, None)))
                        .collect(),
                )
            }
            _ => None,
        }
    }

    /// dir(self): the names an object has, in order.
    pub(super) fn names_of(&self, of: &Val) -> Option<Vec<String>> {
        let Val::Inst(inst) = of else {
            return Some(
                self.members_of(of)?
                    .into_iter()
                    .map(|(name, _)| name)
                    .collect(),
            );
        };
        let mut names: Vec<String> = inst.props.borrow().iter().map(|(n, _)| n.clone()).collect();
        for near in inst.class.line_up() {
            names.extend(near.methods.borrow().iter().map(|(n, _)| n.clone()));
            names.extend(near.statics.borrow().iter().map(|(n, _)| n.clone()));
        }
        names.retain(|n| !n.starts_with('%'));
        names.sort();
        names.dedup();
        Some(names)
    }
}
