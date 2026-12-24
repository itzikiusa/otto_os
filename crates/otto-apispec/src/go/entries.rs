//! Which functions of a repository lead to routes, going by their text: those
//! that add some, and those that call one of them.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use super::routes::{is_register_name, verb};
use super::static_types::Owner;
use super::types::{named, no_binds, Ty};
use super::{stdlib, FnDecl, GoRepo};
use crate::ast::{self, Nd};

/// A function that is worth running to find routes.
pub(super) struct Candidate {
    pub decl: Rc<FnDecl>,
    pub takes_router: bool,
    pub calls: HashSet<String>,
    /// It adds routes itself, not only through others.
    pub adds: bool,
}

/// The package of an interface, and all its methods.
type Interface = (String, Rc<HashSet<String>>);

/// What is known to lead to routes so far.
#[derive(Default)]
struct Leads {
    /// Functions as `package name`.
    functions: HashSet<String>,
    /// Methods by name, with the packages their types are in.
    methods: HashMap<String, HashSet<String>>,
    /// Interfaces by the names of their methods: the package and all methods.
    interfaces: HashMap<String, Vec<Interface>>,
    /// Methods of interfaces that one of these can be behind.
    behind: HashSet<(String, String)>,
    /// Packages of the repository that a package imports.
    imports: HashMap<String, HashSet<String>>,
    /// Packages that one of these is in.
    packages: HashSet<String>,
    /// Packages that name no framework and call one of these.
    starts: HashSet<String>,
}

impl Leads {
    fn add(&mut self, decl: &FnDecl, repo: &GoRepo) {
        let pkg = decl.nd.f.pkg.clone();
        self.packages.insert(pkg.clone());
        if let Some((_, ty)) = &decl.recv {
            let packages = self.methods.entry(decl.name.clone()).or_default();
            // Behind an interface a method is called where only that is known.
            for (place, names) in self.interfaces.get(&decl.name).into_iter().flatten() {
                if repo.may_implement(&pkg, ty, names) {
                    packages.insert(place.clone());
                    self.behind.insert((place.clone(), decl.name.clone()));
                }
            }
            packages.insert(pkg);
        }
        self.functions.insert(key(decl));
    }

    /// Whether a function of `pkg` calls something that leads to routes. A
    /// method counts when the package can know the type it belongs to.
    fn reached_by(&self, pkg: &str, calls: &HashSet<String>) -> bool {
        let nothing = HashSet::new();
        let seen = self.imports.get(pkg).unwrap_or(&nothing);
        calls.iter().any(|call| {
            if let Some(name) = call.strip_prefix('.') {
                let known = self.methods.get(name);
                return known.is_some_and(|p| p.contains(pkg) || !p.is_disjoint(seen));
            }
            match call.split_once(":.") {
                Some((place, name)) => self.behind.contains(&(place.to_owned(), name.to_owned())),
                None => self.functions.contains(call),
            }
        })
    }
}

impl GoRepo {
    /// The functions that add routes, and those that call one that does. A
    /// `Get(key)` of a cache looks like a route, so this asks for more: a path
    /// or a function to register. With them come the packages that only start
    /// what others make.
    pub(super) fn candidates(&self) -> (Vec<Candidate>, HashSet<String>) {
        let mut open: Vec<Candidate> = Vec::new();
        let mut leads = Leads::default();
        let mut rest: Vec<(String, HashSet<String>)> = Vec::new();
        for dir in self.own_dirs() {
            if self.dir_has(&dir, super::routes::may_hold_routes) || self.uses_web_library(&dir) {
                self.functions_of(&self.dir_key(&dir), &mut open, &mut leads);
            } else {
                rest.push((self.dir_key(&dir), self.quick_imports(&dir)));
            }
        }
        let names: HashSet<String> = open.iter().map(|c| c.decl.name.clone()).collect();
        let mut found: HashSet<(usize, u32)> = HashSet::new();
        open.retain(|c| !self.adapts(&c.decl));
        open.retain_mut(|c| {
            let answers = !c.takes_router && self.takes_request(&c.decl);
            let adds = c.takes_router || self.adds_routes(&c.decl.nd, &names, answers);
            // What answers a request does not add routes, unless it says so.
            if !adds {
                return !answers;
            }
            c.adds = true;
            leads.add(&c.decl, self);
            found.insert(c.decl.nd.id());
            true
        });
        loop {
            loop {
                let before = found.len();
                for c in &open {
                    let id = c.decl.nd.id();
                    if !found.contains(&id) && leads.reached_by(&c.decl.nd.f.pkg, &c.calls) {
                        leads.add(&c.decl, self);
                        found.insert(id);
                    }
                }
                if found.len() == before {
                    break;
                }
            }
            // A command that starts the server need not name a framework.
            let near = |imports: &HashSet<String>| !imports.is_disjoint(&leads.packages);
            let (more, others) = rest.into_iter().partition(|(_, imports)| near(imports));
            rest = others;
            let more: Vec<(String, HashSet<String>)> = more;
            if more.is_empty() {
                break;
            }
            for (key, _) in &more {
                self.functions_of(key, &mut open, &mut leads);
                leads.starts.insert(key.clone());
            }
        }
        open.retain(|c| found.contains(&c.decl.nd.id()));
        (open, leads.starts)
    }

    /// Whether a directory imports a library that is built on a framework: such
    /// a library can hand out a router with routes, and nothing else is to be
    /// seen of it.
    fn uses_web_library(&self, dir: &str) -> bool {
        self.dir_has(dir, |text| {
            let head = text.split("\nfunc ").next().unwrap_or(text);
            let mut quoted = head.lines().filter_map(|l| l.split('"').nth(1));
            quoted.any(|path| {
                let library = path
                    .split('/')
                    .next()
                    .is_some_and(|host| host.contains('.'));
                library && !self.is_own(path) && self.library_names_framework(path)
            })
        })
    }

    /// The packages a directory imports, by a look at its text.
    fn quick_imports(&self, dir: &str) -> HashSet<String> {
        let found = RefCell::new(HashSet::new());
        self.dir_has(dir, |text| {
            let head = text.split("\nfunc ").next().unwrap_or(text);
            let quoted = head.lines().filter_map(|l| l.split('"').nth(1));
            let own = quoted.filter(|p| self.is_own(p)).map(str::to_owned);
            found.borrow_mut().extend(own);
            false
        });
        found.into_inner()
    }

    /// Everything a package declares that can lead to routes.
    fn functions_of(&self, key: &str, open: &mut Vec<Candidate>, leads: &mut Leads) {
        let Some(pkg) = self.pkg(key) else {
            return;
        };
        let specs = pkg.files.iter().flat_map(Self::imports);
        let paths = specs.filter_map(|s| ast::string_value(&s.field("path")?));
        let own: HashSet<String> = paths.filter(|p| self.is_own(p)).collect();
        leads.imports.insert(key.to_owned(), own);
        for ty in pkg
            .types
            .values()
            .filter(|t| t.all("interface_type").len() == 1)
        {
            let methods = ty.all("method_elem");
            let names: HashSet<String> = methods.iter().map(|m| m.field_text("name")).collect();
            let names = Rc::new(names);
            for name in names.iter() {
                let known = leads.interfaces.entry(name.clone()).or_default();
                known.push((key.to_owned(), Rc::clone(&names)));
            }
        }
        let mut decls: Vec<Rc<FnDecl>> = pkg.funcs.values().map(Rc::clone).collect();
        decls.extend(pkg.methods.values().flat_map(|m| m.values().map(Rc::clone)));
        decls.sort_by(|a, b| (&a.nd.f.rel, a.nd.i).cmp(&(&b.nd.f.rel, b.nd.i)));
        for decl in decls {
            // What helps tests is no part of the service.
            let given = |p: &(String, Option<Nd>, bool)| {
                let ty = p.1.as_ref();
                ty.is_some_and(|t| t.text().trim_start_matches('*').starts_with("testing."))
            };
            let in_tests = key.ends_with("test") && key.len() > 4;
            let checks = in_tests || imports_one(&decl.nd, &["/ginkgo"]);
            if checks || Self::params(&decl.nd).iter().any(given) {
                continue;
            }
            let takes_router = self.any_param(&decl, |ty| stdlib::router_type(ty).is_some());
            open.push(Candidate {
                calls: self.called_keys(&decl.nd),
                takes_router,
                adds: false,
                decl,
            });
        }
    }

    /// Whether a type can be behind an interface with these methods. What it
    /// takes from an embedded type is not looked up.
    fn may_implement(&self, pkg: &str, ty: &str, names: &HashSet<String>) -> bool {
        let known = self.pkg(pkg);
        let own = known.as_ref().and_then(|p| p.methods.get(ty));
        if own.is_some_and(|own| names.iter().all(|n| own.contains_key(n))) {
            return true;
        }
        let Ty::Struct(body, binds) = self.underlying(&named(pkg, ty)) else {
            return false;
        };
        let fields = self.struct_fields(&body, &binds);
        fields.iter().any(|(_, embedded)| *embedded)
    }

    fn any_param(&self, decl: &FnDecl, wanted: impl Fn(&Ty) -> bool) -> bool {
        let params = Self::params(&decl.nd);
        let mut types = params.iter().filter_map(|(_, ty, _)| ty.as_ref());
        types.any(|t| wanted(&self.ty(t, &no_binds())))
    }

    /// Whether a function gets a request, also in a type of its own around it.
    fn takes_request(&self, decl: &FnDecl) -> bool {
        self.any_param(decl, |ty| self.holds_request(ty, 0))
    }

    fn holds_request(&self, ty: &Ty, depth: u8) -> bool {
        if stdlib::ctx_type(ty).is_some() {
            return true;
        }
        let Ty::Named(n) = ty.base() else {
            return false;
        };
        if depth > 2 || !self.is_own(&n.pkg) {
            return false;
        }
        let Ty::Struct(body, binds) = self.underlying(ty.base()) else {
            return false;
        };
        let fields = self.struct_fields(&body, &binds);
        fields.iter().any(|(field, embedded)| {
            stdlib::ctx_type(&field.ty).is_some()
                || (*embedded && self.holds_request(&field.ty, depth + 1))
        })
    }

    /// What an adapter for Huma adds has got its path from Huma.
    fn adapts(&self, decl: &FnDecl) -> bool {
        decl.recv.is_some()
            && decl.name == "Handle"
            && Self::params(&decl.nd).len() == 2
            && self.any_param(decl, |ty| ty.is_named(stdlib::is_huma, &["Operation"]))
    }

    /// What a function calls: `package name` or, for a method,
    /// `package type.name`, `package:.name` when the type is an interface of
    /// that package, and `.name` when it is not clear.
    pub(super) fn called_keys(&self, node: &Nd) -> HashSet<String> {
        let calls = node.all("call_expression");
        let targets = calls.iter().filter_map(|c| c.field("function"));
        let generic = node.all("type_conversion_expression");
        let generic = generic.iter().filter_map(|c| self.generic_callee(c));
        let generic = generic.map(|(pkg, name, _)| format!("{pkg} {name}"));
        targets
            .map(|f| match f.kind() {
                "index_expression" => f.field("operand").unwrap_or(f),
                "type_instantiation_expression" => f.field("type").unwrap_or(f),
                _ => f,
            })
            .map(|f| {
                if f.is("identifier") {
                    return format!("{} {}", node.f.pkg, f.text());
                }
                if !f.is("selector_expression") {
                    return String::new();
                }
                let name = f.field_text("field");
                match self.package_of(&f) {
                    Some(pkg) if self.is_own(&pkg) => return format!("{pkg} {name}"),
                    Some(_) => return String::new(),
                    None => {}
                }
                match f.field("operand").map(|o| self.owner_of(&o, &name)) {
                    Some(Owner::Own(pkg, ty)) => format!("{pkg} {ty}.{name}"),
                    Some(Owner::Interface(pkg)) => format!("{pkg}:.{name}"),
                    // Nothing in a library leads to the routes of a service.
                    Some(Owner::Foreign) => String::new(),
                    _ => format!(".{name}"),
                }
            })
            .filter(|key| !key.is_empty())
            .chain(generic)
            .collect()
    }
}

/// How `called_keys` names a function it knows for sure.
pub(super) fn key(decl: &FnDecl) -> String {
    let (pkg, name) = (&decl.nd.f.pkg, &decl.name);
    match &decl.recv {
        Some((_, ty)) => format!("{pkg} {ty}.{name}"),
        None => format!("{pkg} {name}"),
    }
}

impl GoRepo {
    /// Whether a function adds routes itself. `names` are the functions there are;
    /// one that answers a request has to name a path.
    fn adds_routes(&self, node: &Nd, names: &HashSet<String>, answers: bool) -> bool {
        let framework = !answers && {
            let specs = GoRepo::imports(&node.f);
            let mut paths = specs.iter().filter_map(|s| s.field("path"));
            paths.any(|p| ast::string_value(&p).is_some_and(|p| stdlib::is_framework(&p)))
        };
        let serves = |c: &Nd| c.field_text("type") == "http.Server";
        if node.all("composite_literal").iter().any(serves) {
            return true;
        }
        node.all("call_expression").iter().any(|call| {
            let Some(f) = call.field("function") else {
                return false;
            };
            let f = match f.kind() {
                "index_expression" => f.field("operand").unwrap_or(f),
                "type_instantiation_expression" => f.field("type").unwrap_or(f),
                _ => f,
            };
            if !f.is("selector_expression") {
                return false;
            }
            if !answers && self.library_makes_router(&f) {
                return true;
            }
            let name = f.field_text("field");
            // `db.Table("seeds").Group("kind")` is a query.
            let from = f.field_text("operand");
            let query = [".Select(", ".Where(", ".Model(", ".Table("];
            if name == "Group" && query.iter().any(|q| from.contains(q)) {
                return false;
            }
            let args = call.field("arguments").map(|a| a.kids());
            // `r.Route("/seeds").Get(list)`, but not `cache.Get(seed.ID)`.
            let args = args.unwrap_or_default();
            let sole = args.len() == 1 && verb(&name).is_some() && !from.contains("\"/");
            !sole
                && (adds(&name, &args, framework, names)
                    || self.adds_at_constant(&name, &args, names))
        })
    }

    /// `app.Get(ordersPath, list)` in a file that names no framework: the path is
    /// a constant, and the last argument a function.
    fn adds_at_constant(&self, name: &str, args: &[Nd], names: &HashSet<String>) -> bool {
        let (Some(first), Some(last)) = (args.first(), args.last()) else {
            return false;
        };
        if args.len() < 2 || !is_register_name(name) || !is_function(last, names) {
            return false;
        }
        let text = self.text_of(first, 0);
        text.is_some_and(|t| {
            t.contains('/') && !t.contains("://") && !t.contains(char::is_whitespace)
        })
    }
}

/// Whether the file of a node imports a package with one of these in its path.
fn imports_one(node: &Nd, parts: &[&str]) -> bool {
    let specs = GoRepo::imports(&node.f);
    let mut paths = specs.iter().map(|s| s.field_text("path"));
    paths.any(|path| parts.iter().any(|p| path.contains(p)))
}

fn is_function(n: &Nd, names: &HashSet<String>) -> bool {
    match n.kind() {
        "func_literal" => true,
        "identifier" => names.contains(n.text()),
        "selector_expression" => names.contains(&n.field_text("field")),
        _ => false,
    }
}

/// Whether a call adds a route or a group, or serves them.
fn adds(name: &str, args: &[Nd], framework: bool, names: &HashSet<String>) -> bool {
    let is_text = |n: &Nd| n.kind().ends_with("string_literal");
    // `"/seeds"`, or `"GET www.a.example/seeds"` for the standard library.
    let handles = matches!(name, "Handle" | "HandleFunc") && args.len() == 2;
    let is_path = |n: &Nd| {
        let text = n.text();
        let slash = text.contains("\"/") || text.contains("`/");
        slash || handles && is_text(n) && text.contains('/')
    };
    let Some(last) = args.last() else {
        return false;
    };
    // `cache.Get(ctx, key)` and `files.Put(ctx, folder+"/"+name, data)`
    let given = args[0].text();
    if given == "ctx" || given.ends_with(".Context()") || given.starts_with("context.") {
        return false;
    }
    let path = args.iter().take(2).any(is_path);
    let function = args.iter().any(|a| is_function(a, names));
    if name.starts_with("ListenAndServe") || matches!(name, "Serve" | "ServeTLS") {
        return framework;
    }
    if name == "Query" {
        return path && args.len() > 1;
    }
    if !is_register_name(name) {
        return false;
    }
    let groups = matches!(name, "Group" | "Route" | "Party" | "PartyFunc" | "Mount");
    let fills = groups && last.is("func_literal");
    if path || fills || (framework && function) {
        return true;
    }
    if !framework {
        return false;
    }
    // `header.Get("Accept")` reads something.
    let value = is_text(last) || last.kind().ends_with("_literal") && !last.is("func_literal");
    match name {
        // `e.Add(method, path, handler)` and `container.Add(service)`, but not
        // `header.Add(name, value)` or `now.Add(time.Hour)`.
        "Add" if args.len() == 1 => imports_one(last, &["go-restful"]),
        "Add" => args.len() != 2 && !value && !last.is("composite_literal"),
        "With" => false,
        "Group" | "Route" | "Party" | "PathPrefix" | "Mount" | "Use" | "Register" | "Include"
        | "AddNamespace" | "NewNamespace" | "NewGroup" | "Methods" | "Path" | "AutoRegister"
        | "AddRoutes" | "AddRoute" | "AutoRouter" => true,
        _ => args.len() >= 2 && !value,
    }
}
