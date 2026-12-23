//! All files of a repository in one of the lowered languages, with lookups.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::config::Config;
use super::ir::*;
use crate::langs::RepoFiles;

/// Stack for reading: syntax trees and call chains are followed by recursion.
const STACK_BYTES: usize = 256 * 1024 * 1024;

/// The files a reading needs, taken from the repository up front.
pub(crate) struct Input {
    pub sources: Vec<(String, String)>,
    pub config: Config,
}

impl Input {
    pub fn gather(repo: &RepoFiles, extensions: &[&str]) -> Self {
        Self {
            sources: texts(repo, extensions),
            config: Config::read(repo),
        }
    }
}

/// Path and text of every source file with one of these extensions.
pub(crate) fn texts(repo: &RepoFiles, extensions: &[&str]) -> Vec<(String, String)> {
    repo.sources(extensions)
        .into_iter()
        .filter_map(|rel| {
            let text = repo.text(rel)?;
            let text = text
                .strip_prefix('\u{feff}')
                .map_or_else(|| text.clone(), str::to_owned);
            Some((rel.to_owned(), text))
        })
        .collect()
}

/// Run `work` on a thread with room for deep recursion.
pub(crate) fn with_room<T: Send>(work: impl FnOnce() -> T + Send) -> Option<T> {
    std::thread::scope(|scope| {
        std::thread::Builder::new()
            .name("apispec-read".to_owned())
            .stack_size(STACK_BYTES)
            .spawn_scoped(scope, work)
            .ok()?
            .join()
            .ok()
    })
}

/// Where a name is looked up from.
#[derive(Debug, Clone)]
pub(crate) struct Scope {
    pub unit: Rc<Unit>,
    pub class: Option<Rc<Class>>,
}

pub(crate) struct Program {
    pub units: Vec<Rc<Unit>>,
    pub config: Config,
    by_file: HashMap<Rc<str>, Rc<Unit>>,
    classes: HashMap<String, Rc<Class>>,
    by_name: HashMap<String, Vec<Rc<Class>>>,
    /// Functions that need no instance: top-level, extension and static ones.
    funcs: HashMap<String, Vec<Rc<Func>>>,
    children: RefCell<HashMap<String, Vec<Rc<Class>>>>,
    /// C#: enums are written by name because a converter is registered.
    pub string_enums: bool,
}

impl Program {
    /// Parse the sources an [`Input`] gathered.
    pub fn load(sources: Vec<(String, String)>, config: Config) -> Self {
        let mut units = Vec::new();
        let mut fsharp = Vec::new();
        let mut string_enums = false;
        for (rel, text) in sources {
            let rel = rel.as_str();
            string_enums |= text.contains("new JsonStringEnumConverter")
                || text.contains("new StringEnumConverter");
            if rel.ends_with(".fs") {
                fsharp.push(super::lower_fsharp::lower(&text, rel));
                continue;
            }
            let unit = if rel.ends_with(".java") {
                super::lower_java::lower(text, rel)
            } else if rel.ends_with(".kt") || rel.ends_with(".kts") {
                super::lower_kotlin::lower(&text, rel)
            } else {
                super::lower_csharp::lower(text, rel)
            };
            units.extend(unit.map(Rc::new));
        }
        super::lower_fsharp::link(&mut fsharp);
        units.extend(fsharp.into_iter().map(Rc::new));
        let mut out = Self::new(units, config);
        out.string_enums = string_enums;
        out
    }

    pub fn new(units: Vec<Rc<Unit>>, config: Config) -> Self {
        let mut by_file = HashMap::new();
        let mut classes: HashMap<String, Rc<Class>> = HashMap::new();
        let mut by_name: HashMap<String, Vec<Rc<Class>>> = HashMap::new();
        let mut funcs: HashMap<String, Vec<Rc<Func>>> = HashMap::new();
        for unit in &units {
            by_file.insert(Rc::clone(&unit.file), Rc::clone(unit));
            for func in &unit.funcs {
                funcs
                    .entry(func.name.clone())
                    .or_default()
                    .push(Rc::clone(func));
            }
            for class in &unit.classes {
                match classes.get(&class.fq) {
                    // The parts of a C# partial class make one class.
                    Some(known) if class.is("partial") => {
                        let merged = Rc::new(merge(known, class));
                        if let Some(list) = by_name.get_mut(&class.name) {
                            list.retain(|c| c.fq != class.fq);
                            list.push(Rc::clone(&merged));
                        }
                        classes.insert(class.fq.clone(), merged);
                    }
                    Some(_) => {}
                    None => {
                        classes.insert(class.fq.clone(), Rc::clone(class));
                        if !class.fq.contains('#') {
                            by_name
                                .entry(class.name.clone())
                                .or_default()
                                .push(Rc::clone(class));
                        }
                    }
                }
                for method in &class.methods {
                    let extends = method
                        .params
                        .first()
                        .is_some_and(|p| p.mods.iter().any(|m| m == "this"));
                    if method.receiver.is_some() || extends {
                        funcs
                            .entry(method.name.clone())
                            .or_default()
                            .push(Rc::clone(method));
                    }
                }
            }
        }
        Self {
            units,
            config,
            by_file,
            classes,
            by_name,
            funcs,
            children: RefCell::new(HashMap::new()),
            string_enums: false,
        }
    }

    pub fn unit(&self, file: &str) -> Option<&Rc<Unit>> {
        self.by_file.get(file)
    }

    pub fn class(&self, fq: &str) -> Option<&Rc<Class>> {
        self.classes.get(fq)
    }

    /// Every class once, partial ones merged, in file order.
    pub fn all_classes(&self) -> Vec<Rc<Class>> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for unit in &self.units {
            for class in &unit.classes {
                if seen.insert(class.fq.clone()) {
                    if let Some(c) = self.classes.get(&class.fq) {
                        out.push(Rc::clone(c));
                    }
                }
            }
        }
        out
    }

    pub fn scope_of(&self, class: &Rc<Class>) -> Option<Scope> {
        Some(Scope {
            unit: Rc::clone(self.unit(&class.file)?),
            class: Some(Rc::clone(class)),
        })
    }

    pub fn func_scope(&self, func: &Func) -> Option<Scope> {
        Some(Scope {
            unit: Rc::clone(self.unit(&func.file)?),
            class: func.owner.as_ref().and_then(|o| self.class(o)).cloned(),
        })
    }

    /// Classes that extend or implement one, directly or not, without
    /// anonymous ones.
    pub fn subclasses(&self, fq: &str) -> Vec<Rc<Class>> {
        if self.children.borrow().is_empty() {
            let mut children: HashMap<String, Vec<Rc<Class>>> = HashMap::new();
            for class in self.all_classes() {
                if class.fq.contains('#') {
                    continue;
                }
                let Some(scope) = self.scope_of(&class) else {
                    continue;
                };
                for parent in &class.parents {
                    if let Some(p) = self.find_class(&parent.name, &scope) {
                        children
                            .entry(p.fq.clone())
                            .or_default()
                            .push(Rc::clone(&class));
                    }
                }
            }
            // Not empty again, so that it is built once.
            children.entry(String::new()).or_default();
            *self.children.borrow_mut() = children;
        }
        let children = self.children.borrow();
        let mut out: Vec<Rc<Class>> = Vec::new();
        let mut todo = vec![fq.to_owned()];
        while let Some(at) = todo.pop() {
            for child in children.get(&at).into_iter().flatten() {
                if !out.iter().any(|c| c.fq == child.fq) {
                    out.push(Rc::clone(child));
                    todo.push(child.fq.clone());
                }
            }
        }
        out.sort_by(|a, b| (&a.file, a.line).cmp(&(&b.file, b.line)));
        out
    }

    /// The class a written name means, seen from a scope.
    pub fn find_class(&self, name: &str, scope: &Scope) -> Option<Rc<Class>> {
        if name.is_empty() {
            return None;
        }
        if let Some(class) = self.classes.get(name) {
            return Some(Rc::clone(class));
        }
        // Nested in the class or one around it.
        let mut around = scope.class.as_ref().map(|c| c.fq.clone());
        while let Some(outer) = around {
            if let Some(class) = self.classes.get(&format!("{outer}.{name}")) {
                return Some(Rc::clone(class));
            }
            if let Some(class) = self.classes.get(&outer) {
                if class.name == name {
                    return Some(Rc::clone(class));
                }
            }
            around = outer
                .rsplit_once('.')
                .map(|(up, _)| up.to_owned())
                .filter(|up| self.classes.contains_key(up));
        }
        let (first, rest) = match name.split_once('.') {
            Some((f, r)) => (f, Some(r)),
            None => (name, None),
        };
        let below = |base: String| match rest {
            Some(rest) => format!("{base}.{rest}"),
            None => base,
        };
        for import in scope.unit.imports.iter().filter(|i| !i.all) {
            let called = import.alias.as_deref().unwrap_or(last_part(&import.path));
            if called == first {
                if let Some(class) = self.classes.get(&below(import.path.clone())) {
                    return Some(Rc::clone(class));
                }
                // Named by an import, but not part of this repository.
                if rest.is_none() && import.alias.is_none() {
                    return None;
                }
            }
        }
        let own = if scope.unit.pkg.is_empty() {
            name.to_owned()
        } else {
            format!("{}.{name}", scope.unit.pkg)
        };
        if let Some(class) = self.classes.get(&own) {
            return Some(Rc::clone(class));
        }
        for import in scope.unit.imports.iter().filter(|i| i.all) {
            if let Some(class) = self.classes.get(&format!("{}.{name}", import.path)) {
                return Some(Rc::clone(class));
            }
        }
        // C# sees the namespaces around its own, and global usings of other files.
        let mut pkg = scope
            .class
            .as_ref()
            .map_or(scope.unit.pkg.clone(), |c| c.pkg.clone());
        while !pkg.is_empty() {
            if let Some(class) = self.classes.get(&format!("{pkg}.{name}")) {
                return Some(Rc::clone(class));
            }
            pkg = pkg
                .rsplit_once('.')
                .map_or(String::new(), |(up, _)| up.to_owned());
        }
        match self.by_name.get(last_part(name)).map(Vec::as_slice) {
            Some([only]) if scope.unit.tongue == Tongue::CSharp || rest.is_some() => {
                Some(Rc::clone(only))
            }
            // A star import of a parent package or a generated copy.
            Some([only]) if only.pkg.is_empty() => Some(Rc::clone(only)),
            _ => None,
        }
    }

    /// Replace the class names of a type by identities, and type parameters by
    /// what `bound` says.
    pub fn resolve(&self, ty: &Type, scope: &Scope, bound: &[(String, Type)]) -> Type {
        if ty.args.is_empty() {
            if let Some((_, to)) = bound.iter().find(|(name, _)| *name == ty.name) {
                let mut to = to.clone();
                to.nullable |= ty.nullable;
                return to;
            }
        }
        let name = match self.find_class(&ty.name, scope) {
            Some(class) => class.fq.clone(),
            None => ty.name.clone(),
        };
        Type {
            name,
            args: ty
                .args
                .iter()
                .map(|a| self.resolve(a, scope, bound))
                .collect(),
            nullable: ty.nullable,
            fields: ty
                .fields
                .iter()
                .map(|(n, t)| (n.clone(), self.resolve(t, scope, bound)))
                .collect(),
        }
    }

    /// Type parameters of a class matched with the arguments of a resolved type.
    pub fn bind(class: &Class, ty: &Type) -> Vec<(String, Type)> {
        class
            .generics
            .iter()
            .cloned()
            .zip(ty.args.iter().cloned())
            .collect()
    }

    /// A resolved class type followed by its parents, each with its own
    /// type arguments filled in.
    pub fn lineage(&self, ty: &Type) -> Vec<(Rc<Class>, Type)> {
        let mut out: Vec<(Rc<Class>, Type)> = Vec::new();
        let mut todo = vec![ty.clone()];
        while let Some(at) = todo.pop() {
            let Some(class) = self.class(&at.name).cloned() else {
                continue;
            };
            if out.len() > 40 || out.iter().any(|(c, _)| c.fq == class.fq) {
                continue;
            }
            let bound = Self::bind(&class, &at);
            if let Some(scope) = self.scope_of(&class) {
                for parent in class.parents.iter().rev() {
                    todo.push(self.resolve(parent, &scope, &bound));
                }
            }
            out.push((class, at));
        }
        out
    }

    /// Every parent, those outside the repository included, as resolved types.
    pub fn ancestors(&self, class: &Rc<Class>) -> Vec<Type> {
        let mut out: Vec<Type> = Vec::new();
        for (c, ty) in self.lineage(&Type::plain(&class.fq)) {
            let bound = Self::bind(&c, &ty);
            if let Some(scope) = self.scope_of(&c) {
                for parent in &c.parents {
                    let resolved = self.resolve(parent, &scope, &bound);
                    if !out.contains(&resolved) {
                        out.push(resolved);
                    }
                }
            }
        }
        out
    }

    /// The parent with this simple name, wherever it is in the lineage.
    pub fn ancestor(&self, class: &Rc<Class>, names: &[&str]) -> Option<Type> {
        self.ancestors(class)
            .into_iter()
            .find(|t| names.contains(&t.simple()))
    }

    /// A method of a class or its parents.
    pub fn find_method(&self, ty: &Type, name: &str, args: usize) -> Option<(Rc<Func>, Type)> {
        let mut loose = None;
        for (class, at) in self.lineage(ty) {
            for method in class.methods.iter().filter(|m| m.name == name) {
                let needed = method
                    .params
                    .iter()
                    .filter(|p| p.default.is_none() && !p.mods.iter().any(|m| m == "vararg"))
                    .count();
                if method.body.is_some()
                    && args >= needed
                    && args <= method.params.len().max(needed)
                {
                    return Some((Rc::clone(method), at));
                }
                if loose.is_none() || method.body.is_some() {
                    loose = Some((Rc::clone(method), at.clone()));
                }
            }
        }
        loose
    }

    pub fn find_field(&self, ty: &Type, name: &str) -> Option<(Rc<Class>, usize, Type)> {
        for (class, at) in self.lineage(ty) {
            if let Some(i) = class.fields.iter().position(|f| f.name == name) {
                return Some((class, i, at));
            }
        }
        None
    }

    /// Functions that need no instance, nearest first.
    pub fn functions(&self, name: &str, scope: &Scope) -> Vec<Rc<Func>> {
        let mut out: Vec<Rc<Func>> = self.funcs.get(name).cloned().unwrap_or_default();
        out.sort_by_key(|f| {
            let pkg = self
                .unit(&f.file)
                .map(|u| u.pkg.clone())
                .unwrap_or_default();
            if *f.file == *scope.unit.file {
                0
            } else if pkg == scope.unit.pkg {
                1
            } else if scope
                .unit
                .imports
                .iter()
                .any(|i| i.path == format!("{pkg}.{name}") || (i.all && i.path == pkg))
            {
                2
            } else {
                3
            }
        });
        out
    }

    /// A top-level value.
    pub fn top_value(&self, name: &str, scope: &Scope) -> Option<(Rc<Unit>, usize)> {
        let find = |u: &Rc<Unit>| {
            u.fields
                .iter()
                .position(|f| f.name == name)
                .map(|i| (Rc::clone(u), i))
        };
        if let Some(found) = find(&scope.unit) {
            return Some(found);
        }
        let imported =
            |u: &Rc<Unit>| {
                u.pkg == scope.unit.pkg
                    || scope.unit.imports.iter().any(|i| {
                        i.path == format!("{}.{name}", u.pkg) || (i.all && i.path == u.pkg)
                    })
            };
        self.units.iter().filter(|u| imported(u)).find_map(find)
    }

    /// Classes with an annotation.
    pub fn annotated(&self, names: &[&str]) -> Vec<Rc<Class>> {
        self.all_classes()
            .into_iter()
            .filter(|c| has_anno(&c.annos, names))
            .collect()
    }

    /// Whether any file imports something below one of these packages.
    pub fn uses(&self, prefixes: &[&str]) -> bool {
        self.units
            .iter()
            .any(|u| prefixes.iter().any(|p| u.imports_from(p)))
    }
}

fn merge(a: &Class, b: &Class) -> Class {
    let mut out = a.clone();
    out.fields.extend(b.fields.iter().cloned());
    out.methods.extend(b.methods.iter().cloned());
    out.ctors.extend(b.ctors.iter().cloned());
    out.parents.extend(b.parents.iter().cloned());
    out.annos.extend(b.annos.iter().cloned());
    if out.super_args.is_empty() {
        out.super_args.clone_from(&b.super_args);
    }
    out
}
