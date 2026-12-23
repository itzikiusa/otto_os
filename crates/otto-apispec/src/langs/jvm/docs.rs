//! What springdoc, Swagger and MicroProfile OpenAPI annotations state about an
//! operation.

use serde_json::{json, Value};

use crate::langs::oo::annotated::{class_arg, nested, texts, words};
use crate::langs::oo::eval::{Val, Vm};
use crate::langs::oo::handler::{plain_mime, untold, with_body, Reading, JSON};
use crate::langs::oo::ir::*;
use crate::langs::oo::program::Scope;
use crate::langs::oo::routes::{Login, Route, Web};
use crate::langs::oo::status::status_of;
use crate::model::{is_unknown_schema, unknown_schema, Place, Reply, Scheme};

/// Whether an annotation keeps a parameter out of the documents; the framework
/// fills it in itself.
pub(crate) fn is_hidden(annos: &[Anno]) -> bool {
    annos.iter().any(|a| {
        matches!(a.name.as_str(), "ApiIgnore" | "Hidden")
            || (matches!(a.name.as_str(), "Parameter" | "ApiParam") && is_true(a.get("hidden")))
    })
}

fn is_true(e: Option<&Expr>) -> bool {
    e.is_some_and(|e| matches!(&*e.ex, Ex::Bool(true)))
}

struct Docs<'a, 'p> {
    vm: &'a Vm<'p>,
    scope: &'a Scope,
}

/// Add what the annotations of a method and its class state to a route.
pub(crate) fn state(
    w: &Web<'_>,
    vm: &Vm<'_>,
    scope: &Scope,
    (own, class): (&[Anno], &[Anno]),
    route: &mut Route,
) {
    let docs = Docs { vm, scope };
    for a in own {
        match a.name.as_str() {
            "Operation" | "ApiOperation" => docs.operation(w, a, route),
            "ApiResponses" | "APIResponses" => {
                for inner in nested(a.value()) {
                    docs.response(w, &inner, route);
                }
            }
            "ApiResponse" | "APIResponse" => docs.response(w, a, route),
            "APIResponseSchema" => {
                if let Some(ty) = class_arg(vm, a.value(), scope) {
                    let status = a.get("responseCode").and_then(|e| docs.status(e));
                    let reply = with_body(Some(status.unwrap_or(200)), JSON, w.schemas.of(&ty));
                    stated(&mut route.reading, reply);
                }
            }
            "RequestBody" if a.get("content").is_some() => docs.body(w, a, route),
            "Deprecated" => route.op.deprecated = true,
            "Hidden" | "ApiIgnore" => hidden(route),
            "Parameters" => {
                for inner in nested(a.value()) {
                    docs.parameter(w, &inner, route);
                }
            }
            "Parameter" => docs.parameter(w, a, route),
            "ApiImplicitParams" => {
                for inner in nested(a.value()) {
                    docs.implicit(w, &inner, route);
                }
            }
            "ApiImplicitParam" => docs.implicit(w, a, route),
            _ => {}
        }
    }
    for a in own.iter().chain(class) {
        docs.shared(a, route);
    }
    if class.iter().any(|a| a.name == "Deprecated") {
        route.op.deprecated = true;
    }
    if is_hidden(class) {
        hidden(route);
    }
}

fn hidden(route: &mut Route) {
    let note = "Left out of the project's own API documents.".to_owned();
    if !route.op.notes.contains(&note) {
        route.op.notes.push(note);
    }
}

/// A stated reply replaces a read one of the same status without a known body.
fn stated(reading: &mut Reading, reply: Reply) {
    match reading
        .replies
        .iter_mut()
        .find(|r| r.status == reply.status)
    {
        Some(known) => {
            if reply.schema.is_some() {
                *known = reply;
            }
        }
        None => reading.replies.push(reply),
    }
}

impl Docs<'_, '_> {
    fn text(&self, e: Option<&Expr>) -> Option<String> {
        let text = self.vm.text(e?, self.scope)?;
        (!text.trim().is_empty()).then(|| text.trim().to_owned())
    }

    fn status(&self, e: &Expr) -> Option<i64> {
        status_of(&self.vm.constant(e, self.scope))
    }

    fn operation(&self, w: &Web<'_>, a: &Anno, route: &mut Route) {
        let swagger2 = a.name == "ApiOperation";
        let summary = if swagger2 {
            a.value()
        } else {
            a.get("summary")
        };
        if let Some(text) = self.text(summary) {
            route.op.summary = Some(text);
        }
        let more = if swagger2 {
            a.get("notes")
        } else {
            a.get("description")
        };
        if let Some(text) = self.text(more) {
            route.op.description = Some(text);
        }
        if let Some(id) = self.text(a.first_of(&["operationId", "nickname"])) {
            route.op.operation_id = Some(id);
        }
        if let Some(tags) = a.get("tags") {
            route
                .op
                .tags
                .extend(texts(self.vm, Some(tags), self.scope).unwrap_or_default());
        }
        route.op.deprecated |= is_true(a.get("deprecated"));
        if is_true(a.get("hidden")) {
            hidden(route);
        }
        for inner in nested(a.get("responses")) {
            self.response(w, &inner, route);
        }
        for inner in nested(a.get("parameters")) {
            self.parameter(w, &inner, route);
        }
        for inner in nested(a.get("requestBody")) {
            self.body(w, &inner, route);
        }
        for inner in nested(a.get("security")) {
            self.security(&inner, route);
        }
        if swagger2 {
            if let Some(ty) = class_arg(self.vm, a.get("response"), self.scope) {
                let status = a.get("code").and_then(|e| self.status(e)).unwrap_or(200);
                let schema = self.contained(w, a, &ty);
                stated(&mut route.reading, with_body(Some(status), JSON, schema));
            }
        }
    }

    fn contained(&self, w: &Web<'_>, a: &Anno, ty: &Type) -> Value {
        match self.text(a.get("responseContainer")).as_deref() {
            Some("List" | "Set") => w.schemas.of(&Type::array(ty.clone())),
            Some("Map") => json!({"type": "object", "additionalProperties": w.schemas.of(ty)}),
            _ => w.schemas.of(ty),
        }
    }

    fn response(&self, w: &Web<'_>, a: &Anno, route: &mut Route) {
        let code = a.first_of(&["responseCode", "code"]).or_else(|| a.value());
        // `default` covers whatever is not listed.
        let status = code.and_then(|e| self.status(e));
        if let Some(ty) = class_arg(self.vm, a.get("response"), self.scope) {
            let schema = self.contained(w, a, &ty);
            stated(&mut route.reading, with_body(status, JSON, schema));
            return;
        }
        let Some(content) = a.get("content") else {
            stated(&mut route.reading, untold(status));
            return;
        };
        let list = nested(Some(content));
        let mut any = false;
        for c in &list {
            if let Some((mimes, schema)) = self.content(w, c) {
                any = true;
                for mime in mimes {
                    stated(&mut route.reading, with_body(status, &mime, schema.clone()));
                }
            }
        }
        if !any {
            // `content = @Content` says that there is none.
            let none = Reply {
                unknown: false,
                ..untold(status)
            };
            stated(&mut route.reading, none);
        }
    }

    /// Media types and schema of `@Content`.
    fn content(&self, w: &Web<'_>, c: &Anno) -> Option<(Vec<String>, Value)> {
        let mimes: Vec<String> = words(self.vm, c.get("mediaType"), self.scope)
            .iter()
            .filter(|m| m.contains('/'))
            .map(|m| plain_mime(m))
            .collect();
        let schema = nested(c.get("array"))
            .first()
            .map(|array| {
                let items = nested(
                    array
                        .first_of(&["schema", "items"])
                        .or_else(|| array.value()),
                );
                let inner = items.first().and_then(|s| self.schema(w, s));
                json!({"type": "array", "items": inner.unwrap_or_else(unknown_schema)})
            })
            .or_else(|| {
                nested(c.get("schema"))
                    .first()
                    .and_then(|s| self.schema(w, s))
            });
        if mimes.is_empty() && schema.is_none() {
            return None;
        }
        let mimes = if mimes.is_empty() {
            vec![JSON.to_owned()]
        } else {
            mimes
        };
        Some((mimes, schema.unwrap_or_else(unknown_schema)))
    }

    fn schema(&self, w: &Web<'_>, s: &Anno) -> Option<Value> {
        if let Some(ty) = class_arg(self.vm, s.get("implementation"), self.scope) {
            return Some(w.schemas.of(&ty));
        }
        for key in ["oneOf", "anyOf"] {
            let list = crate::langs::oo::annotated::class_args(self.vm, s.get(key), self.scope);
            if !list.is_empty() {
                let list: Vec<Value> = list.iter().map(|t| w.schemas.of(t)).collect();
                return Some(json!({ key: list }));
            }
        }
        let kind = self
            .text(s.get("type"))
            .or_else(|| s.get("type").and_then(Expr::tail).map(str::to_lowercase))?;
        let mut out = json!({ "type": kind });
        if let Some(format) = self.text(s.get("format")) {
            out["format"] = json!(format);
        }
        Some(out)
    }

    fn body(&self, w: &Web<'_>, a: &Anno, route: &mut Route) {
        for c in nested(a.get("content")) {
            let Some((mimes, schema)) = self.content(w, &c) else {
                continue;
            };
            if is_unknown_schema(&schema) && !route.reading.bodies.is_empty() {
                continue;
            }
            for mime in mimes {
                route.reading.bodies.retain(|b| b.mime != mime);
                route
                    .reading
                    .body(&mime, schema.clone(), is_true(a.get("required")));
            }
        }
    }

    fn parameter(&self, w: &Web<'_>, a: &Anno, route: &mut Route) {
        let Some(name) = self.text(a.get("name")) else {
            return;
        };
        if is_true(a.get("hidden")) {
            route.reading.params.retain(|p| p.name != name);
            return;
        }
        let described = self.text(a.get("description"));
        let place = match a.get("in").and_then(Expr::tail) {
            Some("PATH") => Some(Place::Path),
            Some("QUERY") => Some(Place::Query),
            Some("HEADER") => Some(Place::Header),
            Some("COOKIE") => Some(Place::Cookie),
            _ => None,
        };
        let known = route
            .reading
            .params
            .iter_mut()
            .find(|p| p.name == name && place.is_none_or(|q| q == p.place));
        if let Some(p) = known {
            p.required |= is_true(a.get("required"));
            p.description = described.or(p.description.take());
            return;
        }
        let Some(place) = place else { return };
        let schema = nested(a.get("schema"))
            .first()
            .and_then(|s| self.schema(w, s));
        let schema = schema.unwrap_or_else(|| json!({"type": "string"}));
        route
            .reading
            .param(place, &name, schema, is_true(a.get("required")));
        if let Some(p) = route.reading.params.last_mut() {
            p.description = described;
        }
    }

    /// Swagger 2: `@ApiImplicitParam(name = "X", paramType = "header")`.
    fn implicit(&self, w: &Web<'_>, a: &Anno, route: &mut Route) {
        let Some(name) = self.text(a.get("name")) else {
            return;
        };
        let place = match self.text(a.get("paramType")).as_deref() {
            Some("path") => Place::Path,
            Some("query") => Place::Query,
            Some("header") => Place::Header,
            _ => return,
        };
        let ty = match self.text(a.get("dataType")).as_deref() {
            Some("int" | "integer" | "Integer") => "int",
            Some("long" | "Long") => "long",
            Some("boolean" | "Boolean") => "boolean",
            _ => "String",
        };
        let schema = w.schemas.of(&Type::plain(ty));
        route
            .reading
            .param(place, &name, schema, is_true(a.get("required")));
    }

    /// Annotations that may stand on the class as well.
    fn shared(&self, a: &Anno, route: &mut Route) {
        match a.name.as_str() {
            "Tag" => {
                if let Some(name) = self.text(a.get("name").or_else(|| a.value())) {
                    if !route.op.tags.contains(&name) {
                        route.op.tags.push(name);
                    }
                }
            }
            "Tags" => {
                for inner in nested(a.value()) {
                    self.shared(&inner, route);
                }
            }
            "Api" => {
                if let Some(tags) = a.get("tags") {
                    let tags = texts(self.vm, Some(tags), self.scope).unwrap_or_default();
                    route.op.tags.extend(tags);
                }
            }
            "SecurityRequirement" => self.security(a, route),
            "SecurityRequirements" => {
                let list = nested(a.value());
                if list.is_empty() && route.login.is_none() {
                    route.login = Some(Login::Open);
                }
                for inner in list {
                    self.security(&inner, route);
                }
            }
            _ => {}
        }
    }

    fn security(&self, a: &Anno, route: &mut Route) {
        let Some(name) = self.text(a.get("name")) else {
            return;
        };
        match &mut route.login {
            Some(Login::Named { names, .. }) => {
                if !names.contains(&name) {
                    names.push(name);
                }
            }
            // The kind the documents name is more than "some login".
            None | Some(Login::Need(_)) => {
                route.login = Some(Login::Named {
                    names: vec![name],
                    optional: false,
                });
            }
            Some(Login::Open) => {}
        }
    }
}

/// Login methods that `@SecurityScheme` declares.
pub(crate) fn schemes(w: &mut Web<'_>, vm: &Vm<'_>) {
    for class in vm.prog.all_classes() {
        let Some(scope) = vm.prog.scope_of(&class) else {
            continue;
        };
        let mut list: Vec<Anno> = Vec::new();
        for a in &class.annos {
            match a.name.as_str() {
                "SecurityScheme" => list.push(a.clone()),
                "SecuritySchemes" => list.extend(nested(a.value())),
                _ => {}
            }
        }
        let docs = Docs { vm, scope: &scope };
        for a in &list {
            let name = docs.text(a.first_of(&["securitySchemeName", "name"]));
            let Some(name) = name else { continue };
            let kind = a
                .get("type")
                .and_then(Expr::tail)
                .unwrap_or("")
                .to_uppercase();
            let scheme = match kind.as_str() {
                "HTTP" => match docs
                    .text(a.get("scheme"))
                    .unwrap_or_default()
                    .to_lowercase()
                    .as_str()
                {
                    "basic" => Scheme::Basic,
                    _ => Scheme::Bearer,
                },
                "OAUTH2" | "OPENIDCONNECT" => Scheme::Bearer,
                "APIKEY" => {
                    let own = docs
                        .text(a.first_of(&["paramName", "apiKeyName"]))
                        .unwrap_or_else(|| name.clone());
                    match a.get("in").and_then(Expr::tail) {
                        Some("COOKIE") => Scheme::Cookie(own),
                        Some("QUERY") => Scheme::Query(own),
                        _ => Scheme::Header(own),
                    }
                }
                _ => continue,
            };
            w.providers.insert(name, vec![scheme]);
        }
    }
}

/// Whether a value is the name of a view that sends the browser elsewhere.
pub(crate) fn is_redirect(val: &Val) -> bool {
    val.as_str()
        .is_some_and(|s| s.starts_with("redirect:") || s.starts_with("forward:"))
}
