//! Controllers: ASP.NET Core with and without attribute routes, MVC 5 and
//! Web API 2.

use std::collections::HashSet;
use std::rc::Rc;

use super::http::*;
use super::minimal::{attach, facts, guard_of, NAME};
use crate::langs::oo::annotated::*;
use crate::langs::oo::answers::{is_response, Style};
use crate::langs::oo::eval::{Val, Vm};
use crate::langs::oo::handler::{mime_named, Reading, JSON, TEXT};
use crate::langs::oo::ir::*;
use crate::langs::oo::program::Scope;
use crate::langs::oo::routes::{join, Guard, Origin, Web};
use crate::langs::oo::schema::{is_file, is_simple, problem, unwrap};
use crate::langs::oo::text::kebab;
use crate::model::{Place, Reply};

/// What kind of controller a class is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Family {
    /// ASP.NET Core with `[ApiController]`.
    Api,
    Mvc,
    /// System.Web.Http.
    Old,
    /// System.Web.Mvc.
    OldMvc,
}

impl Family {
    fn binding(self) -> Binding {
        match self {
            Family::Api => Binding::Api,
            Family::Old => Binding::Old,
            Family::Mvc | Family::OldMvc => Binding::Mvc,
        }
    }

    fn framework(self) -> &'static str {
        match self {
            Family::Api | Family::Mvc => NAME,
            Family::Old => "aspnet-webapi",
            Family::OldMvc => "aspnet-mvc",
        }
    }
}

/// A template written on a class or method, with the methods it is for.
#[derive(Debug, Clone, PartialEq)]
struct Pick {
    methods: Vec<String>,
    /// `None` when no template is given.
    template: Option<String>,
}

struct Setup<'a> {
    services: &'a HashSet<String>,
    /// Conventional routes: the pattern, its defaults and its area.
    patterns: Vec<Pattern>,
    old_patterns: Vec<Pattern>,
    /// `[controller]` is written in kebab case.
    kebab: bool,
    /// Where the version of an API is read from, and whether it must be there.
    versions: Vec<(Place, String)>,
    version_needed: bool,
}

struct Pattern {
    text: String,
    defaults: Vec<(String, Val)>,
    area: Option<String>,
}

pub(crate) fn read(w: &mut Web<'_>, vm: &Vm<'_>, services: &HashSet<String>) {
    let patterns = |w: &Web<'_>, kind: &str| -> Vec<Pattern> {
        facts(w, kind)
            .into_iter()
            .map(|k| Pattern {
                text: k.paths.first().cloned().unwrap_or_default(),
                defaults: match k.vals.get(1) {
                    Some(Val::Map(list)) => list.clone(),
                    _ => Vec::new(),
                },
                area: k.methods.first().cloned(),
            })
            .collect()
    };
    let setup = Setup {
        services,
        patterns: patterns(w, "conventional"),
        old_patterns: patterns(w, "http"),
        kebab: !facts(w, "kebab").is_empty(),
        versions: versions(w),
        version_needed: facts(w, "versions-optional").is_empty(),
    };
    let mut nodes: Vec<(&'static str, usize)> = Vec::new();
    for class in vm.prog.all_classes() {
        let Some(family) = family(vm, &class) else {
            continue;
        };
        let name = family.framework();
        let node = match nodes.iter().find(|(n, _)| *n == name) {
            Some((_, node)) => *node,
            None => {
                // Joined to the application when there is just one, for its
                // middleware.
                let node = w.node(name, Origin::Injected);
                if name == NAME {
                    attach(w, node, "controllers");
                }
                nodes.push((name, node));
                node
            }
        };
        controller(w, vm, node, &class, family, &setup);
    }
}

/// The parameters that carry the version of an API, `?api-version=` unless the
/// program says where it is.
fn versions(w: &Web<'_>) -> Vec<(Place, String)> {
    if facts(w, "versions").is_empty() {
        return Vec::new();
    }
    let Some(stated) = facts(w, "versions-reader").pop() else {
        return vec![(Place::Query, "api-version".to_owned())];
    };
    let place = |text: &String| {
        let (place, name) = text.split_once(':')?;
        let place = if place == "header" {
            Place::Header
        } else {
            Place::Query
        };
        Some((place, name.to_owned()))
    };
    stated.paths.iter().filter_map(place).collect()
}

fn family(vm: &Vm<'_>, class: &Rc<Class>) -> Option<Family> {
    if class.is_abstract()
        || class.kind != Kind::Class
        || class.is("static")
        || !class.generics.is_empty()
        || class.fq.contains('#')
        || has_anno(&class.annos, &["NonController"])
    {
        return None;
    }
    let parents = vm.prog.ancestors(class);
    let has = |names: &[&str]| parents.iter().any(|t| names.contains(&t.simple()));
    let lineage = vm.prog.lineage(&Type::plain(&class.fq));
    let old = |package: &str| {
        lineage
            .iter()
            .filter_map(|(c, _)| vm.prog.unit(&c.file))
            .any(|u| u.imports_from(package))
    };
    if has(&["ApiController"]) {
        return Some(Family::Old);
    }
    let annos = inherited(vm.prog, class);
    let marked = has_anno(&annos, &["ApiController", "Controller"]);
    if !marked
        && !has(&[
            "ControllerBase",
            "Controller",
            "ODataController",
            "AsyncController",
        ])
    {
        // By its name alone, as long as it is public and nothing else is known.
        let named = class.name.ends_with("Controller") && class.is("public") && parents.is_empty();
        let routed = class
            .methods
            .iter()
            .any(|m| m.annos.iter().any(|a| verb_of(a).is_some()));
        return (named && routed).then_some(Family::Mvc);
    }
    if old("System.Web.Mvc") {
        return Some(Family::OldMvc);
    }
    Some(if has_anno(&annos, &["ApiController"]) {
        Family::Api
    } else {
        Family::Mvc
    })
}

/// The methods an attribute limits an action to.
fn verb_of(a: &Anno) -> Option<Vec<String>> {
    let one = match a.name.as_str() {
        "HttpGet" => "GET",
        "HttpPost" => "POST",
        "HttpPut" => "PUT",
        "HttpDelete" => "DELETE",
        "HttpPatch" => "PATCH",
        "HttpHead" => "HEAD",
        "HttpOptions" => "OPTIONS",
        "AcceptVerbs" | "HttpMethod" => {
            let list: Vec<String> = a
                .args
                .iter()
                .filter(|x| x.name.is_none())
                .flat_map(|x| crate::langs::oo::schema::items(&x.value))
                .filter_map(|e| e.as_str().or_else(|| e.tail().map(str::to_owned)))
                .flat_map(|t| {
                    t.split(',')
                        .map(|v| v.trim().to_uppercase())
                        .collect::<Vec<_>>()
                })
                .collect();
            return Some(list);
        }
        _ => return None,
    };
    Some(vec![one.to_owned()])
}

/// The template in an attribute; `Err` when it is worked out at run time.
fn template_in(vm: &Vm<'_>, a: &Anno, scope: &Scope) -> Result<Option<String>, u32> {
    let given = match a.name.as_str() {
        "AcceptVerbs" | "HttpMethod" => a.get("Route"),
        _ => a
            .first_of(&["template", "Template"])
            .or_else(|| a.args.iter().find(|x| x.name.is_none()).map(|x| &x.value)),
    };
    let Some(e) = given else { return Ok(None) };
    match vm.constant(e, scope) {
        Val::Str(s) => Ok(Some(s)),
        Val::Null => Ok(None),
        _ => Err(e.line),
    }
}

/// The ways the attributes of an action lead to it. An attribute with both
/// methods and a template stands alone, the others are put together.
fn picks(vm: &Vm<'_>, annos: &[Anno], scope: &Scope) -> Result<Vec<Pick>, u32> {
    let mut out = Vec::new();
    let mut silent: Vec<String> = Vec::new();
    let mut routes = Vec::new();
    for a in annos {
        if let Some(methods) = verb_of(a) {
            match template_in(vm, a, scope)? {
                Some(template) => out.push(Pick {
                    methods,
                    template: Some(template),
                }),
                None => silent.extend(methods),
            }
        } else if a.name == "Route" {
            routes.push(template_in(vm, a, scope)?);
        }
    }
    for template in &routes {
        out.push(Pick {
            methods: silent.clone(),
            template: Some(template.clone().unwrap_or_default()),
        });
    }
    if routes.is_empty() && (!silent.is_empty() || out.is_empty()) {
        out.push(Pick {
            methods: silent,
            template: None,
        });
    }
    Ok(out)
}

/// Templates of the nearest class that has any.
fn class_routes(vm: &Vm<'_>, class: &Rc<Class>, name: &str) -> Result<Vec<String>, u32> {
    for (at, _) in vm.prog.lineage(&Type::plain(&class.fq)) {
        let Some(scope) = vm.prog.scope_of(&at) else {
            continue;
        };
        let mut out = Vec::new();
        for a in at.annos.iter().filter(|a| a.name == name) {
            out.push(template_in(vm, a, &scope)?.unwrap_or_default());
        }
        if !out.is_empty() {
            return Ok(out);
        }
    }
    Ok(Vec::new())
}

/// Values for `[controller]`, `[action]` and `[area]`.
struct Tokens {
    controller: String,
    action: String,
    area: Option<String>,
    kebab: bool,
}

impl Tokens {
    fn fill(&self, template: &str) -> String {
        let shape = |s: &str| if self.kebab { kebab(s) } else { s.to_owned() };
        let mut out = String::new();
        let mut rest = template;
        while let Some(at) = rest.find('[') {
            // A constraint may hold brackets of its own.
            let inside = rest[..at].matches('{').count() > rest[..at].matches('}').count();
            let end = rest[at..].find(']').map(|e| at + e);
            let Some(end) = end else { break };
            out.push_str(&rest[..at]);
            let word = &rest[at + 1..end];
            match word.to_ascii_lowercase().as_str() {
                "controller" if !inside => out.push_str(&shape(&self.controller)),
                "action" if !inside => out.push_str(&shape(&self.action)),
                "area" if !inside => out.push_str(&shape(self.area.as_deref().unwrap_or(""))),
                _ => out.push_str(&rest[at..=end]),
            }
            rest = &rest[end + 1..];
        }
        out.push_str(rest);
        out
    }
}

/// The template of an action below the one of its class.
fn combine(class: &str, action: Option<&str>) -> String {
    match action {
        None => class.to_owned(),
        Some(a) if a.starts_with('/') || a.starts_with("~/") => a.to_owned(),
        Some(a) => join(class, a),
    }
}

fn controller(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    node: usize,
    class: &Rc<Class>,
    family: Family,
    setup: &Setup<'_>,
) {
    let Some(scope) = vm.prog.scope_of(class) else {
        return;
    };
    let class_annos = inherited(vm.prog, class);
    let dynamic = "The route of this controller is worked out at run time.";
    let prefix = if matches!(family, Family::Old | Family::OldMvc) {
        "RoutePrefix"
    } else {
        "Route"
    };
    let prefixes = match class_routes(vm, class, prefix) {
        Ok(list) => list,
        Err(line) => {
            w.need(&class.file, line, &class.name, dynamic);
            return;
        }
    };
    let area = anno(&class_annos, "Area")
        .or_else(|| anno(&class_annos, "RouteArea"))
        .and_then(|a| vm.text(a.value()?, &scope));
    let guards = filters(w, vm, &class_annos, &scope);
    for action in methods(vm, class) {
        let own = action.annos(vm);
        let name = anno(&own, "ActionName")
            .and_then(|a| vm.text(a.value()?, &action.scope))
            .unwrap_or_else(|| match action.func.name.strip_suffix("Async") {
                Some(short) if !short.is_empty() => short.to_owned(),
                _ => action.func.name.clone(),
            });
        let tokens = Tokens {
            controller: class
                .name
                .strip_suffix("Controller")
                .unwrap_or(&class.name)
                .to_owned(),
            action: name,
            area: area.clone(),
            kebab: setup.kebab,
        };
        let mut picks = match picks(vm, &own, &action.scope) {
            Ok(picks) => picks,
            Err(line) => {
                w.need(&action.told.file, line, &action.func.name, dynamic);
                continue;
            }
        };
        if matches!(family, Family::Old | Family::OldMvc) {
            older(family, &mut picks, &class_annos, &action, vm);
        }
        let mut found: Vec<(Vec<String>, String)> = Vec::new();
        for pick in &picks {
            let absolute = pick
                .template
                .as_deref()
                .is_some_and(|t| t.starts_with(['/', '~']));
            let old = matches!(family, Family::Old | Family::OldMvc);
            let routed = pick.template.is_some() || (!old && !prefixes.is_empty());
            if !routed {
                let paths = by_convention(setup, family, &tokens, &action);
                if paths.is_empty() {
                    let text = format!("{}.{}", class.name, action.func.name);
                    let reason = "No route that was read leads to this action.";
                    w.need(&action.told.file, action.told.line, &text, reason);
                }
                found.extend(paths.into_iter().map(|p| (pick.methods.clone(), p)));
                continue;
            }
            let given = pick.template.as_deref();
            if prefixes.is_empty() || absolute {
                found.push((pick.methods.clone(), combine("", given)));
            } else {
                for p in &prefixes {
                    found.push((pick.methods.clone(), combine(p, given)));
                }
            }
        }
        for (methods, raw) in &found {
            let mut raw = tokens.fill(raw);
            if family == Family::OldMvc {
                raw = older_tokens(&raw, &tokens);
            }
            let any = ["ANY".to_owned()];
            let list: &[String] = if methods.is_empty() { &any } else { methods };
            for method in list {
                let from = Origins {
                    node,
                    class,
                    action: &action,
                    family,
                    setup,
                };
                add(w, vm, &from, (method, &raw), (&own, &class_annos), &guards);
            }
        }
    }
}

/// The public methods that are actions, inherited ones included.
fn methods(vm: &Vm<'_>, class: &Rc<Class>) -> Vec<Action> {
    let mut out: Vec<Action> = Vec::new();
    let lineage = vm.prog.lineage(&Type::plain(&class.fq));
    for (at, ty) in &lineage {
        if at.kind == Kind::Interface {
            continue;
        }
        let Some(scope) = vm.prog.scope_of(at) else {
            continue;
        };
        for func in &at.methods {
            let hidden = func.is("static") || func.is("abstract") || !func.is("public");
            if hidden || !func.generics.is_empty() || func.name == "Dispose" {
                continue;
            }
            let same =
                |a: &Action| a.func.name == func.name && a.func.params.len() == func.params.len();
            // An override hides the method it replaces.
            if out
                .iter()
                .any(|a| same(a) && (func.is("virtual") || func.is("override") || a.func.is("new")))
            {
                continue;
            }
            // What the overridden method says still holds.
            let told = lineage
                .iter()
                .flat_map(|(c, _)| c.methods.iter())
                .find(|m| {
                    func.is("override")
                        && !func
                            .annos
                            .iter()
                            .any(|a| verb_of(a).is_some() || a.name == "Route")
                        && !Rc::ptr_eq(m, func)
                        && m.name == func.name
                        && m.params.len() == func.params.len()
                })
                .unwrap_or(func);
            out.push(Action {
                func: Rc::clone(func),
                told: Rc::clone(told),
                ty: ty.clone(),
                scope: scope.clone(),
            });
        }
    }
    out.retain(|a| {
        let annos = a.annos(vm);
        // What the framework lets a controller override are no actions, unless an
        // attribute says so: `OnActionExecuting`, `ToString`.
        let own = !a.func.is("override")
            || annos
                .iter()
                .any(|x| verb_of(x).is_some() || x.name == "Route")
            || lineage.iter().any(|(c, _)| {
                c.methods.iter().any(|m| {
                    m.name == a.func.name
                        && m.params.len() == a.func.params.len()
                        && !m.is("override")
                })
            });
        own && !has_anno(&annos, &["NonAction", "ChildActionOnly"])
    });
    out
}

/// Web API 2 takes the method from the name of an action; MVC 5 answers all.
fn older(family: Family, picks: &mut [Pick], class: &[Anno], action: &Action, vm: &Vm<'_>) {
    for pick in picks.iter_mut() {
        if family == Family::Old && pick.methods.is_empty() {
            let name = action.func.name.to_ascii_lowercase();
            let verbs = ["get", "post", "put", "delete", "patch", "head", "options"];
            let verb = verbs
                .iter()
                .find(|v| name.starts_with(**v))
                .unwrap_or(&"post");
            pick.methods.push(verb.to_uppercase());
        }
        // A `[Route]` on the class stands for every action without its own.
        if pick.template.is_none() {
            let route = class.iter().find(|a| a.name == "Route");
            pick.template = route.and_then(|a| template_in(vm, a, &action.scope).ok().flatten());
        }
    }
}

/// `{controller}` and `{action}` inside an attribute route of MVC 5.
fn older_tokens(raw: &str, tokens: &Tokens) -> String {
    let raw = replace_param(raw, "controller", &tokens.controller);
    let raw = replace_param(&raw, "action", &tokens.action);
    match &tokens.area {
        Some(area) if !raw.starts_with('~') => join(area, &raw),
        _ => raw,
    }
}

/// Put a value in the place of `{name}`, `{name=default}` or `{name:x}`.
fn replace_param(template: &str, name: &str, value: &str) -> String {
    let mut out = String::new();
    let mut rest = template;
    while let Some(at) = rest.find('{') {
        let Some(end) = rest[at..].find('}').map(|e| at + e) else {
            break;
        };
        out.push_str(&rest[..at]);
        let inner = &rest[at + 1..end];
        let own = inner.split([':', '=', '?']).next().unwrap_or(inner);
        if own.eq_ignore_ascii_case(name) {
            out.push_str(value);
        } else {
            out.push_str(&rest[at..=end]);
        }
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

/// The paths conventional routes give an action.
fn by_convention(
    setup: &Setup<'_>,
    family: Family,
    tokens: &Tokens,
    action: &Action,
) -> Vec<String> {
    let patterns = if family == Family::Old {
        &setup.old_patterns
    } else {
        &setup.patterns
    };
    let mut out: Vec<String> = Vec::new();
    for (i, p) in patterns.iter().enumerate() {
        let default = |name: &str| {
            let list = p
                .defaults
                .iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(name));
            list.and_then(|(_, v)| v.as_str())
        };
        let has = |name: &str| {
            p.text.split('{').skip(1).any(|part| {
                let own = part.split(['}', ':', '=', '?']).next().unwrap_or("");
                own.eq_ignore_ascii_case(name)
            })
        };
        let fits = |name: &str, value: &str| {
            has(name) || default(name).is_some_and(|d| d.eq_ignore_ascii_case(value))
        };
        let area_fits = match (&p.area, &tokens.area) {
            (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
            (None, Some(_)) => has("area"),
            (Some(_), None) => false,
            (None, None) => !has("area"),
        };
        // Web API's usual route has no action; the method decides.
        let action_fits = family == Family::Old && !has("action") || fits("action", &tokens.action);
        if !(area_fits && fits("controller", &tokens.controller) && action_fits) {
            continue;
        }
        let mut path = replace_param(&p.text, "controller", &tokens.controller);
        path = replace_param(&path, "action", &tokens.action);
        if let Some(area) = &tokens.area {
            path = replace_param(&path, "area", area);
            if p.area.is_some()
                && !has("area")
                && !path.to_lowercase().contains(&area.to_lowercase())
            {
                path = join(area, &path);
            }
        }
        // An optional segment only matters when the action takes it.
        for part in p.text.split('{').skip(1) {
            let inner = part.split('}').next().unwrap_or("");
            let own = inner.split([':', '=', '?']).next().unwrap_or("");
            let optional = inner.ends_with('?')
                || inner.contains('=')
                || p.defaults.iter().any(|(n, _)| n.eq_ignore_ascii_case(own));
            let wanted = action
                .func
                .params
                .iter()
                .find(|x| x.name.eq_ignore_ascii_case(own));
            if matches!(
                own.to_ascii_lowercase().as_str(),
                "controller" | "action" | "area"
            ) {
                continue;
            }
            match wanted {
                // The usual `{id?}` is let through whatever the action takes.
                None if family != Family::Old && may_be_left_out(p, inner, own) => {
                    path = replace_param(&path, own, &format!("{{{own}?}}"));
                }
                None if optional => {
                    path = replace_param(&path, own, "")
                        .trim_end_matches('/')
                        .to_owned();
                }
                Some(x) => {
                    let must = x.default.is_none()
                        && (family == Family::Old || x.ty.as_ref().is_some_and(|t| !t.nullable));
                    // Web API picks the action by its arguments, so one that
                    // needs the value is only reached with it.
                    if optional && !must {
                        path = replace_param(&path, own, &format!("{{{own}?}}"));
                    } else {
                        path = replace_param(&path, own, &format!("{{{own}}}"));
                    }
                }
                None => {}
            }
        }
        // The first route that takes a request is the one that is used.
        let taken = patterns[..i]
            .iter()
            .any(|before| takes(&before.text, &path));
        if !taken && !out.contains(&path) {
            out.push(path);
        }
    }
    out
}

/// `{id?}`, and `{id}` with the default `UrlParameter.Optional`.
fn may_be_left_out(p: &Pattern, inner: &str, own: &str) -> bool {
    let given = p.defaults.iter().find(|(n, _)| n.eq_ignore_ascii_case(own));
    inner.ends_with('?') || given.is_some_and(|(_, v)| v.word().is_some_and(|w| w == "Optional"))
}

/// Whether a conventional route takes every request for a path, so that no later
/// one sees it.
fn takes(pattern: &str, path: &str) -> bool {
    let mut parts = path.split('/').filter(|s| !s.is_empty());
    for own in pattern.split('/').filter(|s| !s.is_empty()) {
        let Some(name) = own.strip_prefix('{') else {
            match parts.next() {
                Some(part) if part.eq_ignore_ascii_case(own) => continue,
                _ => return false,
            }
        };
        // A constraint may refuse the value.
        if name.contains(':') {
            return false;
        }
        if name.starts_with('*') {
            return true;
        }
        if parts.next().is_none() && !name.contains(['?', '=']) {
            return false;
        }
    }
    parts.next().is_none()
}

struct Origins<'a> {
    node: usize,
    class: &'a Rc<Class>,
    action: &'a Action,
    family: Family,
    setup: &'a Setup<'a>,
}

fn add(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    from: &Origins<'_>,
    (method, raw): (&str, &str),
    (own, class_annos): (&[Anno], &[Anno]),
    guards: &[Guard],
) {
    let action = from.action;
    let scope = &action.scope;
    let path = template(raw);
    let names = crate::langs::oo::common::path_names(&path);
    let media = |name: &str| -> Vec<String> {
        let a = anno(own, name).or_else(|| anno(class_annos, name));
        a.map(|a| {
            a.args
                .iter()
                .filter_map(|x| vm.text(&x.value, scope))
                .filter_map(|m| mime_named(&m))
                .collect()
        })
        .unwrap_or_default()
    };
    let consumes = media("Consumes");
    let produces = media("Produces");
    let at = At {
        names: &names,
        method,
        binding: from.family.binding(),
        consumes: &consumes,
        services: from.setup.services,
    };
    let mut reading = Reading::new();
    for g in action.params(vm) {
        bind(w, vm, &mut reading, &g, &at);
    }
    bound_properties(w, vm, &mut reading, from.class, &at);
    add_constrained(w, &mut reading, raw);
    add_versions(w, &mut reading, from, raw, (own, class_annos));
    let returns = action.returns(vm);
    let void = matches!(unwrap(&returns).simple(), "void" | "Task" | "ValueTask");
    let style = Style {
        status: 200,
        text: if from.family == Family::Old {
            JSON
        } else {
            TEXT
        },
        nothing: Some(match from.family {
            Family::Old if void => 204,
            _ if void => 200,
            _ => 204,
        }),
        absent: None,
    };
    let (mut reading, _) = run(w, vm, from.class, action, reading, style);
    if let Some(list) = typed_results(w, &returns) {
        overlay(&mut reading.replies, list);
    }
    let stated = declared(w, vm, own, class_annos, scope);
    let mut typed: Vec<Option<i64>> = stated
        .iter()
        .filter(|r| r.schema.is_some())
        .map(|r| r.status)
        .collect();
    if !is_response(unwrap(&returns).simple()) || !unwrap(&returns).args.is_empty() {
        typed.push(Some(200));
    }
    overlay(&mut reading.replies, stated);
    if from.family == Family::Api {
        // The framework fills in a body for errors without one.
        for r in &mut reading.replies {
            if r.status.is_some_and(|s| s >= 400) && r.schema.is_none() && !r.unknown {
                r.schema = Some(problem(false));
                r.mime = Some(PROBLEM.to_owned());
            }
        }
    }
    if !produces.is_empty() {
        // It holds for errors as well.
        let object = |r: &Reply| {
            let good = r.status.is_none_or(|s| s < 300);
            good || matches!(r.mime.as_deref(), Some(JSON | TEXT | PROBLEM))
        };
        in_media(&mut reading.replies, &produces, object);
    } else if matches!(from.family, Family::Api | Family::Mvc) {
        // The client chooses among what the framework can write.
        let object =
            |r: &Reply| typed.contains(&r.status) && matches!(r.mime.as_deref(), Some(JSON | TEXT));
        let all = [JSON, TEXT, TEXT_JSON].map(str::to_owned);
        in_media(&mut reading.replies, &all, object);
    }
    let mut route = method_route(w, from.node, from.class, action, (method, &path));
    // Overloads that only their arguments tell apart are one operation.
    let op = &route.op;
    let twin = w.routes_from(from.node, 0).iter_mut().find(|r| {
        r.class == route.class
            && r.op.method == op.method
            && r.op.path == op.path
            && r.op.line != op.line
    });
    if let Some(twin) = twin {
        for p in &mut reading.params {
            p.required = p.place == Place::Path;
        }
        twin.reading.absorb(&reading);
        return;
    }
    route.reading = reading;
    route.login = login(vm, own, class_annos, scope);
    route.guards.extend(guards.iter().cloned());
    route.guards.extend(filters(w, vm, own, scope));
    describe(vm, &mut route.op, own, class_annos, scope);
    w.route(from.node, route);
}

/// Give the replies that fit once in each media type.
fn in_media(replies: &mut Vec<Reply>, media: &[String], fits: impl Fn(&Reply) -> bool) {
    let mut out: Vec<Reply> = Vec::new();
    for reply in replies.drain(..) {
        if !(fits(&reply) && (reply.schema.is_some() || reply.unknown)) {
            out.push(reply);
            continue;
        }
        for mime in media {
            out.push(Reply {
                mime: Some(mime.clone()),
                ..reply.clone()
            });
        }
    }
    *replies = out;
}

/// The version an API with `[ApiController]` is asked for, unless its path has it.
fn add_versions(
    w: &Web<'_>,
    reading: &mut Reading,
    from: &Origins<'_>,
    raw: &str,
    (own, class): (&[Anno], &[Anno]),
) {
    let neutral = &["ApiVersionNeutral"];
    let in_path = raw.to_lowercase().contains(":apiversion}");
    if from.family != Family::Api || in_path || has_anno(own, neutral) || has_anno(class, neutral) {
        return;
    }
    for (place, name) in &from.setup.versions {
        let schema = w.schemas.of(&Type::plain("String"));
        reading.param(*place, name, schema, from.setup.version_needed);
    }
}

/// Properties of a controller or page with `[BindProperty]` or `[FromX]`.
pub(crate) fn bound_properties(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    reading: &mut Reading,
    class: &Rc<Class>,
    at: &At<'_>,
) {
    for (c, _) in vm.prog.lineage(&Type::plain(&class.fq)) {
        let Some(scope) = vm.prog.scope_of(&c) else {
            continue;
        };
        let every = anno(&c.annos, "BindProperties");
        for f in &c.fields {
            let own = f.annos.iter().find(|a| a.name == "BindProperty").or(every);
            let from = f.annos.iter().any(|a| {
                matches!(
                    a.name.as_str(),
                    "FromRoute" | "FromQuery" | "FromHeader" | "FromForm" | "FromBody"
                )
            });
            if own.is_none() && !from {
                continue;
            }
            let on_get = own
                .and_then(|a| a.get("SupportsGet"))
                .is_some_and(|e| matches!(&*e.ex, Ex::Bool(true)));
            if !from && at.method == "GET" && !on_get {
                continue;
            }
            let ty =
                f.ty.as_ref()
                    .map(|t| vm.prog.resolve(t, &scope, &[]))
                    .unwrap_or_default();
            let mut annos = f.annos.clone();
            if !from
                && at.method != "GET"
                && !at.names.iter().any(|n| n.eq_ignore_ascii_case(&f.name))
            {
                annos.push(Anno {
                    name: "FromForm".to_owned(),
                    ..Anno::default()
                });
            }
            let g = Given {
                name: f.name.clone(),
                ty,
                annos,
                has_default: f.optional,
            };
            if from || is_simple(vm.prog, &g.ty) || is_file(&g.ty) {
                bind(w, vm, reading, &g, at);
                continue;
            }
            let mut inner = Reading::new();
            bind(w, vm, &mut inner, &g, at);
            below(reading, &inner, &f.name);
        }
    }
}

/// The fields of an object that is itself a property: `Order.City`.
fn below(reading: &mut Reading, inner: &Reading, owner: &str) {
    for p in &inner.params {
        let name = if p.place == Place::Query {
            format!("{owner}.{}", p.name)
        } else {
            p.name.clone()
        };
        reading.param(p.place, &name, p.schema.clone(), p.required);
    }
    for body in &inner.bodies {
        let Some(fields) = body.schema["properties"].as_object() else {
            continue;
        };
        let needed = body.schema["required"].as_array();
        for (name, schema) in fields {
            let must = needed.is_some_and(|list| list.iter().any(|n| n == name));
            reading.form_field(&format!("{owner}.{name}"), schema.clone(), must);
        }
    }
}

/// Filters written as attributes: `[ServiceFilter(typeof(ApiKeyFilter))]` or a
/// class of the program that is an attribute itself.
pub(crate) fn filters(w: &mut Web<'_>, vm: &Vm<'_>, annos: &[Anno], scope: &Scope) -> Vec<Guard> {
    let mut out = Vec::new();
    for a in annos {
        let class = match a.name.as_str() {
            "ServiceFilter" | "TypeFilter" => a
                .types
                .first()
                .cloned()
                .or_else(|| class_arg(vm, a.value(), scope))
                .and_then(|t| vm.prog.type_class(&t, scope)),
            name => vm
                .prog
                .find_class(&format!("{name}Attribute"), scope)
                .or_else(|| vm.prog.find_class(name, scope)),
        };
        let Some(class) = class else { continue };
        let filter = Val::Obj(vm.injected(&class, Type::plain(&class.fq)));
        out.extend(guard_of(w, vm, &filter));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::langs::oo::testing::*;

    #[test]
    fn tokens_and_parameters_are_replaced() {
        let tokens = Tokens {
            controller: "OrderLines".to_owned(),
            action: "List".to_owned(),
            area: None,
            kebab: true,
        };
        assert_eq!(
            tokens.fill("api/[controller]/[action]"),
            "api/order-lines/list"
        );
        assert_eq!(tokens.fill("x/{id:regex(^[a]$)}"), "x/{id:regex(^[a]$)}");
        assert_eq!(
            replace_param("{controller=Home}/{id?}", "controller", "A"),
            "A/{id?}"
        );
    }

    #[test]
    fn overridden_methods_of_the_framework_are_no_actions() {
        let api = dotnet(&[(
            "Boats.cs",
            r#"
public abstract class Fleet : Controller
{
    public override void OnActionExecuting(ActionExecutingContext context) { }
    [HttpGet("{id}")] public abstract string One(int id);
    [HttpGet] public virtual string All() => "x";
}
[Route("boats")]
public class BoatsController : Fleet
{
    public override string One(int id) => "x";
    public override string All() => "y";
    public override string ToString() => "boats";
}
"#,
        )]);
        assert_eq!(api.lines(), ["GET /boats", "GET /boats/{id}"]);
    }

    #[test]
    fn attribute_routes_of_a_controller() {
        let api = dotnet(&[
            (
                "Controllers/ShipsController.cs",
                r#"
using Microsoft.AspNetCore.Authorization;
using Microsoft.AspNetCore.Mvc;

namespace Yard;

public record Ship(int Id, string Name);

[ApiController]
[Authorize]
[Route("api/[controller]")]
public class ShipsController : ControllerBase
{
    /// <summary>All ships.</summary>
    [HttpGet]
    public ActionResult<List<Ship>> All([FromQuery] int page = 1, string? name = null) => Ok(new List<Ship>());

    [HttpGet("{id:int}", Name = "GetShip")]
    [ProducesResponseType(typeof(Ship), StatusCodes.Status200OK)]
    [ProducesResponseType(StatusCodes.Status404NotFound)]
    public async Task<IActionResult> One(int id, CancellationToken ct)
    {
        if (id == 0) return NotFound();
        return Ok(await Find(id));
    }

    [HttpPost, AllowAnonymous]
    public IActionResult Add(Ship ship) => CreatedAtAction(nameof(One), new { id = ship.Id }, ship);

    [HttpDelete("/ships/{id}")]
    public IActionResult Drop(int id, [FromHeader(Name = "X-Reason")] string reason) => NoContent();

    private Task<Ship> Find(int id) => Task.FromResult(new Ship(id, "x"));
}
"#,
            ),
            (
                "Program.cs",
                "var builder = WebApplication.CreateBuilder(args);\nbuilder.Services.AddAuthentication().AddJwtBearer();\nvar app = builder.Build();\napp.MapControllers();\napp.Run();\n",
            ),
        ]);
        assert_eq!(
            api.lines(),
            [
                "DELETE /ships/{id}",
                "GET /api/Ships",
                "GET /api/Ships/{id}",
                "POST /api/Ships",
            ]
        );
        let all = api.op("GET /api/Ships");
        assert_eq!(params(all), ["query name string", "query page integer"]);
        assert_eq!(
            statuses(all),
            [
                "200 application/json array",
                "200 text/plain array",
                "200 text/json array"
            ]
        );
        assert_eq!(auth(all), "bearer");
        assert_eq!(all.summary.as_deref(), Some("All ships."));
        let one = api.op("GET /api/Ships/{id}");
        assert_eq!(one.operation_id.as_deref(), Some("GetShip"));
        assert_eq!(
            statuses(one),
            [
                "200 application/json Ship",
                "200 text/plain Ship",
                "200 text/json Ship",
                "404 application/problem+json object"
            ]
        );
        let add = api.op("POST /api/Ships");
        assert_eq!(auth(add), "none");
        assert_eq!(
            body(add),
            "application/json Ship | text/json Ship | application/*+json Ship!"
        );
        assert_eq!(statuses(add), ["201 application/json Ship"]);
        assert_eq!(
            params(api.op("DELETE /ships/{id}")),
            ["header X-Reason string", "path id integer!"]
        );
    }

    #[test]
    fn conventional_routes() {
        let api = dotnet(&[
            (
                "Program.cs",
                "var app = WebApplication.CreateBuilder(args).Build();\napp.MapControllerRoute(name: \"default\", pattern: \"{controller=Home}/{action=Index}/{id?}\");\n",
            ),
            (
                "Controllers/DocksController.cs",
                r#"
using Microsoft.AspNetCore.Mvc;
public class DocksController : Controller
{
    public IActionResult Index() => View();
    [HttpPost]
    public IActionResult Edit(int id) => RedirectToAction("Index");
}
"#,
            ),
        ]);
        assert_eq!(
            api.lines(),
            [
                "ANY /Docks/Index",
                "ANY /Docks/Index/{id}",
                "POST /Docks/Edit/{id}"
            ]
        );
        assert_eq!(
            statuses(api.op("ANY /Docks/Index")),
            ["200 text/html string"]
        );
        assert_eq!(statuses(api.op("POST /Docks/Edit/{id}")), ["302"]);
    }

    #[test]
    fn web_api_2_by_name_and_by_attribute() {
        let api = dotnet(&[
            (
                "App_Start/WebApiConfig.cs",
                r#"
using System.Web.Http;
public static class WebApiConfig
{
    public static void Register(HttpConfiguration config)
    {
        config.MapHttpAttributeRoutes();
        config.Routes.MapHttpRoute(name: "DefaultApi", routeTemplate: "api/{controller}/{id}",
            defaults: new { id = RouteParameter.Optional });
    }
}
"#,
            ),
            (
                "Controllers/BuoysController.cs",
                r#"
using System.Web.Http;
public class Buoy { public int Id { get; set; } }

public class BuoysController : ApiController
{
    public Buoy Get(int id) => new Buoy();
    public IHttpActionResult Post(Buoy buoy) => Ok(buoy);
    public void Delete(int id) { }
}

[RoutePrefix("api/lights")]
public class LightsController : ApiController
{
    [HttpGet, Route("{colour}")]
    public IHttpActionResult Find(string colour) => NotFound();
}
"#,
            ),
        ]);
        assert_eq!(
            api.lines(),
            [
                "DELETE /api/Buoys/{id}",
                "GET /api/Buoys/{id}",
                "GET /api/lights/{colour}",
                "POST /api/Buoys",
            ]
        );
        assert_eq!(statuses(api.op("DELETE /api/Buoys/{id}")), ["204"]);
        assert_eq!(statuses(api.op("GET /api/lights/{colour}")), ["404"]);
        assert_eq!(body(api.op("POST /api/Buoys")), "application/json Buoy!");
    }
}
