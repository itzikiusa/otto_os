//! JSON schemas of Java, Kotlin and C# types, as their usual JSON libraries
//! write them.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use serde_json::{json, Map, Value};

use super::ir::*;
use super::program::{Program, Scope};
use super::room::{cut_in, too_deep};
use super::text::{camel, kebab, snake};
use crate::model::{
    any_of, is_unknown_schema, object_schema, reference, unknown_schema, Components, Op, Request,
};

/// Writes the name of a property the way the program sends it.
type Naming = fn(&str) -> String;

pub(crate) struct Schemas<'p> {
    pub prog: &'p Program,
    comps: RefCell<Components>,
    /// Properties a request may leave out but an answer always has, because they
    /// have a value of their own; by component.
    preset: RefCell<BTreeMap<String, Vec<String>>>,
    /// How a .NET program writes the names of properties.
    pub names: Cell<Option<Naming>>,
}

/// Types with arguments inside each other that are written out.
const MAX_TYPE_DEPTH: usize = 10;

/// Types that only wrap the value that is sent.
const WRAPPERS: &[&str] = &[
    "Mono",
    "Uni",
    "Single",
    "Maybe",
    "CompletableFuture",
    "CompletionStage",
    "Future",
    "Deferred",
    "Optional",
    "Task",
    "ValueTask",
    "Lazy",
    "Provider",
    "Supplier",
    "Result",
    "Promise",
    "ListenableFuture",
    "DeferredResult",
    "Callable",
    "WebAsyncTask",
    "Nullable",
    "Const",
    "Either",
];

const LISTS: &[&str] = &[
    "[]",
    "List",
    "ArrayList",
    "LinkedList",
    "Set",
    "HashSet",
    "LinkedHashSet",
    "SortedSet",
    "TreeSet",
    "Collection",
    "Iterable",
    "Iterator",
    "Sequence",
    "Array",
    "MutableList",
    "MutableSet",
    "Queue",
    "Deque",
    "Stream",
    "Flux",
    "Multi",
    "Flow",
    "Flowable",
    "Observable",
    "Publisher",
    "IEnumerable",
    "ICollection",
    "IList",
    "IReadOnlyList",
    "IReadOnlyCollection",
    "ISet",
    "IReadOnlySet",
    "IQueryable",
    "IAsyncEnumerable",
    "ImmutableList",
    "ImmutableArray",
    "ImmutableSet",
    "FSharpList",
    "seq",
    "list",
    "array",
    "DbSet",
];

const MAPS: &[&str] = &[
    "Map",
    "HashMap",
    "LinkedHashMap",
    "TreeMap",
    "SortedMap",
    "ConcurrentHashMap",
    "MutableMap",
    "ConcurrentMap",
    "MultiValueMap",
    "Dictionary",
    "IDictionary",
    "IReadOnlyDictionary",
    "ConcurrentDictionary",
    "SortedDictionary",
    "ImmutableDictionary",
    "ImmutableMap",
];

/// Whether a type is a list of its (last) argument.
pub(crate) fn is_list(name: &str) -> bool {
    LISTS.contains(&name)
        || matches!(
            name,
            "IntArray" | "LongArray" | "DoubleArray" | "FloatArray" | "ShortArray" | "BooleanArray"
        )
}

pub(crate) fn is_map(name: &str) -> bool {
    MAPS.contains(&name)
}

pub(crate) fn is_wrapper(name: &str) -> bool {
    WRAPPERS.contains(&name)
}

pub(crate) fn is_number(name: &str) -> bool {
    builtin(name).is_some_and(|s| matches!(s["type"].as_str(), Some("integer" | "number")))
}

/// The type inside futures, optionals and the like.
pub(crate) fn unwrap(ty: &Type) -> Type {
    let mut at = ty.clone();
    for _ in 0..6 {
        if is_wrapper(at.simple()) && !at.args.is_empty() {
            let nullable = at.nullable || matches!(at.simple(), "Optional" | "Maybe" | "Nullable");
            at = at.args[at.args.len() - 1].clone();
            at.nullable |= nullable;
        } else {
            break;
        }
    }
    at
}

/// Schema of a type the languages or their libraries define.
fn builtin(name: &str) -> Option<Value> {
    Some(match name {
        "int" | "Integer" | "Int" | "Int32" | "short" | "Short" | "Int16" | "byte" | "Byte"
        | "sbyte" | "ushort" | "UShort" | "AtomicInteger" | "OptionalInt" | "int32" | "int16" => {
            json!({"type": "integer", "format": "int32"})
        }
        "long" | "Long" | "Int64" | "uint" | "UInt" | "ulong" | "ULong" | "AtomicLong"
        | "OptionalLong" | "int64" => json!({"type": "integer", "format": "int64"}),
        "BigInteger" | "nint" | "nuint" | "bigint" => json!({"type": "integer"}),
        "float" | "Float" => json!({"type": "number", "format": "float"}),
        "double" | "Double" | "OptionalDouble" => json!({"type": "number", "format": "double"}),
        "decimal" | "Decimal" | "BigDecimal" | "Number" => json!({"type": "number"}),
        "boolean" | "Boolean" | "bool" | "AtomicBoolean" => json!({"type": "boolean"}),
        "string" | "String" | "CharSequence" | "char" | "Character" | "Char" | "StringBuilder"
        | "StringValues" | "GString" => json!({"type": "string"}),
        "UUID" | "Uuid" | "Guid" => json!({"type": "string", "format": "uuid"}),
        "LocalDate" | "DateOnly" => json!({"type": "string", "format": "date"}),
        "LocalDateTime" | "Instant" | "ZonedDateTime" | "OffsetDateTime" | "Date" | "DateTime"
        | "DateTimeOffset" | "Timestamp" | "Calendar" => {
            json!({"type": "string", "format": "date-time"})
        }
        "LocalTime" | "TimeOnly" | "OffsetTime" => json!({"type": "string", "format": "time"}),
        "Duration" | "TimeSpan" | "Period" | "Locale" | "Currency" | "ZoneId" | "TimeZone"
        | "Pattern" | "YearMonth" | "MonthDay" | "ZoneOffset" | "Version" | "InetAddress" => {
            json!({"type": "string"})
        }
        "Year" => json!({"type": "integer", "format": "int32"}),
        "URI" | "URL" | "Uri" | "Url" => json!({"type": "string", "format": "uri"}),
        "ObjectId" => json!({"type": "string"}),
        "ByteArray" | "ByteBuffer" => json!({"type": "string", "format": "byte"}),
        "MultipartFile"
        | "IFormFile"
        | "FilePart"
        | "FileUpload"
        | "CompletedFileUpload"
        | "StreamingFileUpload"
        | "UploadedFile"
        | "Part"
        | "InputPart"
        | "FileItem"
        | "HttpPostedFile"
        | "PartData.FileItem"
        | "MultipartFormFile"
        | "Resource"
        | "InputStream"
        | "OutputStream"
        | "StreamingOutput"
        | "StreamingResponseBody"
        | "File"
        | "Path"
        | "Stream."
        | "FileStreamResult"
        | "FileContentResult"
        | "FileResult"
        | "PhysicalFileResult"
        | "MemoryStream"
        | "FileStream"
        | "SystemFile"
        | "StreamedFile"
        | "ByteReadChannel"
        | "Buffer" => json!({"type": "string", "format": "binary"}),
        "IFormFileCollection" => {
            json!({"type": "array", "items": {"type": "string", "format": "binary"}})
        }
        "Object" | "Any" | "object" | "dynamic" | "JsonNode" | "JsonElement" | "JsonValue"
        | "JToken" | "Serializable" | "obj" | "*" => json!({}),
        "JsonObject" | "JObject" | "ObjectNode" | "JSONObject" | "ExpandoObject" | "Map."
        | "JsonDocument" | "Hashtable" | "Properties" => json!({"type": "object"}),
        "JsonArray" | "JArray" | "ArrayNode" | "JSONArray" => json!({"type": "array", "items": {}}),
        "ProblemDetails" | "ProblemDetail" | "HttpProblemDetails" => problem(false),
        "ValidationProblemDetails" | "HttpValidationProblemDetails" => problem(true),
        _ => return None,
    })
}

/// The standard problem document. It may carry fields of its own (RFC 9457,
/// "Extension Members"), such as the `traceId` that ASP.NET Core adds.
pub(crate) fn problem(validation: bool) -> Value {
    let mut props = vec![
        (
            "type".to_owned(),
            json!({"type": "string", "nullable": true}),
        ),
        (
            "title".to_owned(),
            json!({"type": "string", "nullable": true}),
        ),
        (
            "status".to_owned(),
            json!({"type": "integer", "format": "int32", "nullable": true}),
        ),
        (
            "detail".to_owned(),
            json!({"type": "string", "nullable": true}),
        ),
        (
            "instance".to_owned(),
            json!({"type": "string", "nullable": true}),
        ),
    ];
    if validation {
        props.push((
            "errors".to_owned(),
            json!({"type": "object", "additionalProperties": {"type": "array", "items": {"type": "string"}}}),
        ));
    }
    let mut schema = object_schema(props, Vec::new());
    schema["additionalProperties"] = json!(true);
    schema
}

/// Whether a parameter of this type is one value, not an object.
pub(crate) fn is_simple(prog: &Program, ty: &Type) -> bool {
    let ty = unwrap(ty);
    if let Some(class) = prog.class(&ty.name) {
        // An enum or a type made from one string is written as text.
        return class.kind == Kind::Enum
            || class.is("value")
            || class
                .methods
                .iter()
                .any(|m| matches!(m.name.as_str(), "fromString" | "TryParse"));
    }
    if is_list(ty.simple()) {
        return ty.args.last().is_none_or(|a| is_simple(prog, a));
    }
    builtin(ty.simple()).is_some_and(|s| {
        s.get("type").is_some_and(|t| t != "object")
            && s.get("format").is_none_or(|f| f != "binary")
    })
}

pub(crate) fn is_file(ty: &Type) -> bool {
    let ty = unwrap(ty);
    let item = if is_list(ty.simple()) {
        ty.args.last().cloned().unwrap_or_default()
    } else {
        ty
    };
    builtin(item.simple()).is_some_and(|s| {
        s.get("format").is_some_and(|f| f == "binary") || item.simple() == "IFormFileCollection"
    })
}

impl<'p> Schemas<'p> {
    pub fn new(prog: &'p Program) -> Self {
        Self {
            prog,
            comps: RefCell::new(Components::default()),
            preset: RefCell::default(),
            names: Cell::new(None),
        }
    }

    /// The name a .NET program gives a property it reads or writes as JSON.
    pub fn json_name(&self, name: &str) -> String {
        self.names
            .get()
            .map_or_else(|| name.to_owned(), |rename| rename(name))
    }

    /// The components, and those of the answers of `ops` where they differ.
    pub fn into_components(self, ops: &mut [Op]) -> Components {
        let mut comps = self.comps.into_inner();
        answers_apart(ops, &mut comps, &self.preset.into_inner());
        comps
    }

    /// Schema of a type written in a scope.
    pub fn written(&self, ty: &Type, scope: &Scope) -> Value {
        self.of(&self.prog.resolve(ty, scope, &[]))
    }

    /// Schema of a resolved type.
    pub fn of(&self, ty: &Type) -> Value {
        let ty = unwrap(ty);
        let mut schema = self.inner(&ty);
        if ty.nullable && schema.get("$ref").is_some() {
            // Nothing may stand beside a reference.
            return json!({"allOf": [schema], "nullable": true});
        }
        if ty.nullable && !is_unknown_schema(&schema) {
            if let Some(map) = schema.as_object_mut() {
                if map.contains_key("type") {
                    map.insert("nullable".to_owned(), json!(true));
                }
            }
        }
        schema
    }

    fn inner(&self, ty: &Type) -> Value {
        if ty.name.is_empty() {
            return unknown_schema();
        }
        if ty.name == "{}" {
            let rename = self.names.get().unwrap_or(str::to_owned);
            return object_schema(
                ty.fields
                    .iter()
                    .map(|(n, t)| (rename(n), self.of(t)))
                    .collect(),
                Vec::new(),
            );
        }
        if let Some(class) = self.prog.class(&ty.name).cloned() {
            return self.class(&class, ty);
        }
        let simple = ty.simple();
        if simple == "[]"
            && ty
                .args
                .first()
                .is_some_and(|a| matches!(a.name.as_str(), "byte" | "Byte"))
        {
            return json!({"type": "string", "format": "byte"});
        }
        if is_map(simple) {
            return match ty.args.last() {
                Some(value) if ty.args.len() > 1 => {
                    json!({"type": "object", "additionalProperties": self.of(value)})
                }
                _ => json!({"type": "object"}),
            };
        }
        if simple == "Stream" && ty.args.is_empty() {
            return json!({"type": "string", "format": "binary"});
        }
        if is_list(simple) {
            let item = match (simple, ty.args.last()) {
                (_, Some(item)) => self.of(item),
                ("IntArray" | "ShortArray", _) => json!({"type": "integer", "format": "int32"}),
                ("LongArray", _) => json!({"type": "integer", "format": "int64"}),
                ("DoubleArray", _) => json!({"type": "number", "format": "double"}),
                ("FloatArray", _) => json!({"type": "number", "format": "float"}),
                ("BooleanArray", _) => json!({"type": "boolean"}),
                _ => unknown_schema(),
            };
            let mut out = json!({"type": "array", "items": item});
            if simple.contains("Set") {
                out["uniqueItems"] = json!(true);
            }
            return out;
        }
        builtin(simple).unwrap_or_else(unknown_schema)
    }

    fn class(&self, class: &Rc<Class>, ty: &Type) -> Value {
        // `class Tree<T> { Tree<List<T>> below; }` has a type inside for ever.
        if type_depth(ty) > MAX_TYPE_DEPTH {
            cut_in(&class.file, class.line);
            return unknown_schema();
        }
        if too_deep(&class.file, class.line) {
            return unknown_schema();
        }
        // A Kotlin value class is written as the value it holds.
        if class.is("value") {
            if let Some((field, scope)) = class.fields.first().zip(self.prog.scope_of(class)) {
                if let Some(of) = &field.ty {
                    return self.written(of, &scope);
                }
            }
        }
        let mut label = class.name.clone();
        for arg in &ty.args {
            label.push('_');
            label.push_str(&short(arg));
        }
        let mut key = ty.clone();
        key.nullable = false;
        let identity = format!("{key:?}");
        let owner = last_part(&class.pkg).to_owned();
        let (name, new) = self.comps.borrow_mut().claim(&identity, &label, &owner);
        if new {
            let schema = if class.kind == Kind::Enum {
                self.enumeration(class)
            } else {
                self.object(class, ty, &name)
            };
            self.comps.borrow_mut().fill(&name, schema);
        }
        reference(&name)
    }

    fn enumeration(&self, class: &Class) -> Value {
        if class.tongue == Tongue::CSharp {
            let by_name = self.prog.string_enums
                || class.annos.iter().any(|a| {
                    a.types
                        .iter()
                        .any(|t| t.simple().contains("StringEnumConverter"))
                        || a.args.iter().any(|x| match &*x.value.ex {
                            Ex::TypeOf(t) => t.simple().contains("StringEnumConverter"),
                            _ => false,
                        })
                });
            if !by_name {
                // Any number is taken, so the names are only told.
                let mut next = 0;
                let mut names = Vec::new();
                for item in &class.items {
                    if let Some(Ex::Int(n)) = item.args.first().map(|a| &*a.value.ex) {
                        next = *n;
                    }
                    names.push(format!("{next} {}", item.name));
                    next += 1;
                }
                return json!({
                    "type": "integer",
                    "format": "int32",
                    "description": names.join(", "),
                });
            }
        }
        // `@JsonValue` on a field given by the constructor.
        let written = class
            .fields
            .iter()
            .filter(|f| !f.is("static"))
            .position(|f| has_anno(&f.annos, &["JsonValue"]))
            .or_else(|| {
                let getter = class
                    .methods
                    .iter()
                    .find(|m| has_anno(&m.annos, &["JsonValue"]) && m.name != "toString")?;
                let prop = getter.name.strip_prefix("get").unwrap_or(&getter.name);
                class
                    .fields
                    .iter()
                    .filter(|f| !f.is("static"))
                    .position(|f| f.name.eq_ignore_ascii_case(prop))
            });
        let values: Vec<Value> = class
            .items
            .iter()
            .map(|item| {
                let renamed = item
                    .annos
                    .iter()
                    .find(|a| {
                        matches!(
                            a.name.as_str(),
                            "JsonProperty"
                                | "SerializedName"
                                | "SerialName"
                                | "EnumMember"
                                | "JsonStringEnumMemberName"
                                | "JsonbProperty"
                        )
                    })
                    .and_then(|a| a.value().or_else(|| a.get("Value")))
                    .and_then(Expr::as_str);
                let given =
                    written
                        .and_then(|i| item.args.get(i))
                        .and_then(|a| match &*a.value.ex {
                            Ex::Int(n) => Some(json!(n)),
                            _ => a.value.as_str().map(|s| json!(s)),
                        });
                renamed
                    .map(|s| json!(s))
                    .or(given)
                    .unwrap_or_else(|| json!(item.name))
            })
            .collect();
        if values.iter().all(Value::is_i64) && !values.is_empty() {
            return json!({"type": "integer", "enum": values});
        }
        json!({"type": "string", "enum": values})
    }

    fn object(&self, class: &Rc<Class>, ty: &Type, name: &str) -> Value {
        let subs = self.alternatives(class);
        if !subs.is_empty() {
            return any_of(subs);
        }
        let mut props: Vec<(String, Value)> = Vec::new();
        let mut required = Vec::new();
        let mut lineage = self.prog.lineage(ty);
        // Properties of the parents come first.
        lineage.reverse();
        let mut outside = false;
        for (at, bound_ty) in &lineage {
            if at.kind == Kind::Interface && at.fq != class.fq {
                continue;
            }
            let Some(scope) = self.prog.scope_of(at) else {
                continue;
            };
            outside |= at.kind != Kind::Interface
                && at.parents.iter().any(|p| {
                    self.prog.parent_class(at, p, &scope).is_none()
                        && !is_plain_parent(p.simple(), at)
                });
            let bound = Program::bind(at, bound_ty);
            for prop in self.properties(at) {
                let schema = match &prop.ty {
                    Some(t) => self.of(&self.prog.resolve(t, &scope, &bound)),
                    None => unknown_schema(),
                };
                let schema = constrained(schema, &prop.annos, prop.doc);
                if prop.required {
                    required.push(prop.name.clone());
                } else if prop.preset {
                    let mut preset = self.preset.borrow_mut();
                    preset
                        .entry(name.to_owned())
                        .or_default()
                        .push(prop.name.clone());
                }
                props.retain(|(n, _)| *n != prop.name);
                props.push((prop.name, schema));
            }
        }
        let mut out = object_schema(props, required);
        if outside {
            out["description"] =
                json!("Also has what its parent from a library defines, which is not listed here.");
        }
        if let Some(doc) = &class.doc {
            if out.get("description").is_none() {
                out["description"] = json!(doc);
            }
        }
        out
    }

    /// Subtypes a base type is declared to be written as.
    fn alternatives(&self, class: &Rc<Class>) -> Vec<Value> {
        let Some(scope) = self.prog.scope_of(class) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for a in &class.annos {
            match a.name.as_str() {
                "JsonSubTypes" => {
                    let list = a.value().map(items).unwrap_or_default();
                    for item in list {
                        if let Ex::New(new) = &*item.ex {
                            let of = new
                                .args
                                .iter()
                                .find(|x| x.name.as_deref().is_none_or(|n| n == "value"));
                            if let Some(Ex::TypeOf(t)) = of.map(|x| &*x.value.ex) {
                                out.push(self.written(t, &scope));
                            }
                        }
                    }
                }
                "JsonDerivedType" => {
                    if let Some(Ex::TypeOf(t)) = a.value().map(|v| &*v.ex) {
                        out.push(self.written(t, &scope));
                    }
                }
                _ => {}
            }
        }
        if out.is_empty()
            && class.tongue == Tongue::Kotlin
            && class.is("sealed")
            && has_anno(&class.annos, &["Serializable"])
        {
            for sub in self.prog.subclasses(&class.fq) {
                out.push(self.of(&Type::plain(&sub.fq)));
            }
        }
        out
    }

    /// The JSON properties one class declares itself.
    fn properties<'c>(&self, class: &'c Class) -> Vec<Prop<'c>> {
        let rename = self.naming(class);
        let mut out: Vec<Prop<'c>> = Vec::new();
        let lombok = has_anno(&class.annos, &["Data", "Getter", "Value"]);
        let accessors = class
            .methods
            .iter()
            .any(|m| getter_name(&m.name, m).is_some() || m.name.starts_with("set"));
        for field in &class.fields {
            if ["static", "const", "transient", "getter-only"]
                .iter()
                .any(|m| field.is(m))
                || has_anno(
                    &field.annos,
                    &[
                        "JsonIgnore",
                        "Transient",
                        "JsonbTransient",
                        "IgnoreDataMember",
                        "XmlTransient",
                    ],
                )
            {
                continue;
            }
            let shown = match class.tongue {
                Tongue::Kotlin => !field.is("private"),
                Tongue::CSharp => field.is("public") && !field.is("field"),
                Tongue::Java => {
                    class.kind == Kind::Record
                        || field.is("public")
                        || lombok
                        || !accessors
                        || has_anno(&field.annos, &["JsonProperty", "Getter", "JsonbProperty"])
                        || class.methods.iter().any(|m| {
                            getter_name(&m.name, m)
                                .is_some_and(|g| g.eq_ignore_ascii_case(&field.name))
                        })
                }
            };
            if !shown {
                continue;
            }
            // Annotations may sit on the getter or, for a record, the parameter.
            let mut annos: Vec<&'c Anno> = field.annos.iter().collect();
            for m in &class.methods {
                if getter_name(&m.name, m).is_some_and(|g| g.eq_ignore_ascii_case(&field.name)) {
                    annos.extend(m.annos.iter());
                }
            }
            if annos.iter().any(|a| a.name == "JsonIgnore") {
                continue;
            }
            out.push(Prop {
                name: json_name(&annos).unwrap_or_else(|| rename(&field.name)),
                ty: field.ty.clone(),
                required: is_required(class, field, &annos),
                preset: class.tongue == Tongue::Kotlin
                    && field.ty.as_ref().is_some_and(|t| !t.nullable),
                annos,
                doc: field.doc.as_deref(),
            });
        }
        if class.tongue == Tongue::Java && class.kind != Kind::Record {
            for m in &class.methods {
                let Some(prop) = getter_name(&m.name, m) else {
                    continue;
                };
                if class
                    .fields
                    .iter()
                    .any(|f| f.name.eq_ignore_ascii_case(&prop))
                    || m.is("private")
                    || m.is("static")
                    || has_anno(&m.annos, &["JsonIgnore", "Transient"])
                {
                    continue;
                }
                let annos: Vec<&'c Anno> = m.annos.iter().collect();
                out.push(Prop {
                    name: json_name(&annos).unwrap_or_else(|| rename(&prop)),
                    ty: m.ret.clone(),
                    required: false,
                    preset: false,
                    annos,
                    doc: m.doc.as_deref(),
                });
            }
        }
        out
    }

    /// How a class writes its property names.
    fn naming(&self, class: &Class) -> fn(&str) -> String {
        let strategy = class
            .annos
            .iter()
            .find(|a| matches!(a.name.as_str(), "JsonNaming" | "JsonObject"))
            .and_then(|a| a.args.first())
            .map(|a| match &*a.value.ex {
                Ex::TypeOf(t) => t.name.clone(),
                _ => a.value.dotted().unwrap_or_default(),
            })
            .or_else(|| {
                (class.tongue != Tongue::CSharp)
                    .then(|| {
                        self.prog.config.first(
                            &class.file,
                            &[
                                "spring.jackson.property-naming-strategy",
                                "jackson.property-naming-strategy",
                                "quarkus.jackson.property-naming-strategy",
                            ],
                        )
                    })
                    .flatten()
            })
            .unwrap_or_default()
            .to_lowercase()
            .replace('_', "");
        if strategy.contains("snakecase") {
            snake
        } else if strategy.contains("kebabcase") {
            kebab
        } else if class.tongue == Tongue::CSharp {
            self.names.get().unwrap_or(camel)
        } else {
            str::to_owned
        }
    }
}

struct Prop<'c> {
    name: String,
    ty: Option<Type>,
    required: bool,
    /// Never null, whether the client gives it or not.
    preset: bool,
    annos: Vec<&'c Anno>,
    doc: Option<&'c str>,
}

/// Whether a framework writes every property into its answers. Others leave out
/// those that have the value they were declared with.
fn writes_all(framework: &str) -> bool {
    framework == "spring"
}

/// Names of the components a schema refers to.
fn named(schema: &Value, out: &mut BTreeSet<String>) {
    match schema {
        Value::Object(map) => {
            for (key, value) in map {
                match value.as_str().filter(|_| key == "$ref") {
                    Some(to) => {
                        out.insert(last_segment(to).to_owned());
                    }
                    None => named(value, out),
                }
            }
        }
        Value::Array(list) => list.iter().for_each(|v| named(v, out)),
        _ => {}
    }
}

fn last_segment(reference: &str) -> &str {
    reference.rsplit('/').next().unwrap_or(reference)
}

/// These components and all they refer to.
fn reach(mut all: BTreeSet<String>, comps: &Components) -> BTreeSet<String> {
    let mut open: Vec<String> = all.iter().cloned().collect();
    while let Some(name) = open.pop() {
        let mut next = BTreeSet::new();
        if let Some(schema) = comps.schemas.get(&name) {
            named(schema, &mut next);
        }
        for name in next {
            if all.insert(name.clone()) {
                open.push(name);
            }
        }
    }
    all
}

fn renamed(schema: &mut Value, names: &BTreeMap<String, String>) {
    match schema {
        Value::Object(map) => {
            for (key, value) in map {
                let to = value.as_str().filter(|_| key == "$ref");
                match to.and_then(|to| names.get(last_segment(to))) {
                    Some(new) => *value = reference(new)["$ref"].clone(),
                    None => renamed(value, names),
                }
            }
        }
        Value::Array(list) => list.iter_mut().for_each(|v| renamed(v, names)),
        _ => {}
    }
}

/// In an answer a property with a value of its own is always there. A type that
/// is also read from requests gets a second schema for that.
fn answers_apart(ops: &mut [Op], comps: &mut Components, preset: &BTreeMap<String, Vec<String>>) {
    if preset.is_empty() {
        return;
    }
    let mut asked = BTreeSet::new();
    let mut answered = BTreeSet::new();
    for op in ops.iter() {
        op.params.iter().for_each(|p| named(&p.schema, &mut asked));
        if let Request::Bodies { bodies, .. } = &op.request {
            bodies.iter().for_each(|b| named(&b.schema, &mut asked));
        }
        let set = if writes_all(&op.framework) {
            &mut answered
        } else {
            &mut asked
        };
        let schemas = op.replies.iter().filter_map(|r| r.schema.as_ref());
        schemas.for_each(|s| named(s, set));
    }
    let asked = reach(asked, comps);
    let answered: Vec<String> = reach(answered, comps)
        .into_iter()
        .filter(|name| {
            let of = reach(BTreeSet::from([name.clone()]), comps);
            of.iter().any(|n| preset.contains_key(n))
        })
        .collect();
    let mut names = BTreeMap::new();
    for name in &answered {
        if asked.contains(name) {
            let identity = format!("answer {name}");
            let (new, _) = comps.claim(&identity, &format!("{name}Response"), "Answer");
            names.insert(name.clone(), new);
        }
    }
    for name in &answered {
        let Some(mut schema) = comps.schemas.get(name).cloned() else {
            continue;
        };
        renamed(&mut schema, &names);
        let more = preset.get(name).into_iter().flatten().map(|p| json!(p));
        let mut required = schema["required"].as_array().cloned().unwrap_or_default();
        required.extend(more);
        if !required.is_empty() {
            schema["required"] = json!(required);
        }
        comps.fill(names.get(name).unwrap_or(name), schema);
    }
    for op in ops.iter_mut().filter(|op| writes_all(&op.framework)) {
        let schemas = op.replies.iter_mut().filter_map(|r| r.schema.as_mut());
        schemas.for_each(|s| renamed(s, &names));
    }
}

/// Parents that add nothing to the JSON.
fn is_plain_parent(name: &str, class: &Class) -> bool {
    matches!(class.kind, Kind::Record | Kind::Enum)
        || matches!(
            name,
            "Serializable" | "Comparable" | "Cloneable" | "Object" | "Any" | "Exception"
                | "RuntimeException" | "Throwable" | "PanacheEntityBase"
        )
        // Interfaces of a library, by C#'s convention.
        || (name.starts_with('I') && name.chars().nth(1).is_some_and(char::is_uppercase))
}

/// The elements of a list expression, or the expression itself.
pub(crate) fn items(e: &Expr) -> Vec<Expr> {
    match &*e.ex {
        Ex::List(list) => list.clone(),
        Ex::Call(c) if c.recv.is_none() && c.name.ends_with("rrayOf") => {
            c.args.iter().map(|a| a.value.clone()).collect()
        }
        _ => vec![e.clone()],
    }
}

/// The property a Java getter stands for.
fn getter_name(name: &str, m: &Func) -> Option<String> {
    if !m.params.is_empty() || name == "getClass" {
        return None;
    }
    let rest = name.strip_prefix("get").or_else(|| {
        let boolean = m
            .ret
            .as_ref()
            .is_some_and(|t| matches!(t.simple(), "boolean" | "Boolean"));
        boolean.then(|| name.strip_prefix("is")).flatten()
    })?;
    let mut chars = rest.chars();
    let first = chars.next().filter(|c| c.is_uppercase())?;
    // `getURL` stays `URL` in Jackson only when all capitals; follow Jackson.
    let lowered: String = if rest.chars().all(char::is_uppercase) {
        rest.to_lowercase()
    } else {
        first.to_lowercase().chain(chars).collect()
    };
    Some(lowered)
}

fn json_name(annos: &[&Anno]) -> Option<String> {
    annos.iter().find_map(|a| match a.name.as_str() {
        "JsonProperty" | "SerializedName" | "SerialName" | "JsonbProperty" | "JsonPropertyName"
        | "JsonAlias." => a
            .value()
            .or_else(|| a.get("PropertyName"))
            .and_then(Expr::as_str)
            .filter(|s| !s.is_empty()),
        "DataMember" => a.get("Name").and_then(Expr::as_str),
        "Json" => a.get("name").and_then(Expr::as_str),
        _ => None,
    })
}

fn is_required(class: &Class, field: &Field, annos: &[&Anno]) -> bool {
    let stated = annos.iter().any(|a| {
        matches!(
            a.name.as_str(),
            "NotNull"
                | "NotBlank"
                | "NotEmpty"
                | "NonNull"
                | "Nonnull"
                | "Required"
                | "JsonRequired"
                | "BindRequired"
        ) || (a.name == "JsonProperty"
            && a.get("required")
                .is_some_and(|v| matches!(&*v.ex, Ex::Bool(true))))
            || (a.name == "Schema"
                && a.get("requiredMode")
                    .and_then(Expr::tail)
                    .is_some_and(|m| m == "REQUIRED"))
    });
    match class.tongue {
        Tongue::Kotlin => {
            stated
                || (field.param
                    && !field.optional
                    && field.ty.as_ref().is_some_and(|t| !t.nullable))
        }
        Tongue::CSharp => stated || field.is("required") || (field.param && !field.optional),
        Tongue::Java => stated,
    }
}

/// Add the limits validation annotations state.
pub(crate) fn constrained(mut schema: Value, annos: &[&Anno], doc: Option<&str>) -> Value {
    if schema.get("$ref").is_some() || is_unknown_schema(&schema) {
        return schema;
    }
    let kind = schema
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let Some(map) = schema.as_object_mut() else {
        return schema;
    };
    let number = |a: &Anno, names: &[&str]| -> Option<i64> {
        a.first_of(names).and_then(|e| match &*e.ex {
            Ex::Int(n) => Some(*n),
            _ => e.as_str().and_then(|s| s.parse().ok()),
        })
    };
    let nth = |a: &Anno, i: usize| -> Option<i64> {
        a.values().get(i).and_then(|e| match &*e.ex {
            Ex::Int(n) => Some(*n),
            _ => e.as_str().and_then(|s| s.parse().ok()),
        })
    };
    let (low, high) = if kind == "array" {
        ("minItems", "maxItems")
    } else {
        ("minLength", "maxLength")
    };
    let set = |map: &mut Map<String, Value>, key: &str, n: Option<i64>| {
        if let Some(n) = n {
            map.insert(key.to_owned(), json!(n));
        }
    };
    for a in annos {
        match a.name.as_str() {
            "Size" | "Length" | "Count" => {
                set(map, low, number(a, &["min"]));
                set(map, high, number(a, &["max"]));
            }
            "StringLength" => {
                set(map, high, nth(a, 0));
                set(map, low, number(a, &["MinimumLength"]));
            }
            "MaxLength" => set(map, high, nth(a, 0)),
            "MinLength" => set(map, low, nth(a, 0)),
            "NotBlank" | "NotEmpty" if matches!(kind.as_str(), "string" | "array") => {
                if !map.contains_key(low) {
                    map.insert(low.to_owned(), json!(1));
                }
            }
            "Min" | "DecimalMin" => set(map, "minimum", nth(a, 0).or(number(a, &["value"]))),
            "Max" | "DecimalMax" => set(map, "maximum", nth(a, 0).or(number(a, &["value"]))),
            "Range" => {
                set(map, "minimum", nth(a, 0).or(number(a, &["min"])));
                set(map, "maximum", nth(a, 1).or(number(a, &["max"])));
            }
            "PositiveOrZero" => set(map, "minimum", Some(0)),
            "NegativeOrZero" => set(map, "maximum", Some(0)),
            "Positive" => {
                map.insert("minimum".to_owned(), json!(0));
                map.insert("exclusiveMinimum".to_owned(), json!(true));
            }
            "Negative" => {
                map.insert("maximum".to_owned(), json!(0));
                map.insert("exclusiveMaximum".to_owned(), json!(true));
            }
            "Pattern" | "RegularExpression" => {
                let given = a.get("regexp").or_else(|| a.value()).and_then(Expr::as_str);
                if let Some(p) = given {
                    map.insert("pattern".to_owned(), json!(p));
                }
            }
            "Email" | "EmailAddress" => {
                map.insert("format".to_owned(), json!("email"));
            }
            "Schema" => {
                for (from, to) in [
                    ("description", "description"),
                    ("example", "example"),
                    ("format", "format"),
                ] {
                    if let Some(text) = a.get(from).and_then(Expr::as_str) {
                        map.insert(to.to_owned(), json!(text));
                    }
                }
            }
            _ => {}
        }
    }
    if let Some(doc) = doc {
        map.entry("description".to_owned())
            .or_insert_with(|| json!(doc));
    }
    schema
}

/// How many types with arguments stand inside each other.
fn type_depth(ty: &Type) -> usize {
    let fields = ty.fields.iter().map(|(_, t)| t);
    let inner = ty.args.iter().chain(fields).map(type_depth).max();
    inner.map_or(0, |n| n + 1)
}

fn short(ty: &Type) -> String {
    let base = if ty.name == "[]" {
        "Array"
    } else {
        ty.simple()
    };
    let mut out = base.to_owned();
    for a in &ty.args {
        out.push('_');
        out.push_str(&short(a));
    }
    out
}
