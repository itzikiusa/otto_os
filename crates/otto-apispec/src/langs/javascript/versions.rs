//! Restify, Fastify and NestJS can pick the handler of a path by the version a
//! client asks for. OpenAPI has one operation per method and path, so the
//! handlers become one operation that says which versions there are.

use std::collections::HashMap;

use serde_json::Value;

use super::interp::Js;
use crate::langs::script::graph::Flat;
use crate::langs::script::record::{string_schema, union};
use crate::langs::script::value::Val;
use crate::model::{Auth, Op, Param, Place, Reply, Request};

/// The header Restify and Fastify look at.
const HEADER: &str = "accept-version";

/// Key a candidate of a conditional handler carries in its options.
pub(super) const CANDIDATE: &str = "%candidate";

/// What a route asks of a request besides its method and path.
#[derive(Debug, Clone, Default)]
pub(super) struct Condition {
    pub versions: Vec<String>,
    /// The header with the version, when it is one of its own.
    pub header: Option<String>,
    /// A request without a version is not answered.
    pub needed: bool,
    pub host: Option<String>,
    pub accepts: Vec<String>,
    /// Conditions the application added: their name, the header they look at when
    /// that can be seen, and the value the route asks for.
    pub own: Vec<(String, Option<String>, String)>,
}

/// The header a function reads: headers['x-region'] or headers.region.
fn header_in(run: &Val) -> Option<String> {
    let Val::Func(func) = run else {
        return None;
    };
    let text = func.nd.text();
    let after = text[text.find("headers")? + 7..].trim_start_matches('?');
    let named = |c: char| c.is_alphanumeric() || c == '-' || c == '_';
    let start = after.find(named)?;
    if !after[..start].chars().all(|c| ".['\"`".contains(c)) {
        return None;
    }
    Some(after[start..].chars().take_while(|c| named(*c)).collect())
}

impl Condition {
    fn of(framework: &str, options: Option<&Val>, added: &[Val]) -> Self {
        let Some(options) = options else {
            return Self::default();
        };
        let texts = |val: Option<Val>| -> Vec<String> {
            val.map(|v| v.items())
                .unwrap_or_default()
                .iter()
                .filter(|v| !v.is_nothing())
                .map(|v| {
                    v.as_str()
                        .unwrap_or_else(|| "one known at run time".to_owned())
                })
                .collect()
        };
        match framework {
            "restify" => Self {
                versions: texts(
                    options
                        .entry("versions")
                        .or_else(|| options.entry("version")),
                ),
                header: Some(HEADER.to_owned()),
                accepts: if options.entry(CANDIDATE).is_some() {
                    texts(options.entry("contentType"))
                } else {
                    Vec::new()
                },
                // The newest version answers.
                ..Self::default()
            },
            "fastify" => {
                let limits = options.entry("constraints");
                let limit = |key: &str| limits.as_ref().and_then(|l| l.entry(key));
                Self {
                    versions: texts(limit("version").or_else(|| options.entry("version"))),
                    header: Some(HEADER.to_owned()),
                    needed: true,
                    host: limit("host").and_then(|h| match h {
                        Val::Str(host) | Val::Regex(host) => Some(host.to_string()),
                        _ => None,
                    }),
                    accepts: Vec::new(),
                    own: limits
                        .as_ref()
                        .map(Val::entries)
                        .unwrap_or_default()
                        .into_iter()
                        .filter(|(key, _)| key != "version" && key != "host")
                        .map(|(key, val)| {
                            let rule = added.iter().find_map(|table| {
                                let named = |v: &Val| {
                                    v.entry("name").and_then(|n| n.as_str()).as_deref()
                                        == Some(&key)
                                };
                                match table.entry(&key) {
                                    Some(rule) => Some(rule),
                                    None if named(table) => Some(table.clone()),
                                    None => table.entries().into_iter().map(|(_, v)| v).find(named),
                                }
                            });
                            let header = rule
                                .and_then(|r| r.entry("deriveConstraint"))
                                .and_then(|run| header_in(&run));
                            let val = texts(Some(val)).join(", ");
                            (key, header, val)
                        })
                        .collect(),
                }
            }
            _ => Self::default(),
        }
    }

    fn is_any(&self) -> bool {
        self.versions.is_empty() && self.accepts.is_empty() && self.own.is_empty()
    }

    fn words(&self) -> String {
        let mut out = Vec::new();
        if !self.versions.is_empty() {
            out.push(format!("version {}", self.versions.join(", ")));
        }
        if !self.accepts.is_empty() {
            out.push(format!("accepts {}", self.accepts.join(", ")));
        }
        for (name, _, val) in &self.own {
            out.push(format!("{name} {val}"));
        }
        if out.is_empty() {
            "without a version".to_owned()
        } else {
            out.join(", ")
        }
    }
}

struct Group {
    op: Op,
    parts: Vec<(String, Condition)>,
}

impl Js {
    /// The operations of an application, one per method and path where the
    /// routes only differ in what they ask of the request.
    pub fn by_version(&self, flats: &[Flat]) -> Vec<Op> {
        let mut out = Vec::new();
        let added: Vec<Val> = flats
            .first()
            .and_then(|f| f.root.prop("%strategies"))
            .map(|s| s.items())
            .unwrap_or_default();
        for flat in flats {
            let framework = flat
                .chain
                .last()
                .map_or(flat.root.framework, |r| r.framework);
            let condition = Condition::of(framework, flat.route.options.as_ref(), &added);
            for mut op in self.describe(flat) {
                op.host = condition.host.clone().or(op.host);
                if let [mime] = condition.accepts.as_slice() {
                    for reply in &mut op.replies {
                        if reply.schema.is_some() && reply.status.is_some_and(|s| s < 300) {
                            reply.mime = Some(mime.clone());
                        }
                    }
                }
                out.push((op, condition.clone()));
            }
        }
        gather(out)
    }
}

/// Put operations together that only differ in their conditions. Two without
/// any stay two: the same route was registered twice.
pub(super) fn gather(ops: Vec<(Op, Condition)>) -> Vec<Op> {
    let mut groups: Vec<Group> = Vec::new();
    let mut last: HashMap<(String, String, Option<String>), usize> = HashMap::new();
    for (op, condition) in ops {
        let part = (op.handler.clone(), condition);
        // Another host makes it another operation.
        let key = (op.method.clone(), op.path.clone(), op.host.clone());
        if let Some(group) = last.get(&key).and_then(|at| groups.get_mut(*at)) {
            if !part.1.is_any() || group.parts.iter().any(|(_, c)| !c.is_any()) {
                merge(&mut group.op, op);
                group.parts.push(part);
                continue;
            }
        }
        last.insert(key, groups.len());
        groups.push(Group {
            op,
            parts: vec![part],
        });
    }
    groups.into_iter().map(finish).collect()
}

fn finish(group: Group) -> Op {
    let Group { mut op, parts } = group;
    if parts.iter().all(|(_, c)| c.is_any()) {
        return op;
    }
    let mut versions: Vec<String> = Vec::new();
    for version in parts.iter().flat_map(|(_, c)| &c.versions) {
        if !versions.contains(version) {
            versions.push(version.clone());
        }
    }
    let header = parts.iter().find_map(|(_, c)| c.header.clone());
    if let (Some(header), false) = (header, versions.is_empty()) {
        let text = format!("The version asked for: {}.", versions.join(", "));
        match op
            .params
            .iter_mut()
            .find(|p| p.place == Place::Header && p.name.eq_ignore_ascii_case(&header))
        {
            Some(known) => known.description = known.description.take().or(Some(text)),
            None => op.params.push(Param {
                place: Place::Header,
                name: header,
                schema: string_schema(),
                required: parts
                    .iter()
                    .all(|(_, c)| c.needed && !c.versions.is_empty()),
                description: Some(text),
            }),
        }
    }
    let mut headers: Vec<(String, Vec<String>)> = Vec::new();
    for (_, header, val) in parts.iter().flat_map(|(_, c)| &c.own) {
        let Some(header) = header else { continue };
        match headers.iter_mut().find(|(name, _)| name == header) {
            Some((_, vals)) if vals.contains(val) => {}
            Some((_, vals)) => vals.push(val.clone()),
            None => headers.push((header.clone(), vec![val.clone()])),
        }
    }
    for (header, vals) in headers {
        let asked = |c: &Condition| c.own.iter().any(|(_, h, _)| h.as_ref() == Some(&header));
        let required = parts.iter().all(|(_, c)| asked(c));
        op.params
            .retain(|p| p.place != Place::Header || !p.name.eq_ignore_ascii_case(&header));
        op.params.push(Param {
            place: Place::Header,
            name: header,
            schema: string_schema(),
            required,
            description: Some(format!("Chooses the route: {}.", vals.join(", "))),
        });
    }
    for (handler, condition) in &parts {
        let words = condition.words();
        op.notes.push(if handler.is_empty() {
            format!("One handler: {words}.")
        } else {
            format!("Handler {handler}: {words}.")
        });
    }
    op
}

/// Put another handler of the same method and path into an operation.
fn merge(known: &mut Op, other: Op) {
    for param in &mut known.params {
        let here = other
            .params
            .iter()
            .any(|p| p.place == param.place && p.name.eq_ignore_ascii_case(&param.name));
        param.required &= here || param.place == Place::Path;
    }
    for param in other.params {
        let same = known
            .params
            .iter_mut()
            .find(|p| p.place == param.place && p.name.eq_ignore_ascii_case(&param.name));
        match same {
            Some(own) => {
                own.required &= param.required;
                own.schema = either(own.schema.take(), param.schema);
            }
            None => known.params.push(Param {
                required: param.place == Place::Path,
                ..param
            }),
        }
    }
    known.request = match (std::mem::take(&mut known.request), other.request) {
        (Request::Unknown, _) | (_, Request::Unknown) => Request::Unknown,
        (Request::None, Request::None) => Request::None,
        (Request::None, Request::Bodies { bodies, .. })
        | (Request::Bodies { bodies, .. }, Request::None) => Request::Bodies {
            bodies,
            required: false,
        },
        (
            Request::Bodies {
                mut bodies,
                required,
            },
            Request::Bodies {
                bodies: more,
                required: also,
            },
        ) => {
            for body in more {
                match bodies.iter_mut().find(|b| b.mime == body.mime) {
                    Some(own) => own.schema = either(own.schema.take(), body.schema),
                    None => bodies.push(body),
                }
            }
            Request::Bodies {
                bodies,
                required: required && also,
            }
        }
    };
    for reply in other.replies {
        if !known.replies.iter().any(|r| same_reply(r, &reply)) {
            known.replies.push(reply);
        }
    }
    known.auth = match (std::mem::take(&mut known.auth), other.auth) {
        (Auth::Unknown, _) | (_, Auth::Unknown) => Auth::Unknown,
        (Auth::None, Auth::None) => Auth::None,
        (Auth::None, Auth::Schemes { any_of, .. }) | (Auth::Schemes { any_of, .. }, Auth::None) => {
            Auth::Schemes {
                any_of,
                optional: true,
            }
        }
        (
            Auth::Schemes {
                mut any_of,
                optional,
            },
            Auth::Schemes {
                any_of: more,
                optional: also,
            },
        ) => {
            for set in more {
                if !any_of.contains(&set) {
                    any_of.push(set);
                }
            }
            Auth::Schemes {
                any_of,
                optional: optional || also,
            }
        }
    };
    for tag in other.tags {
        if !known.tags.contains(&tag) {
            known.tags.push(tag);
        }
    }
    for note in other.notes {
        if !known.notes.contains(&note) {
            known.notes.push(note);
        }
    }
    known.deprecated &= other.deprecated;
    known.summary = known.summary.take().or(other.summary);
    known.description = known.description.take().or(other.description);
}

fn either(a: Value, b: Value) -> Value {
    if a == b {
        a
    } else {
        union(vec![a, b])
    }
}

fn same_reply(a: &Reply, b: &Reply) -> bool {
    a.status == b.status && a.mime == b.mime && a.schema == b.schema && a.unknown == b.unknown
}
