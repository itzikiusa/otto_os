//! A second look at Python source, by the form of the code alone. What it sees
//! and the reader neither lists nor remarks on was missed.
//!
//! Lines are those the reader gives its operations: the decorator, the call that
//! registers, or the entry of a list.

use std::collections::BTreeSet;

use super::routers::verb;
use super::{callee, route_shape};
use crate::ast::{self, Lang, Nd};
use crate::langs::lines::FoundRoute;

/// Words without which no line of a file can be a route.
const TOKENS: &[&str] = &[
    "route",
    "Route",
    "@",
    "add_",
    "path(",
    "url(",
    "URLSpec(",
    "web.",
    "Handler",
    ".register(",
];

/// Names in decorators such as @router.get(PATH) that need no visible path.
const ROUTERS: &[&str] = &[
    "app",
    "api",
    "bp",
    "blp",
    "blueprint",
    "ns",
    "namespace",
    "routes",
    "web",
];

pub(crate) fn has_route_token(text: &str) -> bool {
    TOKENS.iter().any(|t| text.contains(t))
}

/// Everything in a file that has the form of a route.
pub(crate) fn extract_routes(text: &str, rel: &str) -> Vec<FoundRoute> {
    let Some(file) = ast::parse(Lang::Python, text.to_owned(), rel, "", false) else {
        return Vec::new();
    };
    let root = ast::root(&file);
    let look = Look {
        text,
        names: names_of(&root),
    };
    let mut out: Vec<FoundRoute> = Vec::new();
    let mut add = |nd: &Nd, method: String, path: &str| {
        let line = nd.line();
        if !out.iter().any(|r| r.line == line) {
            out.push(FoundRoute {
                method,
                path: path.to_owned(),
                file: rel.to_owned(),
                line,
                framework: "python".to_owned(),
                auth_hint: None,
            });
        }
    };
    for call in root.all("call") {
        if let Some((method, path)) = look.call(&call) {
            add(&call, method, &path);
        }
    }
    if text.contains("tornado") {
        for list in root.all("list") {
            for item in list.kids().iter().filter(|i| i.is("tuple")) {
                if let Some(path) = handler_entry(item) {
                    add(item, "ANY".to_owned(), &path);
                }
            }
        }
    }
    out.sort_by_key(|r| r.line);
    out
}

struct Look<'a> {
    text: &'a str,
    /// Functions, classes and imports of the file.
    names: BTreeSet<String>,
}

impl Look<'_> {
    fn call(&self, call: &Nd) -> Option<(String, String)> {
        let (object, name) = callee(call)?;
        let last = object.rsplit('.').next().unwrap_or(&object);
        let args = call
            .field("arguments")
            .map(|a| a.kids())
            .unwrap_or_default();
        let place: Vec<&Nd> = args.iter().filter(|a| !a.is("keyword_argument")).collect();
        let parent = call.parent();
        let on_top = parent.as_ref().is_some_and(|p| p.is("decorator"));
        let first = place.first().map(|a| path_text(a)).unwrap_or_default();
        let method = verb(name.trim_start_matches("http_")).unwrap_or_else(|| "ANY".to_owned());
        let seen = match name.as_str() {
            // Pyramid's routes have no handler; the views that name them have.
            "view_config" => on_top && call.text().contains("route_name"),
            "add_route" => {
                place.len() > 1
                    && !self.text.contains("pyramid")
                    && last != "config"
                    && !place.iter().take(2).all(|a| a.is("string"))
            }
            "add_view" => place.len() > 1 && first.starts_with('/'),
            "add_resource" => place.len() > 1 && !place[0].is("string"),
            "add_url_rule" | "add_api_route" | "add_get" | "add_post" | "add_put" | "add_patch"
            | "add_delete" => args.len() > 1,
            "path" | "re_path" | "url" => {
                self.text.contains("django")
                    && in_list(call)
                    && place.get(1).is_some_and(|v| !leads_on(v))
            }
            "URLSpec" => self.text.contains("tornado") && in_list(call),
            "Route" | "APIRoute" => {
                ["starlette", "fastapi"]
                    .iter()
                    .any(|w| self.text.contains(w))
                    && place.len() > 1
                    && in_list(call)
            }
            "register" => {
                self.text.contains("rest_framework")
                    && place.len() > 1
                    && last.to_lowercase().contains("router")
            }
            "http_get" | "http_post" | "http_put" | "http_patch" | "http_delete" => on_top,
            "route" | "api_route" => {
                route_shape(call) || on_top && !place.is_empty() && is_router(last)
            }
            _ if verb(&name).is_some() => {
                if on_top {
                    route_shape(call) || !place.is_empty() && is_router(last)
                } else {
                    route_shape(call)
                        && parent.is_some_and(|p| p.is("expression_statement") || in_list(call))
                        && place.get(1).is_some_and(|h| self.is_known(h))
                }
            }
            _ => false,
        };
        seen.then_some((method, first))
    }

    /// Whether a handler is something this file defines or imports.
    fn is_known(&self, handler: &Nd) -> bool {
        let root = handler.text().split('.').next().unwrap_or_default();
        handler.is("lambda") || self.names.contains(root)
    }
}

fn is_router(name: &str) -> bool {
    let low = name.to_lowercase();
    ROUTERS.contains(&low.as_str())
        || low.contains("router")
        || low.ends_with("_bp")
        || low.ends_with("_app")
}

/// An entry of a list, written there or added to it.
fn in_list(call: &Nd) -> bool {
    call.parent().is_some_and(|p| match p.kind() {
        "list" => true,
        "argument_list" => p
            .parent()
            .and_then(|c| callee(&c))
            .is_some_and(|(_, name)| {
                matches!(name.as_str(), "append" | "insert" | "i18n_patterns")
            }),
        _ => false,
    })
}

/// include(...), api.urls and admin.site.urls stand for other lists.
fn leads_on(view: &Nd) -> bool {
    let text = view.text();
    text.starts_with("include(")
        || text.ends_with(".urls")
        || matches!(view.kind(), "list" | "tuple")
}

fn path_text(nd: &Nd) -> String {
    nd.text()
        .trim_start_matches(['r', 'f', 'b', 'u'])
        .trim_matches(['"', '\''])
        .to_owned()
}

/// (r"/x", XHandler) of Tornado.
fn handler_entry(item: &Nd) -> Option<String> {
    let kids = item.kids();
    let (path, handler) = (kids.first()?, kids.get(1)?);
    if !path.is("string") || !matches!(handler.kind(), "identifier" | "attribute") {
        return None;
    }
    let text = path_text(path);
    let name = handler.text().rsplit('.').next().unwrap_or_default();
    let class =
        name.chars().next().is_some_and(char::is_uppercase) && name.chars().any(char::is_lowercase);
    (text.trim_start_matches('^').starts_with('/') && class && !name.contains("Socket"))
        .then_some(text)
}

fn names_of(root: &Nd) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for kind in ["function_definition", "class_definition"] {
        for nd in root.all(kind) {
            out.insert(nd.field_text("name"));
        }
    }
    for kind in ["import_statement", "import_from_statement"] {
        for nd in root.all(kind) {
            for name in nd.fields("name") {
                let text = if name.is("aliased_import") {
                    name.field_text("alias")
                } else {
                    name.text().split('.').next().unwrap_or_default().to_owned()
                };
                out.insert(text);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::extract_routes;

    fn lines(text: &str) -> Vec<(u32, String)> {
        extract_routes(text, "app.py")
            .into_iter()
            .map(|r| (r.line, format!("{} {}", r.method, r.path)))
            .collect()
    }

    #[test]
    fn registrations_of_every_form() {
        let found = lines(
            r#"from flask import Flask
from .views import shelf

app = Flask(__name__)


@app.get("/books")
@app.route(
    "/volumes",
    methods=["GET"],
)
def books():
    return client.get("/other", shelf)


app.add_url_rule(
    "/shelf",
    view_func=shelf,
)
bus.post("/x", payload)
"#,
        );
        let expected = [(7, "GET /books"), (8, "ANY /volumes"), (16, "ANY /shelf")];
        assert_eq!(found, expected.map(|(l, t)| (l, t.to_owned())));
    }

    #[test]
    fn entries_of_lists() {
        let django = lines(
            r#"from django.urls import include, path
from . import views

urlpatterns = [
    path("a/", views.a),
    path("b/", include("b.urls")),
    path(
        "c/",
        views.c,
    ),
]
somewhere = path("d/", views.d)
"#,
        );
        assert_eq!(
            django,
            vec![(5, "ANY a/".to_owned()), (7, "ANY c/".to_owned())]
        );
        let tornado = lines(
            r#"from tornado.web import Application
app = Application([
    (r"/a", AHandler),
    ("/label", LABEL),
])
"#,
        );
        assert_eq!(tornado, vec![(3, "ANY /a".to_owned())]);
    }
}
