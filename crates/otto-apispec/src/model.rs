//! What a language reader says about one operation, before it becomes OpenAPI.

use std::collections::BTreeMap;

use serde_json::{json, Map, Value};

/// Where a parameter travels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Place {
    Path,
    Query,
    Header,
    Cookie,
}

impl Place {
    pub fn name(self) -> &'static str {
        match self {
            Place::Path => "path",
            Place::Query => "query",
            Place::Header => "header",
            Place::Cookie => "cookie",
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct Param {
    pub place: Place,
    pub name: String,
    pub schema: Value,
    pub required: bool,
    pub description: Option<String>,
}

/// One media type of a request body.
#[derive(Debug, Clone)]
pub(crate) struct Body {
    pub mime: String,
    pub schema: Value,
}

/// What an operation takes.
#[derive(Debug, Clone, Default)]
pub(crate) enum Request {
    /// The handler reads no body.
    #[default]
    None,
    Bodies {
        bodies: Vec<Body>,
        required: bool,
    },
    /// A body is read, or may be read, in a way that could not be followed.
    Unknown,
}

#[derive(Debug, Clone)]
pub(crate) struct Reply {
    /// `None` when the status is chosen at run time; 1 to 5 stand for every
    /// status from 1XX to 5XX.
    pub status: Option<i64>,
    pub mime: Option<String>,
    /// `None` for a reply without a body.
    pub schema: Option<Value>,
    /// The body could not be told from the code.
    pub unknown: bool,
}

/// One way to log in.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Scheme {
    Bearer,
    Basic,
    Header(String),
    Cookie(String),
    Query(String),
}

impl Scheme {
    /// Component name and definition.
    pub fn component(&self) -> (String, Value) {
        match self {
            Scheme::Bearer => (
                "bearerAuth".to_owned(),
                json!({"type": "http", "scheme": "bearer"}),
            ),
            Scheme::Basic => (
                "basicAuth".to_owned(),
                json!({"type": "http", "scheme": "basic"}),
            ),
            Scheme::Header(name) => (
                component_name(name),
                json!({"type": "apiKey", "in": "header", "name": name}),
            ),
            Scheme::Cookie(name) => (
                format!("{}_cookie", component_name(name)),
                json!({"type": "apiKey", "in": "cookie", "name": name}),
            ),
            Scheme::Query(name) => (
                format!("{}_query", component_name(name)),
                json!({"type": "apiKey", "in": "query", "name": name}),
            ),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) enum Auth {
    /// Everything on the way was read and nothing asks for a login.
    None,
    /// Alternatives, each a set that is needed together.
    Schemes {
        any_of: Vec<Vec<Scheme>>,
        optional: bool,
    },
    #[default]
    Unknown,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Op {
    /// Upper-case method, or `ANY`.
    pub method: String,
    /// The path as the framework writes it (`:id`, `{id}`, `*`) or already an
    /// OpenAPI template. A colon that is text is written `::`. Prefixes of
    /// routers and classes are included.
    pub path: String,
    /// The host the route is bound to (`shop.example`, `{tenant}.example`);
    /// `None` when it answers on any, or when the reader does not know.
    pub host: Option<String>,
    /// What the router itself demands of a path parameter, by its name: a
    /// regular expression or the router's own word (`int`). Not needed for what
    /// `path` says (`{id:[0-9]+}`), and never for a check in the handler: two
    /// routes with different patterns both answer, whatever the handler does.
    pub patterns: BTreeMap<String, String>,
    pub file: String,
    pub line: u32,
    /// The web framework, such as `gin`; `generic` for one only known by its shape.
    pub framework: String,
    /// Name of the handler; the operation id is made from it.
    pub handler: String,
    /// An operation id the code states itself, as an annotation can.
    pub operation_id: Option<String>,
    pub tags: Vec<String>,
    pub summary: Option<String>,
    pub description: Option<String>,
    pub deprecated: bool,
    pub params: Vec<Param>,
    pub request: Request,
    pub replies: Vec<Reply>,
    pub auth: Auth,
    /// Short remarks shown with the operation.
    pub notes: Vec<String>,
}

/// Schemas shared by the operations of one document.
#[derive(Debug, Default)]
pub(crate) struct Components {
    pub schemas: BTreeMap<String, Value>,
    /// Type identity to component name.
    claimed: BTreeMap<String, String>,
}

impl Components {
    /// The name for a type and whether its schema still has to be filled in.
    /// `owner` tells types of the same name apart.
    pub fn claim(&mut self, identity: &str, name: &str, owner: &str) -> (String, bool) {
        if let Some(known) = self.claimed.get(identity) {
            return (known.clone(), false);
        }
        let plain = component_name(name);
        let mut chosen = plain.clone();
        if self.schemas.contains_key(&chosen) {
            chosen = component_name(&format!("{owner}_{name}"));
        }
        let mut n = 2;
        while self.schemas.contains_key(&chosen) {
            chosen = format!("{plain}_{n}");
            n += 1;
        }
        self.claimed.insert(identity.to_owned(), chosen.clone());
        // Taken before it is filled in, so that a type may refer to itself.
        self.schemas.insert(chosen.clone(), json!({}));
        (chosen, true)
    }

    pub fn fill(&mut self, name: &str, schema: Value) {
        self.schemas.insert(name.to_owned(), schema);
    }
}

pub(crate) fn reference(name: &str) -> Value {
    json!({ "$ref": format!("#/components/schemas/{name}") })
}

/// OpenAPI component names allow letters, digits, `.`, `-` and `_`.
pub(crate) fn component_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    for c in name.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_') {
            out.push(c);
        } else if !out.ends_with('_') {
            out.push('_');
        }
    }
    let out = out.trim_matches('_').to_owned();
    if out.is_empty() {
        "Schema".to_owned()
    } else {
        out
    }
}

/// The schema of something the code does not tell.
pub(crate) fn unknown_schema() -> Value {
    json!({"description": "Not known from the code.", "x-otto-unknown": true})
}

pub(crate) fn is_unknown_schema(schema: &Value) -> bool {
    schema.get("x-otto-unknown") == Some(&Value::Bool(true))
}

/// An object schema from its properties.
pub(crate) fn object_schema(properties: Vec<(String, Value)>, required: Vec<String>) -> Value {
    let mut out = Map::new();
    out.insert("type".to_owned(), json!("object"));
    let props: Map<String, Value> = properties.into_iter().collect();
    out.insert("properties".to_owned(), Value::Object(props));
    if !required.is_empty() {
        out.insert("required".to_owned(), json!(required));
    }
    Value::Object(out)
}

/// One schema that accepts any of several.
pub(crate) fn any_of(schemas: Vec<Value>) -> Value {
    let mut out: Vec<Value> = Vec::new();
    for schema in schemas {
        if !out.contains(&schema) {
            out.push(schema);
        }
    }
    // An unknown alternative says nothing next to a known one.
    if out.len() > 1 && out.iter().any(|s| !is_unknown_schema(s)) {
        out.retain(|s| !is_unknown_schema(s));
    }
    match out.len() {
        0 => unknown_schema(),
        1 => out.remove(0),
        _ => json!({ "anyOf": out }),
    }
}
