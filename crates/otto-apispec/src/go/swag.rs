//! Swag comments (`@Summary`, `@Param`, `@Router`, ...). They complete what the
//! code shows and point at routes that are described but never registered.

use std::collections::BTreeSet;
use std::rc::Rc;

use serde_json::{json, Value};

use super::ctx::Style;
use super::eval::Interp;
use super::schema::{Form, Schemas};
use super::types::{basic, NamedTy, Ty};
use super::GoRepo;
use crate::ast::SrcFile;
use crate::langs::Found;
use crate::model::{
    is_unknown_schema, object_schema, Auth, Body, Op, Param, Place, Reply, Request, Scheme,
};
use crate::text::{path_shape, to_openapi_path};
use crate::NeedsLook;

/// What the comment of the whole service says.
#[derive(Default)]
pub(super) struct General {
    base: String,
    schemes: Vec<(String, Scheme)>,
}

struct SwagParam {
    name: String,
    place: String,
    ty: String,
    required: bool,
    description: String,
}

struct SwagReply {
    status: Option<i64>,
    /// `object`, `array` or a plain type; empty for a reply without a body.
    kind: String,
    ty: String,
}

#[derive(Default)]
pub(super) struct Comment {
    summary: Option<String>,
    description: Option<String>,
    id: Option<String>,
    tags: Vec<String>,
    deprecated: bool,
    accept: Option<String>,
    produce: Option<String>,
    params: Vec<SwagParam>,
    replies: Vec<SwagReply>,
    security: Vec<Vec<String>>,
    routes: Vec<(String, String)>,
}

fn files_with(repo: &GoRepo, words: &[&str]) -> Vec<Rc<SrcFile>> {
    let mut out = Vec::new();
    for dir in repo.own_dirs() {
        if !repo.dir_has(&dir, |t| words.iter().any(|w| t.contains(w))) {
            continue;
        }
        if let Some(pkg) = repo.pkg(&repo.dir_key(&dir)) {
            out.extend(
                pkg.files
                    .iter()
                    .filter(|f| words.iter().any(|w| f.src.contains(w)))
                    .map(Rc::clone),
            );
        }
    }
    out
}

/// The `@BasePath` and the login schemes of the service.
pub(super) fn general(repo: &GoRepo) -> General {
    let mut out = General::default();
    for file in files_with(
        repo,
        &["@BasePath", "@securityDefinitions", "@securitydefinitions"],
    ) {
        // Name, kind, place and header of the scheme being described.
        let mut open: Option<(String, String)> = None;
        let mut place = String::new();
        for line in file.src.lines() {
            let line = line.trim().trim_start_matches(['/', '*', ' ', '\t']);
            let (word, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
            let rest = rest.trim();
            let word = word.to_ascii_lowercase();
            if word == "@basepath" {
                out.base = rest.trim_end_matches('/').to_owned();
            } else if let Some(kind) = word.strip_prefix("@securitydefinitions.") {
                match kind {
                    "basic" => out.schemes.push((rest.to_owned(), Scheme::Basic)),
                    "bearerauth" => out.schemes.push((rest.to_owned(), Scheme::Bearer)),
                    "apikey" => open = Some((rest.to_owned(), kind.to_owned())),
                    _ => out.schemes.push((rest.to_owned(), Scheme::Bearer)),
                }
            } else if word == "@in" {
                place = rest.to_ascii_lowercase();
            } else if word == "@name" {
                if let Some((name, _)) = open.take() {
                    let scheme = match place.as_str() {
                        "query" => Scheme::Query(rest.to_owned()),
                        "cookie" => Scheme::Cookie(rest.to_owned()),
                        _ if rest.eq_ignore_ascii_case("authorization") => Scheme::Bearer,
                        _ => Scheme::Header(rest.to_owned()),
                    };
                    out.schemes.push((name, scheme));
                }
            }
        }
    }
    out
}

/// Words of a line, quoted parts and braces kept together.
fn words(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut word = String::new();
    let mut quoted = false;
    let mut depth = 0i32;
    for c in text.chars() {
        if c == '"' {
            quoted = !quoted;
            word.push(c);
            continue;
        }
        if !quoted {
            match c {
                '{' | '(' | '[' => depth += 1,
                '}' | ')' | ']' => depth -= 1,
                _ => {}
            }
        }
        if c.is_whitespace() && !quoted && depth <= 0 {
            if !word.is_empty() {
                out.push(std::mem::take(&mut word));
            }
        } else {
            word.push(c);
        }
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

fn mime(text: &str) -> String {
    match text.split(',').next().unwrap_or("").trim() {
        "json" => "application/json",
        "xml" => "text/xml",
        "plain" => "text/plain",
        "html" => "text/html",
        "mpfd" => "multipart/form-data",
        "x-www-form-urlencoded" => "application/x-www-form-urlencoded",
        "octet-stream" => "application/octet-stream",
        "json-api" => "application/vnd.api+json",
        "png" => "image/png",
        "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        other if other.contains('/') => other,
        _ => "application/json",
    }
    .to_owned()
}

/// Read a doc comment. `None` when it holds no annotations of this kind.
pub(super) fn parse(doc: &str) -> Option<Comment> {
    let mut out = Comment::default();
    let mut any = false;
    for line in doc.lines() {
        let line = line.trim();
        if !line.starts_with('@') {
            continue;
        }
        let (word, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        let rest = rest.trim();
        any = true;
        match word.to_ascii_lowercase().as_str() {
            "@summary" => out.summary = Some(rest.to_owned()),
            "@description" => {
                let text = out.description.get_or_insert_with(String::new);
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(rest);
            }
            "@id" => out.id = Some(rest.to_owned()),
            "@tags" => {
                out.tags = rest
                    .split(',')
                    .map(|t| t.trim().to_owned())
                    .filter(|t| !t.is_empty())
                    .collect();
            }
            "@deprecated" => out.deprecated = true,
            "@accept" => out.accept = Some(mime(rest)),
            "@produce" => out.produce = Some(mime(rest)),
            "@param" => {
                let parts = words(rest);
                if parts.len() >= 4 {
                    out.params.push(SwagParam {
                        name: parts[0].clone(),
                        place: parts[1].clone(),
                        ty: parts[2].clone(),
                        required: parts[3] == "true",
                        description: parts
                            .get(4)
                            .map(|d| d.trim_matches('"').to_owned())
                            .unwrap_or_default(),
                    });
                }
            }
            "@success" | "@failure" | "@response" => {
                let parts = words(rest);
                let Some(codes) = parts.first() else { continue };
                let kind = parts
                    .get(1)
                    .filter(|k| k.starts_with('{') && k.ends_with('}'))
                    .map(|k| k.trim_matches(['{', '}']).to_owned())
                    .unwrap_or_default();
                let ty = if kind.is_empty() {
                    String::new()
                } else {
                    parts.get(2).cloned().unwrap_or_default()
                };
                for code in codes.split(',') {
                    out.replies.push(SwagReply {
                        status: code.trim().parse().ok(),
                        kind: kind.clone(),
                        ty: ty.clone(),
                    });
                }
            }
            "@security" => {
                for alternative in rest.split("||") {
                    let set: Vec<String> = alternative
                        .split("&&")
                        .map(|s| s.split('[').next().unwrap_or("").trim().to_owned())
                        .filter(|s| !s.is_empty())
                        .collect();
                    if !set.is_empty() {
                        out.security.push(set);
                    }
                }
            }
            "@router" | "@deprecatedrouter" => {
                let parts = words(rest);
                if let (Some(path), Some(method)) = (parts.first(), parts.get(1)) {
                    let method = method.trim_matches(['[', ']']).to_ascii_uppercase();
                    out.routes.push((method, path.clone()));
                }
            }
            _ => {}
        }
    }
    any.then_some(out)
}

/// A type as a comment writes it, seen from the file of the comment.
fn resolve(repo: &GoRepo, file: &Rc<SrcFile>, text: &str) -> Option<Ty> {
    let text = text.trim();
    // Each bracket is one step deeper.
    if text.matches('[').count() > 60 {
        return None;
    }
    if let Some(inner) = text.strip_prefix("[]") {
        return Some(Ty::Slice(Rc::new(resolve(repo, file, inner)?)));
    }
    if let Some(rest) = text.strip_prefix("map[") {
        let (key, value) = rest.split_once(']')?;
        return Some(Ty::Map(
            Rc::new(resolve(repo, file, key)?),
            Rc::new(resolve(repo, file, value)?),
        ));
    }
    match text {
        "integer" => return basic("int"),
        "number" => return basic("float64"),
        "boolean" => return basic("bool"),
        "any" | "interface{}" | "object" => return Some(Ty::Any),
        _ => {}
    }
    if let Some(ty) = basic(text) {
        return Some(ty);
    }
    let (name, args) = match text.split_once('[') {
        Some((name, args)) => (name, args.strip_suffix(']')?),
        None => (text, ""),
    };
    let args = split_outside(args)
        .iter()
        .map(|a| resolve(repo, file, a))
        .collect::<Option<Vec<Ty>>>()?;
    let candidates: Vec<(String, String)> = match name.rsplit_once('.') {
        Some((qualifier, name)) => {
            let mut all: Vec<(String, String)> = repo
                .qualifier(file, qualifier)
                .map(|p| (p, name.to_owned()))
                .into_iter()
                .collect();
            // Comments may name a package the file does not import.
            for dir in repo.own_dirs() {
                if dir.rsplit('/').next() == Some(qualifier) {
                    all.push((repo.dir_key(&dir), name.to_owned()));
                }
            }
            all
        }
        None => vec![(file.pkg.clone(), name.to_owned())],
    };
    let (pkg, name) = candidates.into_iter().find(|(pkg, name)| {
        repo.pkg(pkg)
            .is_some_and(|p| p.types.contains_key(name.as_str()))
    })?;
    Some(Ty::Named(Rc::new(NamedTy { pkg, name, args })))
}

/// Split at commas that are not inside brackets.
fn split_outside(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut depth = 0;
    let mut start = 0;
    for (i, c) in text.char_indices() {
        match c {
            '[' | '{' => depth += 1,
            ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                out.push(&text[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if !text[start..].trim().is_empty() {
        out.push(&text[start..]);
    }
    out
}

impl Comment {
    /// Complete an operation the code registered.
    pub fn apply(
        &self,
        op: &mut Op,
        general: &General,
        file: &Rc<SrcFile>,
        interp: &mut Interp,
        schemas: &mut Schemas,
    ) {
        op.summary = op.summary.take().or_else(|| self.summary.clone());
        op.description = op.description.take().or_else(|| self.description.clone());
        op.operation_id = op.operation_id.take().or_else(|| self.id.clone());
        if op.tags.is_empty() {
            op.tags.clone_from(&self.tags);
        }
        op.deprecated |= self.deprecated;
        self.fill_request(op, file, interp, schemas);
        self.fill_replies(op, file, interp, schemas);
        if matches!(op.auth, Auth::Unknown) && !self.security.is_empty() {
            let known = |name: &String| {
                general
                    .schemes
                    .iter()
                    .find(|(n, _)| n == name)
                    .map(|(_, s)| s.clone())
            };
            let any_of: Option<Vec<Vec<Scheme>>> = self
                .security
                .iter()
                .map(|set| set.iter().map(known).collect())
                .collect();
            if let Some(any_of) = any_of {
                op.auth = Auth::Schemes {
                    any_of,
                    optional: false,
                };
            }
        }
    }

    fn schema(
        &self,
        text: &str,
        file: &Rc<SrcFile>,
        interp: &mut Interp,
        schemas: &mut Schemas,
    ) -> Option<Value> {
        if text.matches('{').count() > 60 {
            return None;
        }
        // `Envelope{data=Book,items=[]Book}` replaces fields of a type.
        if let Some((base, fields)) = text.split_once('{').filter(|(b, _)| *b != "interface") {
            let base = self.schema(base, file, interp, schemas)?;
            let mut properties = Vec::new();
            for field in split_outside(fields.strip_suffix('}')?) {
                let (name, ty) = field.split_once('=')?;
                properties.push((
                    name.trim().to_owned(),
                    self.schema(ty, file, interp, schemas)?,
                ));
            }
            return Some(json!({ "allOf": [base, object_schema(properties, Vec::new())] }));
        }
        let ty = resolve(interp.repo, file, text)?;
        let schema = schemas.of_type(interp, &ty, Form::json(Style::Plain));
        (!is_unknown_schema(&schema)).then_some(schema)
    }

    fn fill_request(
        &self,
        op: &mut Op,
        file: &Rc<SrcFile>,
        interp: &mut Interp,
        schemas: &mut Schemas,
    ) {
        let mut fields = Vec::new();
        let mut required = Vec::new();
        let mut has_file = false;
        for param in &self.params {
            let place = match param.place.to_ascii_lowercase().as_str() {
                "path" => Place::Path,
                "query" => Place::Query,
                "header" => Place::Header,
                "body" => {
                    if !matches!(op.request, Request::Bodies { .. }) {
                        if let Some(schema) = self.schema(&param.ty, file, interp, schemas) {
                            op.request = Request::Bodies {
                                bodies: vec![Body {
                                    mime: self
                                        .accept
                                        .clone()
                                        .unwrap_or_else(|| "application/json".to_owned()),
                                    schema,
                                }],
                                required: param.required,
                            };
                        }
                    }
                    continue;
                }
                "formdata" => {
                    let schema = if param.ty == "file" {
                        has_file = true;
                        json!({"type": "string", "format": "binary"})
                    } else {
                        self.schema(&param.ty, file, interp, schemas)
                            .unwrap_or_else(|| json!({"type": "string"}))
                    };
                    if param.required {
                        required.push(param.name.clone());
                    }
                    fields.push((param.name.clone(), schema));
                    continue;
                }
                _ => continue,
            };
            let schema = self.schema(&param.ty, file, interp, schemas);
            let description = Some(param.description.clone()).filter(|d| !d.is_empty());
            let known = op
                .params
                .iter_mut()
                .find(|p| p.place == place && p.name.eq_ignore_ascii_case(&param.name));
            match known {
                Some(known) => {
                    known.required |= param.required;
                    known.description = known.description.take().or(description);
                    if known.schema == json!({"type": "string"}) {
                        if let Some(schema) = schema {
                            known.schema = schema;
                        }
                    }
                }
                None => op.params.push(Param {
                    place,
                    name: param.name.clone(),
                    schema: schema.unwrap_or_else(|| json!({"type": "string"})),
                    required: param.required || place == Place::Path,
                    description,
                }),
            }
        }
        if !fields.is_empty() && !matches!(op.request, Request::Bodies { .. }) {
            let mime = if has_file {
                "multipart/form-data"
            } else {
                "application/x-www-form-urlencoded"
            };
            op.request = Request::Bodies {
                required: !required.is_empty(),
                bodies: vec![Body {
                    mime: mime.to_owned(),
                    schema: object_schema(fields, required),
                }],
            };
        }
    }

    fn fill_replies(
        &self,
        op: &mut Op,
        file: &Rc<SrcFile>,
        interp: &mut Interp,
        schemas: &mut Schemas,
    ) {
        for reply in &self.replies {
            let known = op
                .replies
                .iter()
                .any(|r| r.status == reply.status && !r.unknown);
            if known {
                continue;
            }
            let schema = match reply.kind.as_str() {
                "" => None,
                "array" => self
                    .schema(&reply.ty, file, interp, schemas)
                    .map(|s| json!({ "type": "array", "items": s })),
                "object" => self.schema(&reply.ty, file, interp, schemas),
                plain => self
                    .schema(plain, file, interp, schemas)
                    .or_else(|| self.schema(&reply.ty, file, interp, schemas)),
            };
            if schema.is_none() && !reply.kind.is_empty() {
                continue;
            }
            op.replies
                .retain(|r| !(r.unknown && (r.status == reply.status || r.status.is_none())));
            op.replies.push(Reply {
                status: reply.status,
                mime: schema.as_ref().map(|_| {
                    self.produce
                        .clone()
                        .unwrap_or_else(|| "application/json".to_owned())
                }),
                schema,
                unknown: false,
            });
        }
    }
}

/// Comments that describe a route nobody registers.
pub(super) fn unregistered(
    repo: &GoRepo,
    general: &General,
    documented: &BTreeSet<(usize, u32)>,
    found: &mut Found,
) {
    let shapes: BTreeSet<String> = found
        .ops
        .iter()
        .map(|o| path_shape(&to_openapi_path(&o.path).0))
        .collect();
    for dir in repo.own_dirs() {
        if !repo.dir_has(&dir, |t| t.contains("@Router") || t.contains("@router")) {
            continue;
        }
        let Some(pkg) = repo.pkg(&repo.dir_key(&dir)) else {
            continue;
        };
        let decls = pkg
            .funcs
            .values()
            .chain(pkg.methods.values().flat_map(|m| m.values()));
        for decl in decls {
            if documented.contains(&decl.nd.id()) {
                continue;
            }
            let Some(comment) = decl.nd.doc().as_deref().and_then(parse) else {
                continue;
            };
            for (method, path) in &comment.routes {
                // Beego reads such comments itself; those routes are known.
                let tail = path_shape(path);
                let whole = path_shape(&format!("{}{path}", general.base));
                if shapes.iter().any(|s| *s == whole || s.ends_with(&tail)) {
                    continue;
                }
                found.needs_look.push(NeedsLook {
                    file: decl.nd.f.rel.clone(),
                    line: decl.nd.line(),
                    text: format!("{method} {}{path}", general.base),
                    reason: "A comment describes this route, but no code that registers it was \
                             found."
                        .to_owned(),
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn annotations_are_read_line_by_line() {
        let comment = parse(
            "Create adds a book.\n@Summary Add a book\n@Tags books, shelves\n@Accept json\n\
             @Param id path int true \"Shelf\"\n@Param book body api.Book true \"The book\"\n\
             @Success 201 {object} api.Envelope{data=api.Book} \"made\"\n@Failure 400,404 {object} api.Problem\n\
             @Security Key && Tenant || Basic\n@Router /shelves/{id}/books [post]",
        )
        .expect("annotations");
        assert_eq!(comment.summary.as_deref(), Some("Add a book"));
        assert_eq!(comment.tags, ["books", "shelves"]);
        assert_eq!(comment.params.len(), 2);
        assert!(comment.params[0].required);
        assert_eq!(comment.replies.len(), 3);
        assert_eq!(comment.replies[0].ty, "api.Envelope{data=api.Book}");
        assert_eq!(comment.security, [vec!["Key", "Tenant"], vec!["Basic"]]);
        assert_eq!(
            comment.routes,
            [("POST".to_owned(), "/shelves/{id}/books".to_owned())]
        );
    }

    #[test]
    fn a_plain_comment_has_no_annotations() {
        assert!(parse("Create adds a book.").is_none());
    }
}
