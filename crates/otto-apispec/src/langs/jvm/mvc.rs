//! Jooby's annotated controllers, which an application adds with `mvc(...)`.

use std::rc::Rc;

use super::docs;
use crate::langs::oo::annotated::*;
use crate::langs::oo::answers::Style;
use crate::langs::oo::eval::Vm;
use crate::langs::oo::handler::{Reading, TEXT};
use crate::langs::oo::ir::*;
use crate::langs::oo::program::Scope;
use crate::langs::oo::routes::{join, Web};
use crate::langs::oo::schema::{is_simple, unwrap};
use crate::model::Place;

const VERBS: &[&str] = &[
    "GET", "POST", "PUT", "DELETE", "PATCH", "HEAD", "OPTIONS", "TRACE",
];

fn verb_of(annos: &[Anno]) -> Option<&Anno> {
    annos.iter().find(|a| VERBS.contains(&a.name.as_str()))
}

fn paths(vm: &Vm<'_>, a: Option<&Anno>, scope: &Scope) -> Result<Vec<String>, u32> {
    let given = a.and_then(|a| a.first_of(&["path"]).or_else(|| a.value()));
    let mut out = texts(vm, given, scope)?;
    if out.is_empty() {
        out.push(String::new());
    }
    Ok(out)
}

/// Whether a class has methods that stand for routes.
pub(crate) fn has_routes(class: &Class) -> bool {
    let methods = &class.methods;
    anno(&class.annos, "Path").is_some() || methods.iter().any(|m| verb_of(&m.annos).is_some())
}

/// Add the routes of a class to a router.
pub(crate) fn add_class(w: &mut Web<'_>, vm: &Vm<'_>, class: &Rc<Class>, node: usize) {
    w.done.insert(class.fq.clone());
    let Some(scope) = vm.prog.scope_of(class) else {
        return;
    };
    let class_annos = expand(vm, &class.annos, &scope);
    for action in actions(vm, class, &|a| verb_of(a).is_some()) {
        let own = action.annos(vm);
        let Some(verb) = verb_of(&own) else { continue };
        let top = paths(vm, anno(&class_annos, "Path"), &scope);
        let below = paths(vm, anno(&own, "Path"), &action.scope);
        let last = paths(vm, Some(verb), &action.scope);
        let (Ok(top), Ok(below), Ok(last)) = (top, below, last) else {
            let reason = "The path of this route is worked out at run time.";
            w.need(
                &action.told.file,
                action.told.line,
                &action.func.name,
                reason,
            );
            continue;
        };
        let mut reading = Reading::new();
        let named: Vec<String> = [&top, &below, &last]
            .into_iter()
            .flatten()
            .flat_map(|p| crate::text::to_openapi_path(p).1)
            .collect();
        let first = action.scope.unit.imports_from("org.jooby");
        for g in action.params(vm) {
            if !(first && by_name(w, vm, &mut reading, &g, &named)) {
                parameter(w, vm, &mut reading, &g);
            }
        }
        let void = matches!(
            unwrap(&action.returns(vm)).simple(),
            "void" | "Void" | "Unit"
        );
        let style = Style {
            status: 200,
            text: TEXT,
            // A DELETE without a result is answered with 204.
            nothing: Some(if void && verb.name == "DELETE" {
                204
            } else {
                200
            }),
            absent: Some(404),
        };
        let (reading, _) = run(w, vm, class, &action, reading, style);
        for a in &top {
            for b in &below {
                for c in &last {
                    let path = join(a, &join(b, c));
                    let mut route = method_route(w, node, class, &action, (&verb.name, &path));
                    route.reading = reading.copy();
                    docs::state(w, vm, &action.scope, (&own, &class_annos), &mut route);
                    w.route(node, route);
                }
            }
        }
    }
}

/// Jooby 1 finds a parameter by its name: in the path, then in the query or the
/// form. Only one with `@Body` is the body.
fn by_name(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    reading: &mut Reading,
    g: &Given,
    named: &[String],
) -> bool {
    let known = ["Body", "Header", "Local", "Flash"];
    if has_anno(&g.annos, &known) {
        return false;
    }
    let name = anno(&g.annos, "Named").and_then(|a| a.value()?.as_str());
    let name = name.unwrap_or_else(|| g.name.clone());
    if named.contains(&name) {
        add_param(w, reading, Place::Path, &name, g, true);
        return true;
    }
    if !is_simple(vm.prog, &unwrap(&g.ty)) {
        return false;
    }
    add_param(w, reading, Place::Query, &name, g, !g.is_optional());
    true
}

fn parameter(w: &mut Web<'_>, vm: &Vm<'_>, reading: &mut Reading, g: &Given) {
    for a in &g.annos {
        let place = match a.name.as_str() {
            "PathParam" => Place::Path,
            "QueryParam" => Place::Query,
            "HeaderParam" => Place::Header,
            "CookieParam" => Place::Cookie,
            "FormParam" => {
                let name = a
                    .value()
                    .and_then(Expr::as_str)
                    .unwrap_or_else(|| g.name.clone());
                if vm.prog.class(&unwrap(&g.ty).name).is_some() {
                    object_params(w, vm, reading, &g.ty, None);
                } else {
                    reading.form_field(&name, param_schema(w, g), !g.is_optional());
                }
                return;
            }
            "ContextParam" | "SessionParam" | "FlashParam" | "BindParam" | "Param" => return,
            _ => continue,
        };
        let name = a.value().and_then(Expr::as_str).filter(|n| !n.is_empty());
        let name = name.unwrap_or_else(|| g.name.clone());
        add_param(w, reading, place, &name, g, !g.is_optional());
        return;
    }
    let skipped = [
        "Context",
        "Route",
        "Session",
        "FlashMap",
        "FileDownload",
        "Continuation",
        "QueryString",
        "Formdata",
        "Body",
        "Map",
        // Those of the first version.
        "Request",
        "Response",
        "RequestLogger",
    ];
    if skipped.contains(&g.ty.simple()) || g.ty.name.is_empty() {
        return;
    }
    add_body(w, reading, &g.ty, &[], !g.is_optional());
}

/// Annotated classes that no application was seen to add.
pub(crate) fn leftovers(w: &mut Web<'_>, vm: &Vm<'_>) {
    for class in vm.prog.all_classes() {
        let Some(scope) = vm.prog.scope_of(&class) else {
            continue;
        };
        let ours = [
            "io.jooby.annotation",
            "io.jooby.annotations",
            "org.jooby.mvc",
        ]
        .iter()
        .any(|p| scope.unit.imports_from(p));
        if !ours || class.is_abstract() || w.done.contains(&class.fq) {
            continue;
        }
        for action in actions(vm, &class, &|a| verb_of(a).is_some()) {
            let reason = "No application that was read adds the class of this route.";
            let text = format!("{}.{}", class.name, action.func.name);
            w.need(&action.told.file, action.told.line, &text, reason);
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::langs::oo::testing::*;

    #[test]
    fn annotated_classes_are_added_by_the_application() {
        let api = java(&[(
            "src/main/java/a/App.java",
            r#"
package a;
import io.jooby.*;
import io.jooby.annotation.*;

public class App extends Jooby {
    {
        path("/api", () -> mvc(new Plums_()));
    }
    public static void main(String[] args) { runApp(args, App::new); }
}

record Plum(int id) {}

@Path("/plums")
class Plums {
    @GET("/{id}")
    public Plum one(@PathParam int id, @QueryParam String colour) { return new Plum(id); }

    @POST
    public Plum add(Plum plum) { return plum; }

    @DELETE("/{id}")
    public void drop(@PathParam int id) {}
}

@Path("/lost")
class Lost {
    @GET public String x() { return "x"; }
}
"#,
        )]);
        assert_eq!(
            api.lines(),
            [
                "DELETE /api/plums/{id}",
                "GET /api/plums/{id}",
                "POST /api/plums"
            ]
        );
        assert_eq!(body(api.op("POST /api/plums")), "application/json Plum!");
        assert_eq!(statuses(api.op("DELETE /api/plums/{id}")), ["204"]);
        assert_eq!(api.needs().len(), 1);
    }
}
