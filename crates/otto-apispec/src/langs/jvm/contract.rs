//! Classes written for interfaces a build generates from an OpenAPI file: the
//! paths are in the file, the methods have the names of its operations.

use std::rc::Rc;

use serde_yaml::Value;

use super::{jaxrs, Builds};
use crate::langs::oo::config::module_of;
use crate::langs::oo::eval::Vm;
use crate::langs::oo::handler::{untold, Reading};
use crate::langs::oo::ir::*;
use crate::langs::oo::routes::{join, Origin, Route, Web};
use crate::langs::oo::text::camel;
use crate::langs::RepoFiles;
use crate::model::Op;

const VERBS: &[&str] = &[
    "get", "post", "put", "delete", "patch", "head", "options", "trace",
];

/// An OpenAPI file with the names of its operations.
pub(crate) struct Design {
    module: String,
    /// The path of its first server.
    server: String,
    ops: Vec<Named>,
}

struct Named {
    name: String,
    method: &'static str,
    path: String,
}

/// The OpenAPI files of a repository.
pub(crate) fn designs(repo: &RepoFiles) -> Vec<Design> {
    let mut out = Vec::new();
    for rel in repo.sources(&["yaml", "yml", "json"]) {
        let Some(text) = repo.text(rel) else { continue };
        let ours =
            text.contains("operationId") && (text.contains("openapi") || text.contains("swagger"));
        let Some(doc) = ours
            .then(|| serde_yaml::from_str::<Value>(&text).ok())
            .flatten()
        else {
            continue;
        };
        let mut ops = Vec::new();
        for (path, item) in doc["paths"].as_mapping().into_iter().flatten() {
            for method in VERBS {
                let id = item.get(*method).and_then(|op| op["operationId"].as_str());
                if let (Some(path), Some(id)) = (path.as_str(), id) {
                    ops.push(Named {
                        name: method_name(id),
                        method,
                        path: path.to_owned(),
                    });
                }
            }
        }
        let url = doc["servers"][0]["url"].as_str().unwrap_or("");
        let server = match url.split_once("://") {
            Some((_, rest)) => rest.split_once('/').map_or("", |(_, p)| p),
            None => url,
        };
        let server = doc["basePath"].as_str().unwrap_or(server);
        out.push(Design {
            module: module_of(rel),
            server: format!("/{}", server.trim_matches('/')),
            ops,
        });
    }
    out
}

/// `list-pets` and `ListPets` are both generated as `listPets`.
fn method_name(id: &str) -> String {
    let mut out = String::new();
    for part in id.split(|c: char| !c.is_alphanumeric()) {
        let mut chars = part.chars();
        if let Some(first) = chars.next() {
            out.extend(first.to_uppercase());
            out.push_str(chars.as_str());
        }
    }
    camel(&out)
}

pub(crate) fn read(w: &mut Web<'_>, vm: &Vm<'_>, builds: &Builds) {
    if builds.designs.is_empty() {
        return;
    }
    for class in vm.prog.all_classes() {
        if class.is_abstract() || class.fq.contains('#') || w.done.contains(&class.fq) {
            continue;
        }
        let Some(scope) = vm.prog.scope_of(&class) else {
            continue;
        };
        // The interface is not among the sources.
        let made = class
            .parents
            .iter()
            .find(|p| vm.prog.parent_class(&class, p, &scope).is_none());
        let Some(made) = made else { continue };
        let methods: Vec<&Rc<Func>> = class.methods.iter().filter(|m| is_plain(m)).collect();
        let module = module_of(&class.file);
        let near = |d: &&Design| d.module == module;
        let only = || (builds.designs.len() == 1).then(|| &builds.designs[0]);
        let designs: Vec<&Design> = builds.designs.iter().filter(near).collect();
        let designs = match designs.is_empty() {
            true => only().into_iter().collect(),
            false => designs,
        };
        let count = |d: &Design| {
            let sure = methods.iter().filter(|m| is_override(m));
            sure.filter(|m| d.ops.iter().any(|o| o.name == m.name))
                .count()
        };
        let Some(design) = designs.into_iter().max_by_key(|d| count(d)) else {
            continue;
        };
        if count(design) == 0 {
            continue;
        }
        let spring = builds.has(&class.file, "springframework")
            || scope.unit.imports_from("org.springframework");
        let node = if spring {
            let node = w.node("spring", Origin::Made);
            // Only the controller made for a delegate has the path of the server.
            if made.simple().ends_with("Delegate") {
                w.nodes[node].prefix.clone_from(&design.server);
            }
            node
        } else {
            jaxrs::node_of(w, vm, builds, &class.file)
        };
        w.done.insert(class.fq.clone());
        let fronts = match spring {
            true => super::spring::fronts(w, vm, &class, &scope),
            false => Some(vec![String::new()]),
        };
        let Some(fronts) = fronts else {
            let reason = "The path of this class is worked out at run time.";
            w.need(&class.file, class.line, &class.name, reason);
            continue;
        };
        for func in methods {
            let same = design.ops.iter().filter(|o| o.name == func.name);
            for (named, front) in same.flat_map(|o| fronts.iter().map(move |f| (o, f))) {
                let mut reading = Reading::new();
                reading.replies.push(untold(None));
                let op = Op {
                    method: named.method.to_uppercase(),
                    path: join(front, &named.path),
                    file: class.file.to_string(),
                    line: func.line,
                    framework: w.nodes[node].framework.to_owned(),
                    handler: format!("{}.{}", class.name, func.name),
                    description: func.doc.clone(),
                    ..Op::default()
                };
                let route = Route {
                    op,
                    reading,
                    class: class.fq.clone(),
                    ..Route::default()
                };
                w.route(node, route);
            }
        }
    }
}

fn is_override(func: &Func) -> bool {
    has_anno(&func.annos, &["Override"]) || func.is("override")
}

/// A method that may stand for one of the interface: it has no path of its own.
fn is_plain(func: &Func) -> bool {
    let own =
        |a: &Anno| a.name.ends_with("Mapping") || VERBS.contains(&a.name.to_lowercase().as_str());
    let hidden = func.is("private") || func.is("protected") || func.is("static");
    !hidden && func.body.is_some() && !func.annos.iter().any(own)
}

#[cfg(test)]
mod tests {
    use super::method_name;
    use crate::langs::oo::testing::*;

    const DESIGN: &str = r#"
openapi: 3.0.3
info: {title: Buoys, version: "1"}
servers: [{url: "https://example.org/v4"}]
paths:
  /buoys:
    get: {operationId: list-buoys, responses: {"200": {description: ok}}}
    post: {operationId: addBuoy, responses: {"201": {description: ok}}}
  /buoys/{id}:
    get: {operationId: getBuoy, responses: {"200": {description: ok}}}
"#;

    #[test]
    fn names_of_operations_as_methods() {
        assert_eq!(method_name("list-pets"), "listPets");
        assert_eq!(method_name("ListPets"), "listPets");
        assert_eq!(method_name("pets.find_one"), "petsFindOne");
    }

    #[test]
    fn resources_for_generated_interfaces() {
        let api = java(&[
            ("buoys/src/main/resources/openapi/openapi.yml", DESIGN),
            ("other/src/main/resources/openapi/openapi.yml", DESIGN),
            (
                "buoys/src/main/java/a/BuoyResource.java",
                r#"
package a;
import a.api.BuoysResource;
import io.quarkus.logging.Log;
import jakarta.ws.rs.core.Response;

public class BuoyResource implements BuoysResource {
    @Override public Response listBuoys() { return Response.ok().build(); }
    @Override public Response getBuoy(Long id) { return Response.ok().build(); }
    @Override public String toString() { return "x"; }
    public Response addBuoy(Buoy buoy) { return Response.ok().build(); }
    private void addBuoy(String name) {}
}
"#,
            ),
        ]);
        assert_eq!(
            api.lines(),
            ["GET /buoys", "GET /buoys/{id}", "POST /buoys"]
        );
    }

    #[test]
    fn a_delegate_of_spring() {
        let class = |parent: &str| {
            format!(
                r#"
package a;
import org.springframework.http.ResponseEntity;
import org.springframework.stereotype.Service;

@Service
public class Buoys implements {parent} {{
    @Override public ResponseEntity<Void> addBuoy(Buoy buoy) {{ return ResponseEntity.ok().build(); }}
}}
"#
            )
        };
        let read = |parent: &str| {
            let files = [
                ("src/main/resources/buoys.yaml", DESIGN),
                ("src/main/java/a/Buoys.java", &class(parent)),
            ];
            java(&files).lines()
        };
        assert_eq!(read("BuoysApiDelegate"), ["POST /v4/buoys"]);
        assert_eq!(read("BuoysApi"), ["POST /buoys"]);
        // The class may put a path in front of those of the interface.
        let front = class("BuoysApi").replace("@Service", "@org.springframework.web.bind.annotation.RestController\n@org.springframework.web.bind.annotation.RequestMapping(\"api\")");
        let files = [
            ("src/main/resources/buoys.yaml", DESIGN),
            ("src/main/java/a/Buoys.java", &front),
        ];
        assert_eq!(java(&files).lines(), ["POST /api/buoys"]);
    }
}
