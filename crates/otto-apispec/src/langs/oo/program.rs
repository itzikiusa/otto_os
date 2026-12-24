//! All files of a repository in one of the lowered languages, with lookups.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::config::Config;
use super::ir::*;
use super::room::{reading, too_deep};
use crate::langs::RepoFiles;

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

/// Where a name is looked up from.
#[derive(Debug, Clone)]
pub(crate) struct Scope {
    pub unit: Rc<Unit>,
    pub class: Option<Rc<Class>>,
}

/// Classes by the file and the class a name stands in, the name, and its number of
/// type arguments where that matters.
type Seen = HashMap<Rc<str>, HashMap<String, HashMap<String, Vec<(usize, Option<Rc<Class>>)>>>>;

/// A type and its parents, each with the class it stands for.
pub(crate) type Lineage = Vec<(Rc<Class>, Type)>;

/// Most types whose lineage is kept.
const MOST_LINES: usize = 50_000;

pub(crate) struct Program {
    pub units: Vec<Rc<Unit>>,
    pub config: Config,
    by_file: HashMap<Rc<str>, Rc<Unit>>,
    classes: HashMap<String, Rc<Class>>,
    /// Identities of classes with type parameters, by the name the source writes.
    generic: HashMap<String, Vec<String>>,
    /// Names that stand for several classes with different type parameters.
    twins: HashSet<String>,
    by_name: HashMap<String, Vec<Rc<Class>>>,
    /// Files with a top-level value of a name.
    top_values: HashMap<String, Vec<Rc<Unit>>>,
    /// Functions that need no instance: top-level, extension and static ones.
    funcs: HashMap<String, Vec<Rc<Func>>>,
    children: RefCell<HashMap<String, Vec<Rc<Class>>>>,
    /// What names meant so far.
    seen: RefCell<Seen>,
    /// The lineages of types and the parents of classes that were asked for.
    lines: RefCell<HashMap<Type, Rc<Lineage>>>,
    above: RefCell<HashMap<String, Rc<Vec<Type>>>>,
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
            reading(rel);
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
        let mut generic: HashMap<String, Vec<String>> = HashMap::new();
        let mut twins = HashSet::new();
        for unit in &units {
            for class in unit.classes.iter().filter(|c| c.fq.contains(ARITY)) {
                let name = plain_name(&class.fq);
                let list = generic.entry(name.clone()).or_default();
                if !list.contains(&class.fq) {
                    list.push(class.fq.clone());
                }
                if list.len() > 1 || classes.contains_key(&name) {
                    twins.insert(class.name.clone());
                }
            }
        }
        let mut top_values: HashMap<String, Vec<Rc<Unit>>> = HashMap::new();
        for unit in &units {
            for field in &unit.fields {
                let holders = top_values.entry(field.name.clone()).or_default();
                holders.push(Rc::clone(unit));
            }
        }
        Self {
            top_values,
            units,
            config,
            by_file,
            classes,
            generic,
            twins,
            by_name,
            funcs,
            children: RefCell::new(HashMap::new()),
            seen: RefCell::default(),
            lines: RefCell::default(),
            above: RefCell::default(),
            string_enums: false,
        }
    }

    pub fn unit(&self, file: &str) -> Option<&Rc<Unit>> {
        self.by_file.get(file)
    }

    /// The class of an identity, or of a full name as the source writes it.
    pub fn class(&self, fq: &str) -> Option<&Rc<Class>> {
        self.known(fq, None)
    }

    /// The class of a full name. With `arity` only one with so many type
    /// parameters.
    fn known(&self, name: &str, arity: Option<usize>) -> Option<&Rc<Class>> {
        let of = |c: &&Rc<Class>| arity.is_none_or(|n| c.generics.len() == n);
        self.classes.get(name).filter(of).or_else(|| {
            let mut list = self.generic.get(name)?.iter();
            list.find_map(|fq| self.classes.get(fq).filter(of))
        })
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
                    if let Some(p) = self.parent_class(&class, parent, &scope) {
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

    /// The class a written name without type arguments means, seen from a scope.
    pub fn find_class(&self, name: &str, scope: &Scope) -> Option<Rc<Class>> {
        self.find(name, 0, scope)
    }

    /// The class a written type means, seen from a scope.
    pub fn type_class(&self, ty: &Type, scope: &Scope) -> Option<Rc<Class>> {
        self.find(&ty.name, ty.args.len(), scope)
    }

    /// The class a parent in the declaration of `class` means. No class is its own
    /// parent: one of the same name comes from a library.
    pub fn parent_class(&self, class: &Class, parent: &Type, scope: &Scope) -> Option<Rc<Class>> {
        self.type_class(parent, scope).filter(|p| p.fq != class.fq)
    }

    /// Where several classes share a name, the number of type arguments decides.
    fn find(&self, name: &str, args: usize, scope: &Scope) -> Option<Rc<Class>> {
        let twins = self.twins.contains(last_part(name));
        let args = if twins { args } else { 0 };
        let around = scope.class.as_ref().map_or("", |c| c.fq.as_str());
        let mut seen = self.seen.borrow_mut();
        let file = seen.entry(Rc::clone(&scope.unit.file)).or_default();
        let known = file.get(around).and_then(|place| place.get(name));
        if let Some((_, class)) = known.into_iter().flatten().find(|k| k.0 == args) {
            return class.clone();
        }
        let exact = twins.then(|| self.lookup(name, Some(args), scope));
        let class = exact.flatten().or_else(|| self.lookup(name, None, scope));
        let place = file.entry(around.to_owned()).or_default();
        let known = place.entry(name.to_owned()).or_default();
        known.push((args, class.clone()));
        class
    }

    fn lookup(&self, name: &str, arity: Option<usize>, scope: &Scope) -> Option<Rc<Class>> {
        if name.is_empty() {
            return None;
        }
        // An identity says itself how many there are.
        let arity = arity.filter(|_| !self.classes.contains_key(name) || !name.contains(ARITY));
        if let Some(class) = self.known(name, arity) {
            return Some(Rc::clone(class));
        }
        // Nested in the class or one around it.
        let mut around = scope.class.as_ref().map(|c| c.fq.clone());
        while let Some(outer) = around {
            if let Some(class) = self.known(&format!("{outer}.{name}"), arity) {
                return Some(Rc::clone(class));
            }
            if let Some(class) = self.classes.get(&outer) {
                if class.name == name && arity.is_none_or(|n| class.generics.len() == n) {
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
                if let Some(class) = self.known(&below(import.path.clone()), arity) {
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
        if let Some(class) = self.known(&own, arity) {
            return Some(Rc::clone(class));
        }
        for import in scope.unit.imports.iter().filter(|i| i.all) {
            if let Some(class) = self.known(&format!("{}.{name}", import.path), arity) {
                return Some(Rc::clone(class));
            }
        }
        // C# sees the namespaces around its own, and global usings of other files.
        let mut pkg = scope
            .class
            .as_ref()
            .map_or(scope.unit.pkg.clone(), |c| c.pkg.clone());
        while !pkg.is_empty() {
            if let Some(class) = self.known(&format!("{pkg}.{name}"), arity) {
                return Some(Rc::clone(class));
            }
            pkg = pkg
                .rsplit_once('.')
                .map_or(String::new(), |(up, _)| up.to_owned());
        }
        let named = self.by_name.get(last_part(name)).into_iter().flatten();
        let fits: Vec<&Rc<Class>> = named
            .filter(|c| arity.is_none_or(|n| c.generics.len() == n))
            .collect();
        match fits.as_slice() {
            [only] if scope.unit.tongue == Tongue::CSharp || rest.is_some() => {
                Some(Rc::clone(only))
            }
            // A star import of a parent package or a generated copy.
            [only] if only.pkg.is_empty() => Some(Rc::clone(only)),
            _ => None,
        }
    }

    /// Replace the class names of a type by identities, and type parameters by
    /// what `bound` says.
    pub fn resolve(&self, ty: &Type, scope: &Scope, bound: &[(String, Type)]) -> Type {
        if too_deep(&scope.unit.file, 1) {
            return Type::default();
        }
        if ty.args.is_empty() {
            if let Some((_, to)) = bound.iter().find(|(name, _)| *name == ty.name) {
                let mut to = to.clone();
                to.nullable |= ty.nullable;
                return to;
            }
        }
        let name = match self.type_class(ty, scope) {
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

    /// A parent of `class` with its names resolved.
    fn parent_type(
        &self,
        class: &Class,
        parent: &Type,
        scope: &Scope,
        bound: &[(String, Type)],
    ) -> Type {
        let mut out = self.resolve(parent, scope, bound);
        if out.name == class.fq {
            out.name.clone_from(&parent.name);
        }
        out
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
    pub fn lineage(&self, ty: &Type) -> Lineage {
        self.line(ty).to_vec()
    }

    /// The same without a copy: this is asked for at every step of an evaluation.
    pub fn line(&self, ty: &Type) -> Rc<Lineage> {
        if let Some(known) = self.lines.borrow().get(ty) {
            return Rc::clone(known);
        }
        let line = Rc::new(self.follow(ty));
        let mut lines = self.lines.borrow_mut();
        if lines.len() < MOST_LINES {
            lines.insert(ty.clone(), Rc::clone(&line));
        }
        line
    }

    fn follow(&self, ty: &Type) -> Lineage {
        let mut out: Lineage = Vec::new();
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
                    todo.push(self.parent_type(&class, parent, &scope, &bound));
                }
            }
            out.push((class, at));
        }
        out
    }

    /// Every parent, those outside the repository included, as resolved types.
    pub fn ancestors(&self, class: &Rc<Class>) -> Vec<Type> {
        self.parents(class).to_vec()
    }

    fn parents(&self, class: &Rc<Class>) -> Rc<Vec<Type>> {
        if let Some(known) = self.above.borrow().get(&class.fq) {
            return Rc::clone(known);
        }
        let mut out: Vec<Type> = Vec::new();
        for (c, ty) in self.line(&Type::plain(&class.fq)).iter() {
            let bound = Self::bind(c, ty);
            if let Some(scope) = self.scope_of(c) {
                for parent in &c.parents {
                    let resolved = self.parent_type(c, parent, &scope, &bound);
                    if !out.contains(&resolved) {
                        out.push(resolved);
                    }
                }
            }
        }
        let out = Rc::new(out);
        let mut above = self.above.borrow_mut();
        above.insert(class.fq.clone(), Rc::clone(&out));
        out
    }

    /// The parent with this simple name, wherever it is in the lineage.
    pub fn ancestor(&self, class: &Rc<Class>, names: &[&str]) -> Option<Type> {
        self.parents(class)
            .iter()
            .find(|t| names.contains(&t.simple()))
            .cloned()
    }

    /// A method of a class or its parents.
    pub fn find_method(&self, ty: &Type, name: &str, args: usize) -> Option<(Rc<Func>, Type)> {
        let mut loose = None;
        for (class, at) in self.line(ty).iter() {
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
                    return Some((Rc::clone(method), at.clone()));
                }
                if loose.is_none() || method.body.is_some() {
                    loose = Some((Rc::clone(method), at.clone()));
                }
            }
        }
        loose
    }

    pub fn find_field(&self, ty: &Type, name: &str) -> Option<(Rc<Class>, usize, Type)> {
        for (class, at) in self.line(ty).iter() {
            if let Some(i) = class.fields.iter().position(|f| f.name == name) {
                return Some((Rc::clone(class), i, at.clone()));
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
        let holders = self.top_values.get(name).into_iter().flatten();
        holders.filter(|u| imported(u)).find_map(find)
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
