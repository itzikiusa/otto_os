//! Razor Pages: the path of a page is the path of its file, its handlers are the
//! `OnGet` and `OnPost` methods of its model.

use std::collections::HashSet;
use std::rc::Rc;

use super::controllers::bound_properties;
use super::http::*;
use super::minimal::{attach, facts, NAME};
use crate::langs::oo::annotated::*;
use crate::langs::oo::answers::Style;
use crate::langs::oo::eval::{Val, Vm};
use crate::langs::oo::handler::{with_body, Reading, FORM, HTML};
use crate::langs::oo::ir::*;
use crate::langs::oo::routes::{ant_match, join, text, Login, Origin, Route, Web};
use crate::langs::oo::schema::unwrap;
use crate::model::{Op, Place};

/// The parts of a page file that matter.
#[derive(Debug, PartialEq)]
struct Page {
    /// The text after `@page`, without quotes.
    template: Option<String>,
    /// The constant that has the template instead, as the compiler's note about
    /// the page names it.
    named: Option<String>,
    model: Option<String>,
    line: u32,
}

/// Ends the name under which the code inside a page is read.
const INLINE: &str = ".functions.cs";

/// The code inside pages, `@functions { ... }`, as classes of their own. Every
/// line stays where it is.
pub(crate) fn inline_code(pages: &[(String, String)]) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (rel, source) in pages {
        let Some(at) = source.find("@functions") else {
            continue;
        };
        let Some(open) = source[at..].find('{').map(|i| at + i) else {
            continue;
        };
        let mut depth = 0;
        let close = source[open..].char_indices().find_map(|(i, c)| {
            match c {
                '{' => depth += 1,
                '}' => depth -= 1,
                _ => {}
            }
            (depth == 0).then_some(open + i + 1)
        });
        let Some(close) = close else { continue };
        let mut code =
            "using Microsoft.AspNetCore.Mvc; using Microsoft.AspNetCore.Mvc.RazorPages; "
                .to_owned();
        for line in source[..at].lines() {
            let used = line.trim().strip_prefix("@using ");
            if let Some(package) = used.map(|p| p.trim().trim_end_matches(';')) {
                code.push_str(&format!("using {package};"));
            }
            code.push('\n');
        }
        if !source[..at].ends_with('\n') {
            code.pop();
        }
        code.push_str("public class InlinePage : PageModel ");
        code.push_str(&source[open..close]);
        code.push('\n');
        out.push((format!("{rel}{INLINE}"), code));
    }
    out
}

fn parse(source: &str) -> Option<Page> {
    let mut page = None;
    let mut model = None;
    let mut named = None;
    for (i, raw) in source.lines().enumerate() {
        let line = raw.trim().trim_start_matches('\u{feff}');
        if let Some(rest) = line.strip_prefix("@page") {
            if page.is_none() && (rest.is_empty() || rest.starts_with(char::is_whitespace)) {
                let template = crate::text::first_quoted_literal(rest).map(str::to_owned);
                page = Some((template, u32::try_from(i + 1).unwrap_or(u32::MAX)));
            }
        } else if let Some((_, rest)) = line
            .strip_prefix("@attribute")
            .and_then(|l| l.split_once("RazorCompiledItemMetadata"))
            .and_then(|(_, l)| l.split_once("\"RouteTemplate\""))
        {
            let value = rest.trim().trim_start_matches(',').split(')').next();
            named = value.map(|v| v.trim().to_owned());
        } else if let Some(rest) = line.strip_prefix("@model ") {
            model = Some(rest.trim().to_owned());
        }
    }
    let (template, line) = page?;
    Some(Page {
        template,
        named,
        model,
        line,
    })
}

/// `OnPostDeleteAsync` answers POST for the handler `Delete`.
fn verb_of(name: &str) -> Option<(&'static str, String)> {
    let rest = name.strip_prefix("On")?;
    let rest = rest.strip_suffix("Async").unwrap_or(rest);
    let verbs = [
        ("Get", "GET"),
        ("Post", "POST"),
        ("Put", "PUT"),
        ("Delete", "DELETE"),
        ("Patch", "PATCH"),
        ("Head", "HEAD"),
        ("Options", "OPTIONS"),
    ];
    let (word, method) = verbs.iter().find(|(w, _)| rest.starts_with(w))?;
    let handler = &rest[word.len()..];
    if handler.starts_with(char::is_lowercase) {
        return None;
    }
    Some((method, handler.to_owned()))
}

/// The path of a page without its extension, below its root, and the path that
/// conventions know it by.
fn place(rel: &str, root: &str) -> Option<(String, String)> {
    let bare = format!("/{}", rel.strip_suffix(".cshtml")?);
    if let Some(at) = bare.find("/Areas/") {
        let rest = &bare[at + "/Areas/".len()..];
        let (area, below) = rest.split_once("/Pages/")?;
        return Some((format!("/{area}/{below}"), format!("/{below}")));
    }
    let root = format!("/{}/", root.trim_matches('/'));
    let at = bare.find(&root)?;
    let below = format!("/{}", &bare[at + root.len()..]);
    Some((below.clone(), below))
}

pub(crate) fn read(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    pages: &[(String, String)],
    services: &HashSet<String>,
) {
    let root = facts(w, "pages-root")
        .first()
        .and_then(|k| k.paths.first().cloned())
        .unwrap_or_else(|| "Pages".to_owned());
    let extra: Vec<(String, String)> = facts(w, "page-route")
        .iter()
        .filter_map(|k| Some((k.paths.first()?.clone(), k.paths.get(1)?.clone())))
        .collect();
    let logins: Vec<(String, Login)> = facts(w, "page-login")
        .iter()
        .filter_map(|k| Some((k.paths.first()?.clone(), k.login.clone()?)))
        .collect();
    let mut node = None;
    for (rel, source) in pages {
        let Some(page) = parse(source) else { continue };
        let Some((path, known)) = place(rel, &root) else {
            continue;
        };
        let node = match node {
            Some(node) => node,
            None => {
                let made = w.node(NAME, Origin::Injected);
                attach(w, made, "pages");
                node = Some(made);
                made
            }
        };
        let mut paths = Vec::new();
        let given = page.named.as_deref().map(|name| constant(w, vm, name));
        if let Some(None) = given {
            w.need(
                rel,
                page.line,
                "RouteTemplate",
                "The path of this route is worked out at run time.",
            );
            continue;
        }
        let given = given.flatten();
        match given.as_deref().or(page.template.as_deref()) {
            Some(t) if t.starts_with(['/', '~']) => paths.push(t.to_owned()),
            t => {
                let below = t.unwrap_or("");
                paths.push(join(&path, below));
                // `Index` also stands for its folder.
                if let Some(folder) = path.strip_suffix("/Index") {
                    paths.push(join(folder, below));
                }
            }
        }
        paths.extend(
            extra
                .iter()
                .filter(|(p, _)| *p == known)
                .map(|(_, t)| t.clone()),
        );
        let login = logins
            .iter()
            .filter(|(p, _)| ant_match(p, &known))
            .max_by_key(|(_, l)| *l == Login::Open)
            .map(|(_, l)| l.clone());
        let model = model_of(vm, rel, page.model.as_deref());
        for path in &paths {
            let at = Spot {
                node,
                rel,
                raw: path,
                page: &page,
                login: login.clone(),
                services,
            };
            one(w, vm, &at, model.as_ref());
        }
    }
}

/// A text, or the constant of a class such as `Urls.Spa`.
fn constant(w: &mut Web<'_>, vm: &Vm<'_>, written: &str) -> Option<String> {
    if written.starts_with('"') {
        return crate::text::first_quoted_literal(written).map(str::to_owned);
    }
    let (class, field) = written.rsplit_once('.')?;
    let mut all = vm.prog.all_classes();
    all.retain(|c| c.fq == class || c.name == last_part(class));
    let [only] = all.as_slice() else { return None };
    let on = Val::Type(Type::plain(&only.fq));
    let val = vm.member(w, &on, field, 0);
    val.as_str().map(str::to_owned)
}

/// The class behind a page: named by `@model`, in the file beside it.
fn model_of(vm: &Vm<'_>, rel: &str, model: Option<&str>) -> Option<Rc<Class>> {
    let beside = format!("{rel}.cs");
    let name = model.map(last_part);
    let all = vm.prog.all_classes();
    let fits = |c: &&Rc<Class>| name.is_none_or(|n| c.name == n);
    let is_model = |c: &&Rc<Class>| vm.prog.ancestor(c, &["PageModel"]).is_some();
    all.iter()
        .filter(|c| *c.file == *beside.as_str())
        .find(|c| fits(c) && is_model(c))
        .or_else(|| {
            all.iter()
                .filter(|_| name.is_some())
                .find(|c| fits(c) && is_model(c))
        })
        // Without a model the page has the handlers itself.
        .or_else(|| {
            let inside = format!("{rel}{INLINE}");
            all.iter()
                .filter(|c| *c.file == *inside.as_str())
                .find(is_model)
        })
        .cloned()
}

struct Spot<'a> {
    node: usize,
    rel: &'a str,
    raw: &'a str,
    page: &'a Page,
    login: Option<Login>,
    services: &'a HashSet<String>,
}

fn html(reading: &mut Reading) {
    reading.replies.push(with_body(Some(200), HTML, text()));
}

/// The operations of a page at one of its paths. Handlers for the same method
/// share it and are told apart by `?handler=`.
fn one(w: &mut Web<'_>, vm: &Vm<'_>, at: &Spot<'_>, model: Option<&Rc<Class>>) {
    let path = template(at.raw);
    let names = crate::langs::oo::common::path_names(&path);
    let mut found: Vec<(&'static str, Vec<String>, Route)> = Vec::new();
    let list = model.map(|m| actions(vm, m, &|_| true)).unwrap_or_default();
    for action in &list {
        let Some((method, handler)) = verb_of(&action.func.name) else {
            continue;
        };
        if !action.func.is("public") || has_anno(&action.func.annos, &["NonHandler"]) {
            continue;
        }
        let Some(class) = model else { continue };
        let binding = At {
            names: &names,
            method,
            binding: Binding::Mvc,
            consumes: &[],
            services: at.services,
        };
        let mut reading = Reading::new();
        for g in action.params(vm) {
            bind(w, vm, &mut reading, &g, &binding);
        }
        bound_properties(w, vm, &mut reading, class, &binding);
        add_constrained(w, &mut reading, at.raw);
        let returns = action.returns(vm);
        let shows = matches!(unwrap(&returns).simple(), "void" | "Task" | "ValueTask");
        let style = Style {
            status: 200,
            text: HTML,
            nothing: None,
            absent: None,
        };
        let (mut reading, _) = run(w, vm, class, action, reading, style);
        if shows {
            html(&mut reading);
        }
        match found.iter_mut().find(|(m, _, _)| *m == method) {
            Some((_, handlers, route)) => {
                route.reading.absorb(&reading);
                route.reading.add_bodies(&reading);
                handlers.push(handler);
            }
            None => {
                let mut route = method_route(w, at.node, class, action, (method, &path));
                if class.file.ends_with(INLINE) {
                    at.rel.clone_into(&mut route.op.file);
                    let page = at.rel.rsplit('/').next().unwrap_or(at.rel);
                    route.op.handler = format!("{page}.{}", action.func.name);
                }
                route.reading = reading;
                let own = action.annos(vm);
                let class_annos = inherited(vm.prog, class);
                route.login = login(vm, &own, &class_annos, &action.scope).or(at.login.clone());
                describe(vm, &mut route.op, &own, &class_annos, &action.scope);
                found.push((method, vec![handler], route));
            }
        }
    }
    // A page is shown for GET, with or without a handler for it.
    if !found.iter().any(|(m, _, _)| *m == "GET") {
        let mut reading = Reading::new();
        add_constrained(w, &mut reading, at.raw);
        html(&mut reading);
        let route = Route {
            op: Op {
                method: "GET".to_owned(),
                path: path.clone(),
                file: at.rel.to_owned(),
                line: at.page.line,
                framework: NAME.to_owned(),
                handler: at.rel.rsplit('/').next().unwrap_or(at.rel).to_owned(),
                ..Op::default()
            },
            reading,
            login: at.login.clone(),
            ..Route::default()
        };
        found.push(("GET", Vec::new(), route));
    }
    for (_, handlers, mut route) in found {
        let named: Vec<&String> = handlers.iter().filter(|h| !h.is_empty()).collect();
        if !named.is_empty() && !names.iter().any(|n| n == "handler") {
            let all = named.len() == handlers.len();
            let schema = serde_json::json!({"type": "string", "enum": named});
            route.reading.param(Place::Query, "handler", schema, all);
        }
        route
            .reading
            .bodies
            .retain(|b| b.mime != FORM || route.op.method != "GET");
        w.route(at.node, route);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::langs::oo::testing::*;

    #[test]
    fn page_directives_and_handlers() {
        let page = parse("@page \"{id:int}\"\n@model EditModel\n<h1/>").expect("a page");
        assert_eq!(page.template.as_deref(), Some("{id:int}"));
        assert_eq!(page.model.as_deref(), Some("EditModel"));
        assert_eq!(parse("<h1/>"), None);
        assert_eq!(
            verb_of("OnPostDeleteAsync"),
            Some(("POST", "Delete".to_owned()))
        );
        assert_eq!(verb_of("OnGet"), Some(("GET", String::new())));
        assert_eq!(verb_of("OnGetting"), None);
        assert_eq!(
            place("web/Areas/Admin/Pages/Users.cshtml", "Pages")
                .map(|p| p.0)
                .as_deref(),
            Some("/Admin/Users")
        );
    }

    #[test]
    fn pages_answer_at_the_path_of_their_file() {
        let api = dotnet(&[
            ("Pages/Index.cshtml", "@page\n<h1>Hi</h1>\n"),
            ("Pages/_Layout.cshtml", "<html></html>\n"),
            (
                "Pages/Nets/Edit.cshtml",
                "@page \"{id:int}\"\n@model EditModel\n",
            ),
            (
                "Pages/Nets/Edit.cshtml.cs",
                r#"
using Microsoft.AspNetCore.Mvc;
using Microsoft.AspNetCore.Mvc.RazorPages;
public class NetInput { public string Name { get; set; } }

public class EditModel : PageModel
{
    [BindProperty] public NetInput Input { get; set; }
    public void OnGet(int id, string tab) { }
    public IActionResult OnPost(int id) => RedirectToPage("/Index");
    public IActionResult OnPostDelete(int id) => RedirectToPage("/Index");
}
"#,
            ),
        ]);
        assert_eq!(
            api.lines(),
            [
                "GET /",
                "GET /Index",
                "GET /Nets/Edit/{id}",
                "POST /Nets/Edit/{id}"
            ]
        );
        assert_eq!(
            params(api.op("GET /Nets/Edit/{id}")),
            ["path id integer!", "query tab string"]
        );
        let post = api.op("POST /Nets/Edit/{id}");
        assert_eq!(params(post), ["path id integer!", "query handler string"]);
        assert_eq!(body(post), "application/x-www-form-urlencoded object");
        assert_eq!(statuses(post), ["302"]);
    }
}
