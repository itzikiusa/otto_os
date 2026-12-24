//! gRPC-Gateway: HTTP routes from `google.api.http` options in `.proto` files.

use std::collections::BTreeMap;

use serde_json::{json, Value};

use super::handler::has_operation;
use super::idl::{lex, Cursor, Tok};
use crate::langs::{Found, RepoFiles};
use crate::model::{
    object_schema, reference, unknown_schema, Auth, Body, Components, Op, Param, Place, Reply,
    Request,
};
use crate::text::literal_colons;
use crate::NeedsLook;

const MAX_DEPTH: u8 = 6;

struct Field {
    name: String,
    ty: String,
    many: bool,
    /// Value type of a map.
    map: Option<String>,
    required: bool,
    comment: Option<String>,
}

#[derive(Default)]
struct Message {
    fields: Vec<Field>,
}

struct Binding {
    method: String,
    path: String,
    body: Option<String>,
}

struct Rpc {
    service: String,
    name: String,
    /// Package and enclosing names, for looking types up.
    scope: String,
    request: String,
    response: String,
    streams: bool,
    bindings: Vec<Binding>,
    file: String,
    line: u32,
    comment: Option<String>,
}

#[derive(Default)]
struct Protos {
    messages: BTreeMap<String, Message>,
    enums: BTreeMap<String, Vec<String>>,
    rpcs: Vec<Rpc>,
}

pub(super) fn read(files: &RepoFiles, found: &mut Found) {
    let names = files.sources(&["proto"]);
    if names.is_empty() {
        return;
    }
    let mut protos = Protos::default();
    for rel in names {
        let Some(text) = files.text(rel) else {
            continue;
        };
        parse(&text, rel, &mut protos);
    }
    let annotated: Vec<&Rpc> = protos
        .rpcs
        .iter()
        .filter(|r| !r.bindings.is_empty() && !r.scope.starts_with("google."))
        .collect();
    if annotated.is_empty() {
        return;
    }
    // Generated code defines the registration; only a call puts it to use.
    let go = files.sources(&["go"]);
    let mut calls = String::new();
    for rel in go.iter().filter(|r| !r.ends_with(".pb.gw.go")) {
        let Some(text) = files.text(rel) else {
            continue;
        };
        for line in text.lines().filter(|l| l.contains("Handler")) {
            if !line.trim_start().starts_with("func ") {
                calls.push_str(line);
                calls.push('\n');
            }
        }
    }
    for rpc in annotated {
        let served = go.is_empty() || calls.contains(&format!("Register{}Handler", rpc.service));
        for binding in &rpc.bindings {
            let path = template(&binding.path);
            if has_operation(found, &binding.method, &path) {
                continue;
            }
            if !served {
                found.needs_look.push(NeedsLook {
                    file: rpc.file.clone(),
                    line: rpc.line,
                    text: format!("{} {}", binding.method, path.replace("::", ":")),
                    reason: format!(
                        "This file describes the route, but no code that serves {} over HTTP was \
                         found.",
                        rpc.service
                    ),
                });
                continue;
            }
            let op = operation(&protos, rpc, binding, path, &mut found.components);
            found.ops.push(op);
        }
    }
}

/// `/v1/{name=shelves/*}/books` to `/v1/{name}/books`, with a colon as text.
fn template(path: &str) -> String {
    let mut out = String::new();
    let mut skipping = false;
    for c in path.chars() {
        match c {
            '=' => skipping = true,
            '}' => {
                skipping = false;
                out.push(c);
            }
            _ if skipping => {}
            c => out.push(c),
        }
    }
    literal_colons(&out)
}

fn parse(text: &str, file: &str, out: &mut Protos) {
    let mut c = Cursor::new(lex(text, false));
    let mut package = String::new();
    while let Some(tok) = c.next() {
        let Tok::Word(word) = tok else { continue };
        match word.as_str() {
            "package" => package = c.word().unwrap_or_default(),
            "message" => message(&mut c, &package, out),
            "enum" => enumeration(&mut c, &package, out),
            "service" => service(&mut c, file, &package, out),
            "option" | "import" | "syntax" | "edition" | "extend" => {
                while let Some(tok) = c.next() {
                    if tok == Tok::Mark('{') {
                        c.skip_block('{', '}');
                        if word == "extend" {
                            break;
                        }
                    } else if tok == Tok::Mark(';') {
                        break;
                    }
                }
            }
            _ => {}
        }
    }
}

fn within(scope: &str, name: &str) -> String {
    if scope.is_empty() {
        name.to_owned()
    } else {
        format!("{scope}.{name}")
    }
}

fn enumeration(c: &mut Cursor, scope: &str, out: &mut Protos) {
    let name = c.word().unwrap_or_default();
    if !c.eat('{') {
        return;
    }
    let mut values = Vec::new();
    while c.peek().is_some() && !c.eat('}') {
        let Some(word) = c.word() else {
            c.next();
            continue;
        };
        if word != "option" && word != "reserved" && c.peek() == Some(&Tok::Mark('=')) {
            values.push(word);
        }
        while let Some(tok) = c.next() {
            if tok == Tok::Mark(';') {
                break;
            }
        }
    }
    out.enums.insert(within(scope, &name), values);
}

fn message(c: &mut Cursor, scope: &str, out: &mut Protos) {
    let name = c.word().unwrap_or_default();
    let full = within(scope, &name);
    if !c.eat('{') {
        return;
    }
    let mut fields = Vec::new();
    c.inside(|c| {
        members(c, &full, &mut fields, out);
        Some(())
    });
    out.messages.insert(full, Message { fields });
}

/// Everything between the braces of a message or a `oneof`.
fn members(c: &mut Cursor, full: &str, fields: &mut Vec<Field>, out: &mut Protos) {
    while c.peek().is_some() && !c.eat('}') {
        let line = c.line();
        let Some(mut word) = c.word() else {
            c.next();
            continue;
        };
        match word.as_str() {
            "message" => {
                message(c, full, out);
                continue;
            }
            "enum" => {
                enumeration(c, full, out);
                continue;
            }
            "oneof" => {
                c.word();
                if c.eat('{') {
                    c.inside(|c| {
                        members(c, full, fields, out);
                        Some(())
                    });
                }
                continue;
            }
            "option" | "reserved" | "extensions" => {
                while let Some(tok) = c.next() {
                    if tok == Tok::Mark(';') {
                        break;
                    }
                }
                continue;
            }
            _ => {}
        }
        let many = word == "repeated";
        if matches!(word.as_str(), "repeated" | "optional" | "required") {
            word = c.word().unwrap_or_default();
        }
        let mut map = None;
        if word == "map" && c.eat('<') {
            c.word();
            c.eat(',');
            map = c.word();
            c.eat('>');
        }
        let Some(name) = c.word() else { continue };
        let mut required = false;
        while let Some(tok) = c.next() {
            match tok {
                Tok::Mark(';') => break,
                // `[(google.api.field_behavior) = REQUIRED]`
                Tok::Word(w) if w == "REQUIRED" => required = true,
                _ => {}
            }
        }
        fields.push(Field {
            name,
            ty: word,
            many,
            map,
            required,
            comment: c.comment(line),
        });
    }
}

fn service(c: &mut Cursor, file: &str, package: &str, out: &mut Protos) {
    let service = c.word().unwrap_or_default();
    if !c.eat('{') {
        return;
    }
    while c.peek().is_some() && !c.eat('}') {
        let line = c.line();
        let Some(word) = c.word() else {
            c.next();
            continue;
        };
        if word != "rpc" {
            continue;
        }
        let name = c.word().unwrap_or_default();
        let (request, _) = argument(c);
        if c.is_word("returns") {
            c.next();
        }
        let (response, streams) = argument(c);
        let mut bindings = Vec::new();
        if c.eat('{') {
            options(c, &mut bindings);
        }
        out.rpcs.push(Rpc {
            service: service.clone(),
            name,
            scope: package.to_owned(),
            request,
            response,
            streams,
            bindings,
            file: file.to_owned(),
            line,
            comment: c.comment(line),
        });
    }
}

fn argument(c: &mut Cursor) -> (String, bool) {
    c.eat('(');
    let mut word = c.word().unwrap_or_default();
    let streams = word == "stream" && c.peek() != Some(&Tok::Mark(')'));
    if streams {
        word = c.word().unwrap_or_default();
    }
    c.eat(')');
    (word, streams)
}

/// The body of an rpc, up to its closing brace.
fn options(c: &mut Cursor, bindings: &mut Vec<Binding>) {
    while c.peek().is_some() && !c.eat('}') {
        if !c.is_word("option") {
            c.next();
            continue;
        }
        c.next();
        let mut http = false;
        while let Some(tok) = c.next() {
            match tok {
                Tok::Word(w) if w == "google.api.http" => http = true,
                Tok::Mark('{') if http => rule(c, bindings),
                Tok::Mark('{') => c.skip_block('{', '}'),
                Tok::Mark(';') => break,
                _ => {}
            }
        }
    }
}

/// One HttpRule after its opening brace.
fn rule(c: &mut Cursor, bindings: &mut Vec<Binding>) {
    let mut method = String::new();
    let mut path = String::new();
    let mut body = None;
    let mut more = Vec::new();
    while c.peek().is_some() && !c.eat('}') {
        let Some(key) = c.word() else {
            c.next();
            continue;
        };
        c.eat(':');
        match key.as_str() {
            "get" | "put" | "post" | "delete" | "patch" => {
                method = key.to_uppercase();
                if let Some(Tok::Text(text)) = c.next() {
                    path = text;
                }
            }
            "custom" => {
                if c.eat('{') {
                    while c.peek().is_some() && !c.eat('}') {
                        let inner = c.word();
                        c.eat(':');
                        match (inner.as_deref(), c.next()) {
                            (Some("kind"), Some(Tok::Text(text))) => method = text,
                            (Some("path"), Some(Tok::Text(text))) => path = text,
                            _ => {}
                        }
                    }
                }
            }
            "body" => {
                if let Some(Tok::Text(text)) = c.next() {
                    body = Some(text).filter(|b| !b.is_empty());
                }
            }
            "additional_bindings" => {
                let many = c.eat('[');
                while c.eat('{') {
                    c.inside(|c| {
                        rule(c, &mut more);
                        Some(())
                    });
                    c.eat(',');
                    if !many {
                        break;
                    }
                }
                if many {
                    c.eat(']');
                }
            }
            _ => {
                c.next();
            }
        }
    }
    if !path.is_empty() {
        let method = if method == "*" {
            "ANY".to_owned()
        } else {
            method
        };
        bindings.push(Binding { method, path, body });
    }
    bindings.append(&mut more);
}

/// `page_size` to `pageSize`, as the gateway writes names.
fn json_name(name: &str) -> String {
    let mut out = String::new();
    let mut upper = false;
    for c in name.chars() {
        if c == '_' {
            upper = true;
        } else if upper {
            out.extend(c.to_uppercase());
            upper = false;
        } else {
            out.push(c);
        }
    }
    out
}

fn scalar(ty: &str) -> Option<Value> {
    Some(match ty {
        "string" => json!({"type": "string"}),
        "bool" => json!({"type": "boolean"}),
        "bytes" => json!({"type": "string", "format": "byte"}),
        "double" => json!({"type": "number", "format": "double"}),
        "float" => json!({"type": "number", "format": "float"}),
        "int32" | "sint32" | "sfixed32" => json!({"type": "integer", "format": "int32"}),
        "uint32" | "fixed32" => json!({"type": "integer", "format": "int64", "minimum": 0}),
        // JSON numbers cannot hold these, so they travel as text.
        "int64" | "sint64" | "sfixed64" => json!({"type": "string", "format": "int64"}),
        "uint64" | "fixed64" => json!({"type": "string", "format": "uint64"}),
        _ => return None,
    })
}

fn well_known(ty: &str) -> Option<Value> {
    let name = ty
        .trim_start_matches('.')
        .strip_prefix("google.protobuf.")?;
    Some(match name {
        "Timestamp" => json!({"type": "string", "format": "date-time"}),
        "Duration" | "FieldMask" => json!({"type": "string"}),
        "Empty" => json!({"type": "object"}),
        "Struct" => json!({"type": "object", "additionalProperties": true}),
        "Value" => json!({}),
        "ListValue" => json!({"type": "array", "items": {}}),
        "Any" => json!({
            "type": "object",
            "properties": {"@type": {"type": "string"}},
            "additionalProperties": true,
        }),
        "StringValue" => json!({"type": "string", "nullable": true}),
        "BoolValue" => json!({"type": "boolean", "nullable": true}),
        "Int32Value" | "UInt32Value" => json!({"type": "integer", "nullable": true}),
        "Int64Value" | "UInt64Value" => {
            json!({"type": "string", "format": "int64", "nullable": true})
        }
        "DoubleValue" | "FloatValue" => json!({"type": "number", "nullable": true}),
        "BytesValue" => json!({"type": "string", "format": "byte", "nullable": true}),
        _ => return None,
    })
}

impl Protos {
    /// Full name of a type written in some scope: the innermost match wins.
    fn full_name(&self, scope: &str, ty: &str) -> Option<String> {
        let known = |n: &str| self.messages.contains_key(n) || self.enums.contains_key(n);
        if let Some(absolute) = ty.strip_prefix('.') {
            return known(absolute).then(|| absolute.to_owned());
        }
        let mut at = scope;
        loop {
            let full = within(at, ty);
            if known(&full) {
                return Some(full);
            }
            if at.is_empty() {
                return None;
            }
            at = at.rsplit_once('.').map_or("", |(up, _)| up);
        }
    }

    fn schema(&self, scope: &str, ty: &str, components: &mut Components) -> Value {
        if let Some(schema) = scalar(ty).or_else(|| well_known(ty)) {
            return schema;
        }
        let Some(full) = self.full_name(scope, ty) else {
            return unknown_schema();
        };
        if let Some(values) = self.enums.get(&full) {
            return if values.is_empty() {
                json!({"type": "string"})
            } else {
                json!({ "type": "string", "enum": values })
            };
        }
        let (owner, name) = full.rsplit_once('.').unwrap_or(("", &full));
        let (chosen, new) = components.claim(&format!("proto:{full}"), name, owner);
        if new {
            let schema = self.object(&full, &[], components);
            components.fill(&chosen, schema);
        }
        reference(&chosen)
    }

    fn field(&self, scope: &str, field: &Field, components: &mut Components) -> Value {
        let mut schema = match &field.map {
            Some(value) => {
                let value = self.schema(scope, value, components);
                json!({ "type": "object", "additionalProperties": value })
            }
            None => self.schema(scope, &field.ty, components),
        };
        if field.many {
            schema = json!({ "type": "array", "items": schema });
        }
        if let (Some(text), None) = (&field.comment, schema.get("$ref")) {
            schema["description"] = json!(text);
        }
        schema
    }

    fn object(&self, full: &str, skip: &[String], components: &mut Components) -> Value {
        let mut properties = Vec::new();
        let mut required = Vec::new();
        for field in self.messages.get(full).map_or(&[][..], |m| &m.fields) {
            if skip.contains(&field.name) {
                continue;
            }
            let name = json_name(&field.name);
            if field.required {
                required.push(name.clone());
            }
            properties.push((name, self.field(full, field, components)));
        }
        object_schema(properties, required)
    }

    /// Fields of a request that are not bound otherwise travel in the query.
    fn query(
        &self,
        full: &str,
        prefix: (&str, &str),
        skip: &[String],
        depth: u8,
        params: &mut Vec<Param>,
        components: &mut Components,
    ) {
        for field in self.messages.get(full).map_or(&[][..], |m| &m.fields) {
            let path = format!("{}{}", prefix.0, field.name);
            if skip.contains(&path) || field.map.is_some() {
                continue;
            }
            let name = format!("{}{}", prefix.1, json_name(&field.name));
            let simple = scalar(&field.ty).is_some() || well_known(&field.ty).is_some();
            let inner = self
                .full_name(full, &field.ty)
                .filter(|n| !simple && self.messages.contains_key(n));
            match inner {
                Some(inner) => {
                    // A list of messages cannot be written in a query.
                    if !field.many && depth < MAX_DEPTH {
                        self.query(
                            &inner,
                            (&format!("{path}."), &format!("{name}.")),
                            skip,
                            depth + 1,
                            params,
                            components,
                        );
                    }
                }
                None => {
                    let mut schema = self.schema(full, &field.ty, components);
                    if field.many {
                        schema = json!({ "type": "array", "items": schema });
                    }
                    params.push(Param {
                        place: Place::Query,
                        name,
                        schema,
                        required: field.required,
                        description: field.comment.clone(),
                    });
                }
            }
        }
    }
}

fn operation(
    protos: &Protos,
    rpc: &Rpc,
    binding: &Binding,
    path: String,
    components: &mut Components,
) -> Op {
    let in_path: Vec<String> = path
        .split('{')
        .skip(1)
        .filter_map(|p| p.split_once('}').map(|(n, _)| n.to_owned()))
        .collect();
    let request = protos.full_name(&rpc.scope, &rpc.request);
    let mut op = Op {
        method: binding.method.clone(),
        path,
        file: rpc.file.clone(),
        line: rpc.line,
        framework: "grpc-gateway".to_owned(),
        handler: rpc.name.clone(),
        tags: vec![rpc.service.clone()],
        description: rpc.comment.clone(),
        auth: Auth::Unknown,
        ..Op::default()
    };
    if let Some(full) = &request {
        for name in &in_path {
            // `{book.id}` names a field of a field.
            let mut owner = full.clone();
            let mut schema = None;
            for part in name.split('.') {
                let field = protos
                    .messages
                    .get(&owner)
                    .and_then(|m| m.fields.iter().find(|f| f.name == part));
                let Some(field) = field else { break };
                schema = Some(protos.schema(&owner, &field.ty, components));
                owner = protos.full_name(&owner, &field.ty).unwrap_or_default();
            }
            op.params.push(Param {
                place: Place::Path,
                name: name.clone(),
                schema: schema
                    .filter(|s| s.get("$ref").is_none())
                    .unwrap_or_else(|| json!({"type": "string"})),
                required: true,
                description: None,
            });
        }
        let mut skip = in_path.clone();
        let mut body = None;
        match binding.body.as_deref() {
            Some("*") => {
                body = Some(if in_path.is_empty() {
                    protos.schema(&rpc.scope, &rpc.request, components)
                } else {
                    protos.object(full, &in_path, components)
                });
            }
            Some(name) => {
                skip.push(name.to_owned());
                body = protos
                    .messages
                    .get(full)
                    .and_then(|m| m.fields.iter().find(|f| f.name == name))
                    .map(|f| protos.field(full, f, components));
            }
            None => {}
        }
        if binding.body.as_deref() != Some("*") {
            protos.query(full, ("", ""), &skip, 0, &mut op.params, components);
        }
        op.request = match (body, &binding.body) {
            (Some(schema), _) => Request::Bodies {
                bodies: vec![Body {
                    mime: "application/json".to_owned(),
                    schema,
                }],
                required: true,
            },
            (None, Some(_)) => Request::Unknown,
            (None, None) => Request::None,
        };
    } else if well_known(&rpc.request).is_none() {
        op.request = Request::Unknown;
    }
    let mut schema = protos.schema(&rpc.scope, &rpc.response, components);
    let unknown = crate::model::is_unknown_schema(&schema);
    if rpc.streams {
        schema = object_schema(vec![("result".to_owned(), schema)], Vec::new());
    }
    op.replies.push(Reply {
        status: Some(200),
        mime: Some("application/json".to_owned()),
        schema: Some(schema),
        unknown,
    });
    // Every error of the gateway has this form.
    op.replies.push(Reply {
        status: None,
        mime: Some("application/json".to_owned()),
        schema: Some(object_schema(
            vec![
                (
                    "code".to_owned(),
                    json!({"type": "integer", "format": "int32"}),
                ),
                ("message".to_owned(), json!({"type": "string"})),
                (
                    "details".to_owned(),
                    json!({"type": "array", "items": {"type": "object"}}),
                ),
            ],
            Vec::new(),
        )),
        unknown: false,
    });
    op
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOURCE: &str = r#"
syntax = "proto3";
package shelf.v1;
option go_package = "example.test/shelf";
enum Kind { KIND_UNSPECIFIED = 0; KIND_PAPER = 1; }
message Book {
  string id = 1;
  int64 page_count = 2; // How long it is
  Kind kind = 3;
  repeated Book sequels = 4;
}
message ListRequest { string shelf = 1; int32 page_size = 2; Kind kind = 3; }
message ListReply { repeated Book books = 1; }
message UpdateRequest { string shelf = 1; Book book = 2; bool dry_run = 3; }
service Shelves {
  // Lists the books of a shelf.
  rpc List(ListRequest) returns (ListReply) {
    option (google.api.http) = {
      get: "/v1/{shelf=shelves/*}/books"
      additional_bindings { get: "/v1/books" }
    };
  }
  rpc Update(UpdateRequest) returns (Book) {
    option (google.api.http) = { patch: "/v1/{shelf}/books/{book.id}:move" body: "book" };
  }
  rpc Internal(Book) returns (Book);
}
"#;

    #[test]
    fn rules_become_operations() {
        let mut protos = Protos::default();
        parse(SOURCE, "shelf.proto", &mut protos);
        assert_eq!(protos.rpcs.len(), 3);
        let list = &protos.rpcs[0];
        assert_eq!(list.bindings.len(), 2);
        assert!(protos.rpcs[2].bindings.is_empty());
        let mut components = Components::default();
        let path = template(&list.bindings[0].path);
        assert_eq!(path, "/v1/{shelf}/books");
        let op = operation(&protos, list, &list.bindings[0], path, &mut components);
        let names: Vec<(&str, &str)> = op
            .params
            .iter()
            .map(|p| (p.place.name(), p.name.as_str()))
            .collect();
        assert_eq!(
            names,
            [("path", "shelf"), ("query", "pageSize"), ("query", "kind")]
        );
        assert_eq!(
            components.schemas["Book"]["properties"]["pageCount"]["format"],
            "int64"
        );
        assert_eq!(
            template("/v1/books:move/{id=*}:undo"),
            "/v1/books::move/{id}::undo"
        );
        let update = &protos.rpcs[1];
        let binding = &update.bindings[0];
        let op = operation(
            &protos,
            update,
            binding,
            template(&binding.path),
            &mut components,
        );
        let names: Vec<&str> = op.params.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["shelf", "book.id", "dryRun"]);
        assert!(matches!(op.request, Request::Bodies { .. }));
    }
}
