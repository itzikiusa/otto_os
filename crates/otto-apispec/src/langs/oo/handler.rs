//! What a handler reads and answers, collected while it runs.

use std::collections::BTreeSet;

use serde_json::Value;

use super::eval::Val;
use super::ir::Type;
use super::status::status_of;
use crate::model::{
    any_of, is_unknown_schema, unknown_schema, Body, Param, Place, Reply, Request, Scheme,
};

pub(crate) const JSON: &str = "application/json";
pub(crate) const TEXT: &str = "text/plain";
pub(crate) const HTML: &str = "text/html";
pub(crate) const FORM: &str = "application/x-www-form-urlencoded";
pub(crate) const MULTIPART: &str = "multipart/form-data";
pub(crate) const BINARY: &str = "application/octet-stream";

/// One way through the handler: what was set on the response so far.
#[derive(Debug, Clone, Default, PartialEq)]
struct Flow {
    status: Option<i64>,
    /// The status is worked out at run time.
    dynamic: bool,
    mime: Option<String>,
    sent: bool,
}

struct Fork {
    start: Vec<Flow>,
    ends: Vec<Flow>,
    throws: usize,
    conditional: bool,
}

/// An error thrown on the way; what it answers is decided by the program's
/// exception handlers, which may be registered later.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Throw {
    pub ty: Type,
    pub status: Option<i64>,
}

#[derive(Default)]
pub(crate) struct Reading {
    pub params: Vec<Param>,
    pub bodies: Vec<Body>,
    body_required: bool,
    /// How many of the outer forks do not make what follows uncertain.
    sure: usize,
    pub body_unknown: bool,
    pub replies: Vec<Reply>,
    pub throws: Vec<Throw>,
    /// Credentials the code looks at, and words that tell their kind.
    pub keys: Vec<Scheme>,
    pub words: BTreeSet<String>,
    pub notes: Vec<String>,
    /// Names read as path parameters that are query parameters when the path
    /// does not have them.
    pub loose: BTreeSet<String>,
    flows: Vec<Flow>,
    forks: Vec<Fork>,
    rets: Vec<Vec<Flow>>,
}

impl Reading {
    pub fn new() -> Self {
        Self {
            flows: vec![Flow::default()],
            ..Self::default()
        }
    }

    // ---- control flow ----

    pub fn fork(&mut self, conditional: bool) {
        self.forks.push(Fork {
            start: self.flows.clone(),
            ends: Vec::new(),
            throws: self.throws.len(),
            conditional,
        });
    }

    pub fn tried(&mut self, caught: bool) {
        if let Some(fork) = self.forks.last().filter(|_| caught) {
            self.throws.truncate(fork.throws);
        }
    }

    pub fn branch(&mut self) {
        if let Some(fork) = self.forks.last_mut() {
            fork.ends.append(&mut self.flows);
            self.flows.clone_from(&fork.start);
        }
    }

    pub fn join(&mut self, covers_all: bool) {
        if let Some(mut fork) = self.forks.pop() {
            if !covers_all {
                fork.ends.append(&mut fork.start);
            }
            self.flows = distinct(fork.ends);
        }
    }

    pub fn enter(&mut self) {
        self.rets.push(Vec::new());
    }

    pub fn returned(&mut self) {
        let mut flows = std::mem::take(&mut self.flows);
        match self.rets.last_mut() {
            Some(rets) => rets.append(&mut flows),
            None => self.flows = flows,
        }
    }

    pub fn leave(&mut self) {
        if let Some(mut rets) = self.rets.pop() {
            rets.append(&mut self.flows);
            self.flows = distinct(rets);
        }
    }

    pub fn thrown(&mut self, throw: Throw) {
        if !self.throws.contains(&throw) {
            self.throws.push(throw);
        }
        self.flows.clear();
    }

    /// What follows is the rest of the request, whatever was tested before it:
    /// a test that fails ends the request. Gives the value to put back later.
    pub fn go_on(&mut self, sure: Option<usize>) -> usize {
        std::mem::replace(&mut self.sure, sure.unwrap_or(self.forks.len()))
    }

    /// Nothing after this runs.
    pub fn stop(&mut self) {
        self.flows.clear();
    }

    fn certain(&self) -> bool {
        !self.forks.iter().skip(self.sure).any(|f| f.conditional)
    }

    // ---- request ----

    pub fn param(&mut self, place: Place, name: &str, schema: Value, required: bool) {
        if name.is_empty() {
            return;
        }
        let same = |p: &&mut Param| {
            p.place == place
                && (p.name == name || (place == Place::Header && p.name.eq_ignore_ascii_case(name)))
        };
        if let Some(known) = self.params.iter_mut().find(same) {
            known.required |= required;
            let plain = known.schema == serde_json::json!({"type": "string"});
            if is_unknown_schema(&known.schema) || (plain && !is_unknown_schema(&schema)) {
                known.schema = schema;
            }
            return;
        }
        self.params.push(Param {
            place,
            name: name.to_owned(),
            schema,
            required: required || place == Place::Path,
            description: None,
        });
    }

    pub fn body(&mut self, mime: &str, schema: Value, required: bool) {
        self.body_required |= required && self.certain();
        if let Some(known) = self.bodies.iter_mut().find(|b| b.mime == mime) {
            known.schema = any_of(vec![known.schema.clone(), schema]);
            return;
        }
        self.bodies.push(Body {
            mime: mime.to_owned(),
            schema,
        });
    }

    /// The body is a form with files; gives its place among the bodies.
    pub fn form(&mut self) -> usize {
        let at = self.form_at();
        MULTIPART.clone_into(&mut self.bodies[at].mime);
        at
    }

    fn form_at(&mut self) -> usize {
        let at = self
            .bodies
            .iter()
            .position(|b| b.mime == FORM || b.mime == MULTIPART);
        at.unwrap_or_else(|| {
            self.bodies.push(Body {
                mime: FORM.to_owned(),
                schema: serde_json::json!({"type": "object", "properties": {}}),
            });
            self.bodies.len() - 1
        })
    }

    /// The request is turned down without a body.
    pub fn need_body(&mut self) {
        self.body_required = true;
    }

    /// One field of a form, added to what is known of the form.
    pub fn form_field(&mut self, name: &str, schema: Value, required: bool) {
        let file = schema.to_string().contains("\"binary\"");
        let at = self.form_at();
        self.body_required |= required;
        let body = &mut self.bodies[at];
        if file {
            body.mime = MULTIPART.to_owned();
        }
        if !body.schema.get("properties").is_some_and(Value::is_object) {
            return;
        }
        body.schema["properties"][name] = schema;
        if required {
            let mut list = body.schema["required"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            if !list.iter().any(|v| v == name) {
                list.push(serde_json::json!(name));
            }
            body.schema["required"] = Value::Array(list);
        }
    }

    /// One property the code takes out of a JSON body it does not give a type.
    pub fn json_field(&mut self, name: &str, schema: Value) {
        if !self.bodies.iter().any(|b| b.mime == JSON) {
            self.bodies.push(Body {
                mime: JSON.to_owned(),
                schema: serde_json::json!({"type": "object", "properties": {}}),
            });
            self.body_required = true;
        }
        if let Some(body) = self.bodies.iter_mut().find(|b| b.mime == JSON) {
            if body.schema.get("properties").is_some_and(Value::is_object) {
                body.schema["properties"][name] = schema;
            }
        }
    }

    /// The same for a property whose type is not known yet.
    pub fn json_field_seen(&mut self, name: &str) {
        let at = format!("/properties/{name}");
        let known = |b: &Body| b.mime == JSON && b.schema.pointer(&at).is_some();
        if !self.bodies.iter().any(known) {
            self.json_field(name, unknown_schema());
        }
    }

    pub fn request(&self) -> Request {
        if !self.bodies.is_empty() {
            return Request::Bodies {
                bodies: self.bodies.clone(),
                required: self.body_required,
            };
        }
        if self.body_unknown {
            Request::Unknown
        } else {
            Request::None
        }
    }

    // ---- response ----

    /// Set the status for what is sent later; `None` when it is not known.
    pub fn status(&mut self, status: Option<i64>) {
        for flow in &mut self.flows {
            flow.status = status;
            flow.dynamic = status.is_none();
        }
    }

    /// The status a value stands for; `if (x) 400 else 201` gives two ways on.
    pub fn status_from(&mut self, val: Option<&Val>) {
        let given = val.map(Val::each).unwrap_or_default();
        let known: BTreeSet<i64> = given.iter().filter_map(status_of).collect();
        if known.len() < 2 {
            return self.status(val.and_then(status_of));
        }
        for flow in std::mem::take(&mut self.flows) {
            for status in &known {
                let way = Flow {
                    status: Some(*status),
                    dynamic: false,
                    ..flow.clone()
                };
                if !self.flows.contains(&way) {
                    self.flows.push(way);
                }
            }
        }
    }

    pub fn mime(&mut self, mime: &str) {
        for flow in &mut self.flows {
            flow.mime = Some(plain_mime(mime));
        }
    }

    /// The ways that have not sent their reply yet, or all when none is left.
    fn open_flows(&mut self) -> impl Iterator<Item = &mut Flow> {
        let all = self.all_sent();
        self.flows.iter_mut().filter(move |f| all || !f.sent)
    }

    /// Send a body with the status set before, or `default`.
    pub fn send(&mut self, default: i64, mime: &str, schema: Value) {
        let mut out = Vec::new();
        for flow in self.open_flows() {
            flow.sent = true;
            out.push((
                if flow.dynamic {
                    None
                } else {
                    Some(flow.status.unwrap_or(default))
                },
                flow.mime.clone().unwrap_or_else(|| mime.to_owned()),
            ));
        }
        for (status, mime) in out {
            self.reply(status, Some(&mime), Some(schema.clone()));
        }
    }

    /// End the response without a body.
    pub fn send_nothing(&mut self, default: i64) {
        let mut out = Vec::new();
        for flow in self.open_flows() {
            flow.sent = true;
            out.push(if flow.dynamic {
                None
            } else {
                Some(flow.status.unwrap_or(default))
            });
        }
        for status in out {
            self.reply(status, None, None);
        }
    }

    /// Note a reply with its own status.
    pub fn reply(&mut self, status: Option<i64>, mime: Option<&str>, schema: Option<Value>) {
        let unknown = schema.as_ref().is_some_and(is_unknown_schema);
        add_reply(
            &mut self.replies,
            Reply {
                status,
                mime: schema.as_ref().and(mime).map(plain_mime),
                schema: schema.filter(|_| !unknown),
                unknown,
            },
        );
    }

    /// A reply made with the whole response, so nothing more is sent.
    pub fn answer(&mut self, reply: Reply) {
        for flow in &mut self.flows {
            flow.sent = true;
        }
        add_reply(&mut self.replies, reply);
    }

    /// The handler ended. Ways without a reply answer with the status set
    /// before, or with `default` when the framework has one.
    pub fn finish(&mut self, default: Option<i64>) {
        for flow in std::mem::take(&mut self.flows) {
            if flow.sent {
                continue;
            }
            if flow.dynamic {
                self.reply(None, None, None);
            } else if let Some(status) = flow.status.or(default) {
                self.reply(Some(status), None, None);
            }
        }
    }

    /// The status every way so far set for what is still to be sent.
    pub fn set_status(&self) -> Option<i64> {
        let first = self.flows.first().filter(|f| !f.sent)?.status?;
        let same = |f: &Flow| f.status == Some(first) && !f.sent;
        self.flows.iter().all(same).then_some(first)
    }

    /// Whether every way so far has sent its reply.
    pub fn all_sent(&self) -> bool {
        self.flows.iter().all(|f| f.sent)
    }

    // ---- login ----

    /// How this code asks for a login: it looks at a credential and turns the
    /// request away. The first value is whether it turns anyone away.
    pub fn login(&self) -> (bool, Vec<Scheme>) {
        let rejects = self
            .replies
            .iter()
            .filter_map(|r| r.status)
            .chain(self.throws.iter().filter_map(|t| t.status))
            .any(|s| s == 401 || s == 403);
        let mut out = Vec::new();
        for key in &self.keys {
            let scheme = match key {
                Scheme::Header(name) if name.eq_ignore_ascii_case("authorization") => {
                    if self.words.contains("basic") && !self.words.contains("bearer") {
                        Scheme::Basic
                    } else if self.words.contains("bearer") {
                        Scheme::Bearer
                    } else {
                        key.clone()
                    }
                }
                other => other.clone(),
            };
            if !out.contains(&scheme) {
                out.push(scheme);
            }
        }
        (rejects, out)
    }

    /// The same request and replies for another route.
    pub fn copy(&self) -> Self {
        Self {
            params: self.params.clone(),
            bodies: self.bodies.clone(),
            body_required: self.body_required,
            body_unknown: self.body_unknown,
            replies: self.replies.clone(),
            throws: self.throws.clone(),
            keys: self.keys.clone(),
            words: self.words.clone(),
            notes: self.notes.clone(),
            loose: self.loose.clone(),
            ..Self::default()
        }
    }

    /// Add the bodies another part of the same request may read.
    pub fn add_bodies(&mut self, other: &Reading) {
        for body in &other.bodies {
            let same = |b: &Body| b.mime == body.mime && b.schema == body.schema;
            if !self.bodies.iter().any(same) {
                self.bodies.push(body.clone());
            }
        }
        self.body_required |= other.body_required;
        self.body_unknown |= other.body_unknown;
    }

    /// Take over the request body another part of the same request reads.
    pub fn take_request(&mut self, other: &Reading) {
        if self.bodies.is_empty() {
            self.bodies.clone_from(&other.bodies);
            self.body_required = other.body_required;
        }
        self.body_unknown |= other.body_unknown;
    }

    /// Take over what another part of the same request does.
    pub fn absorb(&mut self, other: &Reading) {
        for p in &other.params {
            self.param(p.place, &p.name, p.schema.clone(), p.required);
        }
        self.loose.extend(other.loose.iter().cloned());
        for r in &other.replies {
            add_reply(&mut self.replies, r.clone());
        }
        for t in &other.throws {
            if !self.throws.contains(t) {
                self.throws.push(t.clone());
            }
        }
    }
}

/// Add a reply to a list, joined with one of the same status and type.
pub(crate) fn add_reply(list: &mut Vec<Reply>, mut reply: Reply) {
    // An answer that is there is not null, whatever its type allows.
    if let Some(one) = reply.schema.as_mut().and_then(|s| s.get_mut("allOf")) {
        reply.schema = one.get_mut(0).map(Value::take);
    }
    let same = list.iter_mut().find(|r| {
        r.status == reply.status
            && (r.mime == reply.mime || r.mime.is_none() || reply.mime.is_none())
    });
    let Some(known) = same else {
        list.push(reply);
        return;
    };
    if known.mime.is_none() {
        known.mime = reply.mime;
    }
    known.schema = match (known.schema.take(), reply.schema) {
        (Some(a), Some(b)) => Some(any_of(vec![a, b])),
        (a, b) => a.or(b),
    };
    known.unknown = (known.unknown || reply.unknown) && known.schema.is_none();
}

/// A reply whose body the code does not tell.
pub(crate) fn untold(status: Option<i64>) -> Reply {
    Reply {
        status,
        mime: None,
        schema: None,
        unknown: true,
    }
}

pub(crate) fn empty(status: i64) -> Reply {
    Reply {
        status: Some(status),
        mime: None,
        schema: None,
        unknown: false,
    }
}

pub(crate) fn with_body(status: Option<i64>, mime: &str, schema: Value) -> Reply {
    if is_unknown_schema(&schema) {
        return Reply {
            mime: Some(mime.to_owned()),
            ..untold(status)
        };
    }
    Reply {
        status,
        mime: Some(mime.to_owned()),
        schema: Some(schema),
        unknown: false,
    }
}

/// A media type without its parameters.
pub(crate) fn plain_mime(mime: &str) -> String {
    mime.split(';').next().unwrap_or(mime).trim().to_lowercase()
}

/// A media type by the name of a library's constant, such as `APPLICATION_JSON`.
pub(crate) fn mime_named(word: &str) -> Option<String> {
    if word.contains('/') {
        return Some(plain_mime(word));
    }
    let plain = word
        .trim_end_matches("_VALUE")
        .trim_end_matches("_UTF8")
        .replace('_', "")
        .to_lowercase();
    Some(
        match plain.as_str() {
            "applicationjson" | "json" | "contenttypeapplicationjson" => JSON,
            "textplain" | "text" | "plain" | "plaintext" => TEXT,
            "texthtml" | "html" => HTML,
            "textxml" => "text/xml",
            "applicationxml" | "xml" => "application/xml",
            "applicationformurlencoded"
            | "formurlencoded"
            | "applicationform"
            | "form"
            | "applicationwwwformurlencoded" => FORM,
            "multipartformdata" | "multipart" => MULTIPART,
            "applicationoctetstream" | "octetstream" | "binary" => BINARY,
            "applicationpdf" | "pdf" => "application/pdf",
            "imagepng" | "png" => "image/png",
            "imagejpeg" | "jpeg" => "image/jpeg",
            "imagegif" | "gif" => "image/gif",
            "imagesvg" | "svg" => "image/svg+xml",
            "texteventstream" | "serversentevents" | "eventstream" => "text/event-stream",
            "applicationndjson" | "ndjson" | "applicationxndjson" => "application/x-ndjson",
            "applicationjsonstream" | "applicationstreamjson" => "application/x-json-stream",
            "applicationproblemjson" | "problemjson" => "application/problem+json",
            "textcsv" | "csv" => "text/csv",
            "applicationhaljson" | "haljson" => "application/hal+json",
            "applicationgraphql" => "application/graphql",
            "applicationyaml" | "yaml" => "application/yaml",
            _ => return None,
        }
        .to_owned(),
    )
}

fn distinct(flows: Vec<Flow>) -> Vec<Flow> {
    let mut out: Vec<Flow> = Vec::new();
    for flow in flows {
        if !out.contains(&flow) {
            out.push(flow);
        }
    }
    out.truncate(24);
    out
}

/// The schema of a body that is there but not known.
pub(crate) fn unknown() -> Value {
    unknown_schema()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn statuses(r: &Reading) -> Vec<Option<i64>> {
        r.replies.iter().map(|r| r.status).collect()
    }

    #[test]
    fn a_status_set_in_one_branch_stays_there() {
        let mut r = Reading::new();
        // if (missing) { status(404); return } json(x)
        r.enter();
        r.fork(true);
        r.status(Some(404));
        r.returned();
        r.branch();
        r.branch();
        r.join(true);
        r.send(200, JSON, json!({"type": "string"}));
        r.leave();
        r.finish(Some(200));
        assert_eq!(statuses(&r), [Some(200), Some(404)]);
        assert!(r.replies[1].schema.is_none());
    }

    #[test]
    fn a_caught_error_is_not_answered() {
        let mut r = Reading::new();
        r.fork(false);
        r.thrown(Throw {
            ty: Type::plain("NotFoundException"),
            status: Some(404),
        });
        r.tried(true);
        r.branch();
        r.send(500, TEXT, json!({"type": "string"}));
        r.branch();
        r.join(true);
        r.finish(None);
        assert!(r.throws.is_empty());
        assert_eq!(statuses(&r), [Some(500)]);
    }

    #[test]
    fn a_guard_tells_the_kind_of_login() {
        let mut r = Reading::new();
        r.keys.push(Scheme::Header("Authorization".to_owned()));
        r.words.insert("bearer".to_owned());
        r.reply(Some(401), None, None);
        assert_eq!(r.login(), (true, vec![Scheme::Bearer]));
    }

    #[test]
    fn media_types_have_many_names() {
        assert_eq!(mime_named("APPLICATION_JSON_VALUE").as_deref(), Some(JSON));
        assert_eq!(
            mime_named("text/html; charset=utf-8").as_deref(),
            Some(HTML)
        );
        assert_eq!(mime_named("Whatever"), None);
    }
}
