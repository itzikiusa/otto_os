//! Quarkus' reactive routes: methods with `@Route`.

use std::rc::Rc;

use super::docs;
use crate::langs::oo::annotated::*;
use crate::langs::oo::answers::Style;
use crate::langs::oo::common::regex_path;
use crate::langs::oo::eval::Vm;
use crate::langs::oo::handler::{Reading, TEXT};
use crate::langs::oo::ir::*;
use crate::langs::oo::routes::{join, Origin, Web};
use crate::model::Place;

pub(crate) fn read(w: &mut Web<'_>, vm: &Vm<'_>) {
    if !vm.prog.uses(&["io.quarkus.vertx.web"]) {
        return;
    }
    let node = w.node("quarkus", Origin::Made);
    for class in vm.prog.all_classes() {
        if class.is_abstract() || class.fq.contains('#') {
            continue;
        }
        for action in actions(vm, &class, &|a| has_anno(a, &["Route", "Routes"])) {
            if !action.scope.unit.imports_from("io.quarkus.vertx.web") {
                continue;
            }
            let own = action.annos(vm);
            for a in &own {
                match a.name.as_str() {
                    "Route" => add(w, vm, node, &class, &action, (a, &own)),
                    "Routes" => {
                        for inner in nested(a.value()) {
                            add(w, vm, node, &class, &action, (&inner, &own));
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

/// The path with its `:name` parameters in braces.
fn braced(path: &str) -> String {
    let mut out = String::new();
    let mut rest = path;
    while let Some(at) = rest.find(':') {
        out.push_str(&rest[..at]);
        rest = &rest[at + 1..];
        let is_name = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let end = rest.find(|c| !is_name(c)).unwrap_or(rest.len());
        if end == 0 {
            out.push(':');
        } else {
            out.push_str(&format!("{{{}}}", &rest[..end]));
        }
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}

fn add(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    node: usize,
    class: &Rc<Class>,
    action: &Action,
    (a, own): (&Anno, &[Anno]),
) {
    let scope = &action.scope;
    // It only sees requests that failed.
    if a.get("type").and_then(Expr::tail) == Some("FAILURE") {
        return;
    }
    let base = anno(&class.annos, "RouteBase");
    let text = |a: &Anno, key: &str| a.get(key).and_then(|e| vm.text(e, scope));
    let prefix = base.and_then(|b| text(b, "path")).unwrap_or_default();
    let path = match (a.get("regex"), a.get("path")) {
        (Some(e), _) => vm.text(e, scope).and_then(|r| regex_path(&r)),
        (None, Some(e)) => vm.text(e, scope),
        // The name of the method is the path.
        (None, None) => Some(crate::langs::oo::text::kebab(&action.func.name)),
    };
    let Some(path) = path else {
        let reason = "The path of this route is not plain text.";
        w.need(&action.told.file, a.line, &action.func.name, reason);
        return;
    };
    let path = braced(&join(&prefix, &path));
    let mut methods = words(vm, a.first_of(&["methods"]), scope);
    if methods.is_empty() {
        methods.push("ANY".to_owned());
    }
    let mut produces = mimes(vm, a.get("produces"), scope);
    if produces.is_empty() {
        produces = base
            .map(|b| mimes(vm, b.get("produces"), scope))
            .unwrap_or_default();
    }
    let names = crate::langs::oo::common::path_names(&path);
    let mut reading = Reading::new();
    let mut by_hand = false;
    for g in action.params(vm) {
        let named = |a: &Anno| {
            a.value()
                .and_then(Expr::as_str)
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| g.name.clone())
        };
        by_hand |= matches!(
            g.ty.simple(),
            "RoutingContext" | "RoutingExchange" | "HttpServerResponse"
        );
        for a in &g.annos {
            match a.name.as_str() {
                "Param" => {
                    let name = named(a);
                    let place = if names.contains(&name) {
                        Place::Path
                    } else {
                        Place::Query
                    };
                    add_param(w, &mut reading, place, &name, &g, false);
                }
                "Header" => add_param(w, &mut reading, Place::Header, &named(a), &g, false),
                "Body" => add_body(w, &mut reading, &g.ty, &[], true),
                _ => {}
            }
        }
    }
    let style = Style {
        status: 200,
        text: TEXT,
        nothing: if by_hand { None } else { Some(204) },
        absent: None,
    };
    let (mut reading, _) = run(w, vm, class, action, reading, style);
    if let Some(mime) = produces.first() {
        for r in reading
            .replies
            .iter_mut()
            .filter(|r| r.schema.is_some() || r.unknown)
        {
            r.mime = Some(mime.clone());
        }
    }
    for method in &methods {
        let mut route = method_route(w, node, class, action, (method, &path));
        route.reading = reading.copy();
        route.login =
            login_of(vm, own, scope, true).or_else(|| login_of(vm, &class.annos, scope, true));
        docs::state(w, vm, scope, (own, &class.annos), &mut route);
        w.route(node, route);
    }
}

#[cfg(test)]
mod tests {
    use crate::langs::oo::testing::*;

    #[test]
    fn declarative_routes_of_a_bean() {
        let api = java(&[(
            "src/main/java/a/Routes.java",
            r#"
package a;
import io.quarkus.vertx.web.*;
import io.vertx.ext.web.RoutingContext;
import jakarta.enterprise.context.ApplicationScoped;

@ApplicationScoped
@RouteBase(path = "simple", produces = "text/plain")
public class Routes {
    record Seed(String name) {}

    @Route(path = "/hello/:who", methods = Route.HttpMethod.GET)
    String hello(@Param String who, @Param("loud") java.util.Optional<String> loud) { return who; }

    @Route(path = "/seeds", methods = Route.HttpMethod.POST, produces = "application/json")
    Seed add(@Body Seed seed) { return seed; }

    @Route(path = "/raw", methods = Route.HttpMethod.GET)
    void raw(RoutingContext rc) { rc.response().setStatusCode(202).end(); }
}
"#,
        )]);
        assert_eq!(
            api.lines(),
            [
                "GET /simple/hello/{who}",
                "GET /simple/raw",
                "POST /simple/seeds"
            ]
        );
        assert_eq!(
            params(api.op("GET /simple/hello/{who}")),
            ["path who string!", "query loud string"]
        );
        assert_eq!(statuses(api.op("GET /simple/raw")), ["202"]);
        assert_eq!(
            statuses(api.op("POST /simple/seeds")),
            ["200 application/json Seed"]
        );
    }
}
