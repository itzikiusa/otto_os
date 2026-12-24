//! What following a handler showed about its request and its replies.

use serde_json::{json, Value};

use super::value::{Slot, Val};
use crate::model::{
    any_of, is_unknown_schema, object_schema, unknown_schema, Auth, Body, Param, Place, Reply,
    Request, Scheme,
};

/// One value the handler reads.
#[derive(Clone)]
pub(crate) struct Read {
    pub slot: Slot,
    pub name: String,
    pub schema: Value,
    pub required: bool,
    pub description: Option<String>,
}

#[derive(Default, Clone)]
pub(crate) struct Record {
    pub reads: Vec<Read>,
    /// Schemas for the whole body, by media type.
    pub bodies: Vec<Body>,
    /// The body was used as a whole without a type.
    pub body_whole: bool,
    /// The handler has the body in its hands; what it does with it may not show.
    pub body_seen: bool,
    pub body_optional: bool,
    /// Headers and cookies without which the caller gets a 401.
    pub guards: Vec<Scheme>,
    /// Its bytes are read, whatever they hold.
    pub body_raw: bool,
    pub form_whole: bool,
    /// The form comes part by part, whatever is in the parts.
    pub parts: bool,
    pub replies: Vec<Reply>,
    /// Status set for the next reply.
    pub status: Option<i64>,
    /// The next reply's status is chosen at run time.
    pub status_open: bool,
    pub mime: Option<String>,
    /// Logins the code looks at.
    pub schemes: Vec<Scheme>,
    /// The code turns a caller away with 401 or 403.
    pub denies: bool,
    /// The session or the logged-in user is looked at.
    pub session: bool,
    /// The request was given to code that could not be followed.
    pub lost: bool,
    /// Methods the code compares the request's method with.
    pub methods: Vec<String>,
    /// The code puts a user on the request.
    pub user_set: bool,
    /// The declared type of the answer.
    pub expected: Option<Value>,
    /// The reply whose status or body may still be set.
    pub open: Option<usize>,
    /// The code always ends with an error.
    pub ended: bool,
    pub remarks: Vec<String>,
    /// A login is asked for that could not be told.
    pub login_unknown: bool,
}

/// What is known of a call that a handler makes: the same call in the next
/// handler does not have to be followed again.
pub(crate) enum Known {
    Once,
    /// It does more than answer, so it is followed each time.
    Never,
    Same(Val, Box<Record>),
}

/// What the reader keeps for the handler being followed, to see whether a call
/// changed any of it.
pub(crate) fn locals(
    shared: &std::collections::BTreeMap<String, Val>,
    start: &str,
) -> Vec<(String, String)> {
    shared
        .range(start.to_owned()..)
        .take_while(|(name, _)| name.starts_with(start))
        .map(|(name, val)| {
            let mut text = String::new();
            if !val.mark(&mut text, &mut 40) {
                text = format!("at {}", val.address());
            }
            (name.clone(), text)
        })
        .collect()
}

impl Record {
    /// Nothing in it depends on what comes before or after the code.
    pub fn stands_alone(&self) -> bool {
        self.status.is_none()
            && !self.status_open
            && self.mime.is_none()
            && self.open.is_none()
            && self.methods.is_empty()
            && !self.ended
            && !self.lost
            && !self.body_optional
            && self.expected.is_none()
    }

    /// The code showed nothing at all.
    pub fn is_empty(&self) -> bool {
        self.stands_alone()
            && self.reads.is_empty()
            && self.bodies.is_empty()
            && self.replies.is_empty()
            && self.guards.is_empty()
            && self.schemes.is_empty()
            && self.remarks.is_empty()
            && !(self.body_whole || self.body_seen || self.body_raw || self.form_whole)
            && !(self.parts || self.denies || self.session || self.user_set || self.login_unknown)
    }

    /// Take over what the next piece of the same code showed.
    pub fn go_on(&mut self, other: Record) {
        let before = self.replies.len();
        if other.status.is_some() || other.status_open {
            self.status = other.status;
            self.status_open = other.status_open;
        }
        self.mime = other.mime.clone().or(self.mime.take());
        if let Some(open) = other.open {
            self.open = Some(before + open);
        }
        for method in &other.methods {
            if !self.methods.contains(method) {
                self.methods.push(method.clone());
            }
        }
        self.ended |= other.ended;
        self.body_optional |= other.body_optional;
        self.absorb(other);
    }

    pub fn read(&mut self, slot: Slot, name: &str, schema: Value, required: bool) {
        if let Some(known) = self
            .reads
            .iter_mut()
            .find(|r| r.slot == slot && same_name(slot, &r.name, name))
        {
            let open = is_unknown_schema(&known.schema) || is_plain_string(&known.schema);
            if open && !is_unknown_schema(&schema) {
                known.schema = schema;
            }
            known.required |= required;
            return;
        }
        self.reads.push(Read {
            slot,
            name: name.to_owned(),
            schema,
            required,
            description: None,
        });
    }

    pub fn describe(&mut self, slot: Slot, name: &str, text: Option<String>) {
        if let Some(known) = self
            .reads
            .iter_mut()
            .find(|r| r.slot == slot && same_name(slot, &r.name, name))
        {
            known.description = text;
        }
    }

    /// A value read before turned out to have this type.
    pub fn refine(&mut self, slot: Slot, name: &str, schema: Value) {
        if let Some(known) = self
            .reads
            .iter_mut()
            .find(|r| r.slot == slot && same_name(slot, &r.name, name))
        {
            known.schema = schema;
        }
    }

    pub fn body(&mut self, mime: &str, schema: Value) {
        if let Some(known) = self.bodies.iter_mut().find(|b| b.mime == mime) {
            if is_unknown_schema(&known.schema) {
                known.schema = schema;
            }
            return;
        }
        self.bodies.push(Body {
            mime: mime.to_owned(),
            schema,
        });
    }

    pub fn reply(&mut self, status: Option<i64>, mime: Option<String>, schema: Option<Value>) {
        // Whatever it says, it is text.
        let text = mime.as_ref().is_some_and(|m| m.starts_with("text/"));
        let schema = schema.map(|s| {
            if text && is_unknown_schema(&s) {
                string_schema()
            } else {
                s
            }
        });
        let unknown = schema.as_ref().is_some_and(is_unknown_schema);
        if matches!(status, Some(401 | 403)) {
            self.denies = true;
        }
        self.replies.push(Reply {
            status,
            mime,
            schema,
            unknown,
        });
    }

    /// Set the status or the body of a reply that is put together in steps.
    pub fn amend(&mut self, status: Option<i64>, body: Option<(Option<String>, Option<Value>)>) {
        let at = match self.open {
            Some(at) if at < self.replies.len() => at,
            _ => {
                self.reply(None, None, None);
                self.open = Some(self.replies.len() - 1);
                self.replies.len() - 1
            }
        };
        if matches!(status, Some(401 | 403)) {
            self.denies = true;
        }
        let reply = &mut self.replies[at];
        if status.is_some() {
            reply.status = status;
        }
        if let Some((mime, schema)) = body {
            reply.unknown = schema.as_ref().is_some_and(is_unknown_schema);
            reply.mime = mime;
            reply.schema = schema;
        }
    }

    pub fn remark(&mut self, text: &str) {
        if !self.remarks.iter().any(|r| r == text) {
            self.remarks.push(text.to_owned());
        }
    }

    pub fn scheme(&mut self, scheme: Scheme) {
        if !self.schemes.contains(&scheme) {
            self.schemes.push(scheme);
        }
    }

    /// Path, query, header and cookie parameters.
    pub fn params(&self) -> Vec<Param> {
        self.reads
            .iter()
            .filter_map(|r| {
                let place = match r.slot {
                    Slot::Query => Place::Query,
                    Slot::Path => Place::Path,
                    Slot::Header => Place::Header,
                    Slot::Cookie => Place::Cookie,
                    Slot::Body | Slot::Form => return None,
                };
                Some(Param {
                    place,
                    name: r.name.clone(),
                    schema: r.schema.clone(),
                    required: r.required || place == Place::Path,
                    description: r.description.clone(),
                })
            })
            .collect()
    }

    /// The request body, as far as it could be seen.
    pub fn request(&self) -> Request {
        let mut bodies = self.bodies.clone();
        for (slot, mime, whole) in [
            (Slot::Body, "application/json", self.body_whole),
            (
                Slot::Form,
                "application/x-www-form-urlencoded",
                self.form_whole,
            ),
        ] {
            let mut fields = Vec::new();
            let mut required = Vec::new();
            let mut files = false;
            for r in self.reads.iter().filter(|r| r.slot == slot) {
                files |= r.schema.get("format") == Some(&json!("binary"));
                fields.push((r.name.clone(), r.schema.clone()));
                if r.required {
                    required.push(r.name.clone());
                }
            }
            if fields.is_empty() {
                if whole && bodies.is_empty() {
                    return Request::Unknown;
                }
                continue;
            }
            let mime = if files || self.parts && slot == Slot::Form {
                "multipart/form-data"
            } else {
                mime
            };
            // A declared type for the whole body says more than single reads.
            if bodies
                .iter()
                .any(|b| b.mime == mime && !is_unknown_schema(&b.schema))
            {
                continue;
            }
            bodies.retain(|b| b.mime != mime);
            let mut schema = object_schema(fields, required);
            if let (true, Some(map)) = (whole, schema.as_object_mut()) {
                // Other fields are taken too, without a name for them here.
                map.insert("additionalProperties".to_owned(), json!(true));
            }
            bodies.push(Body {
                mime: mime.to_owned(),
                schema,
            });
        }
        if bodies.is_empty() {
            return if self.lost {
                Request::Unknown
            } else {
                Request::None
            };
        }
        if bodies.iter().all(|b| is_unknown_schema(&b.schema)) && bodies.len() == 1 {
            let only = &bodies[0];
            if only.mime == "application/json" {
                return Request::Unknown;
            }
        }
        Request::Bodies {
            bodies,
            required: !self.body_optional,
        }
    }

    /// Take over what other code on the same request showed.
    pub fn absorb(&mut self, other: Record) {
        for r in other.reads {
            self.read(r.slot, &r.name, r.schema, r.required);
            if r.description.is_some() {
                self.describe(r.slot, &r.name, r.description);
            }
        }
        for b in other.bodies {
            self.body(&b.mime, b.schema);
        }
        self.body_whole |= other.body_whole;
        self.body_seen |= other.body_seen;
        self.body_raw |= other.body_raw;
        for guard in other.guards {
            if !self.guards.contains(&guard) {
                self.guards.push(guard);
            }
        }
        self.form_whole |= other.form_whole;
        self.parts |= other.parts;
        self.replies.extend(other.replies);
        for s in other.schemes {
            self.scheme(s);
        }
        self.denies |= other.denies;
        self.session |= other.session;
        self.lost |= other.lost;
        self.user_set |= other.user_set;
        self.login_unknown |= other.login_unknown;
        self.expected = self.expected.take().or(other.expected);
        for r in other.remarks {
            self.remark(&r);
        }
    }
}

fn same_name(slot: Slot, a: &str, b: &str) -> bool {
    if slot == Slot::Header {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

fn is_plain_string(schema: &Value) -> bool {
    schema == &json!({"type": "string"})
}

/// One reply per status and media type, in ascending order; bodies of the same
/// kind are alternatives.
pub(crate) fn merge_replies(replies: Vec<Reply>) -> Vec<Reply> {
    let mut out: Vec<Reply> = Vec::new();
    for reply in replies {
        let Some(known) = out.iter_mut().find(|r| {
            r.status == reply.status
                && (r.mime == reply.mime || r.mime.is_none() || reply.mime.is_none())
        }) else {
            out.push(reply);
            continue;
        };
        match (known.schema.take(), reply.schema) {
            (Some(a), Some(b)) => {
                let schema = any_of(vec![a, b]);
                known.unknown = is_unknown_schema(&schema);
                known.schema = Some(schema);
                known.mime = known.mime.take().or(reply.mime);
            }
            (None, Some(b)) => {
                known.unknown = is_unknown_schema(&b);
                known.schema = Some(b);
                known.mime = reply.mime;
            }
            (a, None) => known.schema = a,
        }
    }
    out.sort_by_key(|r| r.status.unwrap_or(i64::MAX));
    out
}

/// Combine logins that all have to pass.
pub(crate) fn both(a: Auth, b: Auth) -> Auth {
    match (a, b) {
        (Auth::Unknown, _) | (_, Auth::Unknown) => Auth::Unknown,
        (Auth::None, other) | (other, Auth::None) => other,
        (
            Auth::Schemes {
                any_of: left,
                optional: lo,
            },
            Auth::Schemes {
                any_of: right,
                optional: ro,
            },
        ) => {
            if lo != ro {
                // The one that is really needed counts.
                let any_of = if lo { right } else { left };
                return Auth::Schemes {
                    any_of,
                    optional: false,
                };
            }
            let mut any_of: Vec<Vec<Scheme>> = Vec::new();
            for l in &left {
                for r in &right {
                    let mut set = l.clone();
                    for scheme in r {
                        if !set.contains(scheme) {
                            set.push(scheme.clone());
                        }
                    }
                    set.sort();
                    if !any_of.contains(&set) {
                        any_of.push(set);
                    }
                }
            }
            // One header carries one login: these two are never sent together.
            any_of = any_of
                .into_iter()
                .flat_map(|set| {
                    if !set.contains(&Scheme::Basic) || !set.contains(&Scheme::Bearer) {
                        return vec![set];
                    }
                    [Scheme::Basic, Scheme::Bearer]
                        .iter()
                        .map(|gone| set.iter().filter(|s| *s != gone).cloned().collect())
                        .collect()
                })
                .collect();
            // A set that another one already contains asks for nothing more.
            let all = any_of.clone();
            any_of.retain(|s| {
                !all.iter()
                    .any(|o| o != s && o.len() < s.len() && o.iter().all(|x| s.contains(x)))
            });
            Auth::Schemes {
                any_of,
                optional: lo,
            }
        }
    }
}

/// The schema of a plain value.
pub(crate) fn scalar_schema(val: &Val) -> Option<Value> {
    Some(match val {
        Val::Bool(_) => json!({"type": "boolean"}),
        Val::Int(_) => json!({"type": "integer"}),
        Val::Num(_) => json!({"type": "number"}),
        Val::Str(_) => json!({"type": "string"}),
        Val::Null | Val::Nothing => json!({"nullable": true}),
        _ => return None,
    })
}

pub(crate) fn string_schema() -> Value {
    json!({"type": "string"})
}

/// A schema that also takes null. A lone reference cannot carry it in 3.0.
pub(crate) fn nullable(schema: Value) -> Value {
    if is_unknown_schema(&schema) {
        return schema;
    }
    if schema.get("$ref").is_some() {
        return json!({"allOf": [schema], "nullable": true});
    }
    let mut schema = schema;
    if let Some(map) = schema.as_object_mut() {
        map.insert("nullable".to_owned(), json!(true));
    }
    schema
}

/// Alternatives, with null folded into the others.
pub(crate) fn union(schemas: Vec<Value>) -> Value {
    let null = json!({"nullable": true});
    let had = schemas.contains(&null);
    let rest: Vec<Value> = schemas.into_iter().filter(|s| s != &null).collect();
    if rest.is_empty() {
        return if had { null } else { unknown_schema() };
    }
    // Several fixed strings are one enumeration.
    let mut literals = Vec::new();
    for s in &rest {
        match (s.get("type"), s.get("enum").and_then(Value::as_array)) {
            (Some(kind), Some(items)) if s.as_object().is_some_and(|o| o.len() == 2) => {
                literals.push((kind.clone(), items.clone()));
            }
            _ => {
                literals.clear();
                break;
            }
        }
    }
    let same = literals.len() == rest.len()
        && literals.len() > 1
        && literals.iter().all(|(kind, _)| *kind == literals[0].0);
    let joined = if same {
        let items: Vec<Value> = literals.iter().flat_map(|(_, i)| i.clone()).collect();
        json!({"type": literals[0].0, "enum": items})
    } else {
        any_of(rest)
    };
    if had {
        nullable(joined)
    } else {
        joined
    }
}
