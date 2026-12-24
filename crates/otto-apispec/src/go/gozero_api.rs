//! go-zero `.api` files: types and routes a service is generated from.

use std::cell::Cell;
use std::collections::BTreeMap;

use serde_json::{json, Value};

use super::ctx::tag_value;
use super::handler::has_operation;
use super::idl::{lex, Cursor, Tok};
use super::routes::join;
use super::schema::{with_options, with_rules};
use crate::langs::{Found, RepoFiles};
use crate::model::{
    object_schema, reference, unknown_schema, Auth, Body, Components, Op, Param, Place, Reply,
    Request, Scheme,
};
use crate::NeedsLook;

#[derive(Clone, Debug)]
enum Ty {
    Name(String),
    List(Box<Ty>),
    Map(Box<Ty>),
    Struct(Vec<Field>),
}

#[derive(Clone, Debug)]
struct Field {
    /// Empty for an embedded type.
    name: String,
    ty: Ty,
    tag: String,
    comment: Option<String>,
}

struct RouteDecl {
    method: String,
    path: String,
    line: u32,
    file: String,
    handler: String,
    summary: Option<String>,
    group: Option<String>,
    login: Option<Auth>,
    request: Option<Ty>,
    response: Option<Ty>,
}

#[derive(Default)]
struct Api {
    types: BTreeMap<String, Vec<Field>>,
    routes: Vec<RouteDecl>,
    /// Types inside types whose schema is written now.
    open: Cell<u8>,
}

/// Add the routes of `.api` files that no Go code registered.
pub(super) fn read(files: &RepoFiles, found: &mut Found) {
    let names = files.sources(&["api"]);
    if names.is_empty() {
        return;
    }
    // Files import each other, so one folder shares its types.
    let mut services: BTreeMap<String, Api> = BTreeMap::new();
    for rel in names {
        let Some(text) = files.text(rel) else {
            continue;
        };
        let folder = rel.split('/').next().filter(|_| rel.contains('/'));
        let api = services.entry(folder.unwrap_or("").to_owned()).or_default();
        parse(&text, rel, api);
    }
    let generated = found.ops.iter().any(|o| o.framework == "go-zero");
    for (folder, api) in &services {
        for route in &api.routes {
            if has_operation(found, &route.method, &route.path) {
                continue;
            }
            if generated {
                found.needs_look.push(NeedsLook {
                    file: route.file.clone(),
                    line: route.line,
                    text: format!("{} {}", route.method, route.path),
                    reason: "This file describes the route, but the Go code does not register it."
                        .to_owned(),
                });
                continue;
            }
            let op = operation(folder, api, route, &mut found.components);
            found.ops.push(op);
        }
    }
}

fn parse(text: &str, file: &str, api: &mut Api) {
    let mut c = Cursor::new(lex(text, true));
    let mut server: BTreeMap<String, String> = BTreeMap::new();
    while let Some(tok) = c.next() {
        match tok {
            Tok::Word(w) if w == "type" => {
                if c.eat('(') {
                    while c.peek().is_some() && !c.eat(')') {
                        if !declaration(&mut c, api) {
                            c.next();
                        }
                    }
                } else {
                    declaration(&mut c, api);
                }
            }
            Tok::Mark('@') if c.is_word("server") => {
                c.next();
                server = settings(&mut c);
            }
            Tok::Word(w) if w == "service" => {
                c.word();
                if c.eat('{') {
                    service(&mut c, file, &server, api);
                }
                server.clear();
            }
            Tok::Word(w) if w == "info" && c.eat('(') => c.skip_block('(', ')'),
            _ => {}
        }
    }
}

/// `( key: value ... )`, one setting on each line.
fn settings(c: &mut Cursor) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    if !c.eat('(') {
        return out;
    }
    while c.peek().is_some() && !c.eat(')') {
        let line = c.line();
        let Some(key) = c.word() else {
            c.next();
            continue;
        };
        c.eat(':');
        let mut value = String::new();
        while c.peek().is_some() && c.line() == line && c.peek() != Some(&Tok::Mark(')')) {
            match c.next() {
                Some(Tok::Word(w) | Tok::Text(w) | Tok::Tag(w)) => value.push_str(&w),
                Some(Tok::Mark(m)) => value.push(m),
                None => break,
            }
        }
        out.insert(key, value);
    }
    out
}

fn declaration(c: &mut Cursor, api: &mut Api) -> bool {
    let Some(name) = c.word() else {
        return false;
    };
    c.eat('=');
    if c.is_word("struct") {
        c.next();
    }
    if c.eat('{') {
        let fields = fields(c);
        api.types.insert(name, fields);
    } else if let Some(ty) = ty(c) {
        // `type Ids []int64` is written as a type with one nameless field.
        api.types.insert(
            name,
            vec![Field {
                name: String::new(),
                ty,
                tag: ALIAS.to_owned(),
                comment: None,
            }],
        );
    }
    true
}

/// Marks a type that only gives another one a name.
const ALIAS: &str = "alias";

fn fields(c: &mut Cursor) -> Vec<Field> {
    let mut out = Vec::new();
    while c.peek().is_some() && !c.eat('}') {
        let line = c.line();
        let pointer = c.eat('*');
        let Some(first) = c.word() else {
            c.next();
            continue;
        };
        let ends =
            c.line() != line || matches!(c.peek(), Some(Tok::Mark('}') | Tok::Tag(_)) | None);
        if pointer || ends {
            if let Some(Tok::Tag(_)) = c.peek() {
                c.next();
            }
            out.push(Field {
                name: String::new(),
                ty: Ty::Name(first),
                tag: String::new(),
                comment: None,
            });
            continue;
        }
        let mut names = vec![first];
        while c.eat(',') {
            names.extend(c.word());
        }
        let Some(ty) = ty(c) else {
            c.next();
            continue;
        };
        let at = c.at;
        let tag = match c.next() {
            Some(Tok::Tag(tag)) => tag,
            _ => {
                c.at = at;
                String::new()
            }
        };
        let comment = c.comment(line);
        for name in names {
            out.push(Field {
                name,
                ty: ty.clone(),
                tag: tag.clone(),
                comment: comment.clone(),
            });
        }
    }
    out
}

fn ty(c: &mut Cursor) -> Option<Ty> {
    c.inside(ty_here)
}

fn ty_here(c: &mut Cursor) -> Option<Ty> {
    while c.eat('*') {}
    if c.eat('[') {
        c.word();
        c.eat(']');
        return Some(Ty::List(Box::new(ty(c)?)));
    }
    let word = c.word()?;
    if word == "map" && c.eat('[') {
        ty(c)?;
        c.eat(']');
        return Some(Ty::Map(Box::new(ty(c)?)));
    }
    if (word == "struct" || word == "interface") && c.eat('{') {
        let inner = fields(c);
        return Some(if word == "struct" {
            Ty::Struct(inner)
        } else {
            Ty::Name("any".to_owned())
        });
    }
    Some(Ty::Name(word))
}

fn service(c: &mut Cursor, file: &str, server: &BTreeMap<String, String>, api: &mut Api) {
    let mut handler = String::new();
    let mut summary = None;
    while c.peek().is_some() && !c.eat('}') {
        if c.eat('@') {
            match c.word().as_deref() {
                Some("handler") => handler = c.word().unwrap_or_default(),
                Some("doc") => match c.peek() {
                    Some(Tok::Text(_)) => {
                        if let Some(Tok::Text(text)) = c.next() {
                            summary = Some(text);
                        }
                    }
                    _ => {
                        let doc = settings(c);
                        summary = doc
                            .get("summary")
                            .or_else(|| doc.get("description"))
                            .cloned();
                    }
                },
                _ => {}
            }
            continue;
        }
        let line = c.line();
        let Some(method) = c.word() else {
            c.next();
            continue;
        };
        let path = match c.peek() {
            Some(Tok::Word(p)) if p.starts_with('/') => p.clone(),
            _ => continue,
        };
        c.next();
        let request = payload(c);
        let response = if c.is_word("returns") {
            c.next();
            payload(c)
        } else {
            None
        };
        let prefix = server.get("prefix").cloned().unwrap_or_default();
        let login = if server.contains_key("jwt") {
            Some(Auth::Schemes {
                any_of: vec![vec![Scheme::Bearer]],
                optional: false,
            })
        } else if server.contains_key("middleware") || server.contains_key("signature") {
            None
        } else {
            Some(Auth::None)
        };
        api.routes.push(RouteDecl {
            method: method.to_uppercase(),
            path: join("go-zero", &prefix, &path),
            line,
            file: file.to_owned(),
            handler: std::mem::take(&mut handler),
            summary: summary.take(),
            group: server.get("group").cloned(),
            login,
            request,
            response,
        });
    }
}

fn payload(c: &mut Cursor) -> Option<Ty> {
    if !c.eat('(') {
        return None;
    }
    let out = ty(c);
    c.eat(')');
    out
}

fn basic(name: &str) -> Option<Value> {
    Some(match name {
        "string" => json!({"type": "string"}),
        "bool" => json!({"type": "boolean"}),
        "int64" => json!({"type": "integer", "format": "int64"}),
        "int32" => json!({"type": "integer", "format": "int32"}),
        "float64" | "float32" => json!({"type": "number"}),
        "any" | "interface" => json!({}),
        n if n.starts_with("int") => json!({"type": "integer"}),
        n if n.starts_with("uint") || n == "byte" => json!({"type": "integer", "minimum": 0}),
        _ => return None,
    })
}

fn schema(folder: &str, api: &Api, ty: &Ty, components: &mut Components) -> Value {
    // `type Shelf []Shelf` never comes to an end.
    if api.open.get() > 60 {
        return unknown_schema();
    }
    api.open.set(api.open.get() + 1);
    let out = schema_here(folder, api, ty, components);
    api.open.set(api.open.get() - 1);
    out
}

fn schema_here(folder: &str, api: &Api, ty: &Ty, components: &mut Components) -> Value {
    match ty {
        Ty::List(inner) => {
            let items = schema(folder, api, inner, components);
            json!({ "type": "array", "items": items })
        }
        Ty::Map(inner) => {
            let value = schema(folder, api, inner, components);
            json!({ "type": "object", "additionalProperties": value })
        }
        Ty::Struct(fields) => object(folder, api, fields, "json", components),
        Ty::Name(name) => {
            if let Some(schema) = basic(name) {
                return schema;
            }
            let Some(fields) = api.types.get(name) else {
                return unknown_schema();
            };
            if let [only] = fields.as_slice() {
                if only.tag == ALIAS {
                    return schema(folder, api, &only.ty, components);
                }
            }
            let (chosen, new) = components.claim(&format!("api:{folder}:{name}"), name, folder);
            if new {
                let schema = object(folder, api, fields, "json", components);
                components.fill(&chosen, schema);
            }
            reference(&chosen)
        }
    }
}

/// Fields of a type and of the types embedded in it.
fn flat<'a>(api: &'a Api, fields: &'a [Field], depth: u8) -> Vec<&'a Field> {
    let mut out = Vec::new();
    for field in fields {
        match &field.ty {
            Ty::Name(name) if field.name.is_empty() && depth < 8 => {
                if let Some(inner) = api.types.get(name) {
                    out.extend(flat(api, inner, depth + 1));
                }
            }
            _ => out.push(field),
        }
    }
    out
}

fn field_schema(
    folder: &str,
    api: &Api,
    field: &Field,
    options: &[&str],
    components: &mut Components,
) -> Value {
    let base = schema(folder, api, &field.ty, components);
    let rules = tag_value(&field.tag, "validate").unwrap_or_default();
    let mut out = with_options(with_rules(base, &rules), options);
    if let (Some(text), None) = (&field.comment, out.get("$ref")) {
        out["description"] = json!(text);
    }
    out
}

fn is_demanded(options: &[&str]) -> bool {
    !options
        .iter()
        .any(|o| *o == "optional" || *o == "omitempty" || o.starts_with("default="))
}

fn object(
    folder: &str,
    api: &Api,
    fields: &[Field],
    tag: &str,
    components: &mut Components,
) -> Value {
    let mut properties = Vec::new();
    let mut required = Vec::new();
    for field in flat(api, fields, 0) {
        let raw = tag_value(&field.tag, tag);
        if raw.is_none() && !field.tag.is_empty() {
            // It travels in the path, the query or a header.
            continue;
        }
        let raw = raw.unwrap_or_default();
        let mut parts = raw.split(',').map(str::trim);
        let name = match parts.next().unwrap_or("") {
            "-" => continue,
            "" => field.name.clone(),
            name => name.to_owned(),
        };
        let options: Vec<&str> = parts.collect();
        if is_demanded(&options) {
            required.push(name.clone());
        }
        let schema = field_schema(folder, api, field, &options, components);
        properties.push((name, schema));
    }
    object_schema(properties, required)
}

fn operation(folder: &str, api: &Api, route: &RouteDecl, components: &mut Components) -> Op {
    let mut op = Op {
        method: route.method.clone(),
        path: route.path.clone(),
        file: route.file.clone(),
        line: route.line,
        framework: "go-zero".to_owned(),
        handler: route.handler.clone(),
        summary: route.summary.clone(),
        tags: route.group.iter().cloned().collect(),
        auth: route.login.clone().unwrap_or(Auth::Unknown),
        ..Op::default()
    };
    if let Some(request) = &route.request {
        op.request = Request::None;
        let fields = match request {
            Ty::Name(name) => api.types.get(name).cloned(),
            Ty::Struct(fields) => Some(fields.clone()),
            _ => None,
        };
        let carries = !matches!(route.method.as_str(), "GET" | "HEAD" | "OPTIONS");
        let mut in_body = fields.is_none();
        let mut elsewhere = false;
        for field in flat(api, fields.as_deref().unwrap_or(&[]), 0) {
            let place = [
                ("path", Place::Path),
                ("form", Place::Query),
                ("header", Place::Header),
            ]
            .into_iter()
            .find_map(|(tag, place)| tag_value(&field.tag, tag).map(|v| (place, v)));
            let Some((place, raw)) = place else {
                in_body = true;
                continue;
            };
            elsewhere = true;
            let mut parts = raw.split(',').map(str::trim);
            let name = parts.next().unwrap_or("").to_owned();
            let options: Vec<&str> = parts.collect();
            op.params.push(Param {
                place,
                schema: field_schema(folder, api, field, &options, components),
                required: place == Place::Path || is_demanded(&options),
                description: field.comment.clone(),
                name,
            });
        }
        if in_body && carries {
            let schema = match (&fields, elsewhere) {
                (Some(fields), true) => object(folder, api, fields, "json", components),
                _ => schema(folder, api, request, components),
            };
            op.request = Request::Bodies {
                bodies: vec![Body {
                    mime: "application/json".to_owned(),
                    schema,
                }],
                required: true,
            };
        }
    }
    let schema = route
        .response
        .as_ref()
        .map(|r| schema(folder, api, r, components));
    op.replies.push(Reply {
        status: Some(200),
        mime: schema.as_ref().map(|_| "application/json".to_owned()),
        schema,
        unknown: false,
    });
    op
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = r#"
syntax = "v1"
info ( title: "Shelves" )
type Paging {
    Page int `form:"page,default=1"` // Which page
}
type (
    ListReq {
        Paging
        Shelf string `path:"shelf"`
    }
    Book {
        Title string `json:"title"`
        Pages int64 `json:"pages,optional,range=[1:900]"`
    }
    ListResp {
        Books []Book `json:"books"`
    }
)
@server (
    prefix: /v1
    group: books
    jwt: Auth
)
service shelf-api {
    @doc "List the books of a shelf"
    @handler listBooks
    get /shelves/:shelf/books (ListReq) returns (ListResp)

    @handler addBook
    post /books (Book)
}
"#;

    #[test]
    fn routes_types_and_places_are_read() {
        let mut api = Api::default();
        parse(SOURCE, "shelf.api", &mut api);
        assert_eq!(api.routes.len(), 2);
        let mut components = Components::default();
        let list = operation("", &api, &api.routes[0], &mut components);
        assert_eq!(
            (list.method.as_str(), list.path.as_str()),
            ("GET", "/v1/shelves/:shelf/books")
        );
        assert_eq!(list.summary.as_deref(), Some("List the books of a shelf"));
        let params: Vec<(&str, bool)> = list
            .params
            .iter()
            .map(|p| (p.name.as_str(), p.required))
            .collect();
        assert_eq!(params, [("page", false), ("shelf", true)]);
        assert!(matches!(list.request, Request::None));
        assert!(matches!(list.auth, Auth::Schemes { .. }));
        let add = operation("", &api, &api.routes[1], &mut components);
        assert!(matches!(add.request, Request::Bodies { .. }));
        let book = &components.schemas["Book"];
        assert_eq!(book["required"], json!(["title"]));
        assert_eq!(book["properties"]["pages"]["maximum"], 900);
    }
}
