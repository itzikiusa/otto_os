//! Types and the classes that describe data, as schemas.

use std::rc::Rc;

use serde_json::{json, Map, Value};

use super::eval::key_text;
use super::interp::Py;
use crate::ast::{self, Lang};
use crate::langs::script::record::{nullable, scalar_schema, string_schema, union};
use crate::langs::script::value::{Class, Func, Http, Inst, Scope, Slot, SymKind, Ty, Val};
use crate::model::{any_of, is_unknown_schema, object_schema, reference, unknown_schema};

const MAX_NESTING: u32 = 60;

/// Class, sent or taken, taken by a serializer, framework.
pub(super) type FieldsKey = (usize, bool, bool, &'static str);

/// What an attribute of an object of a data class gives.
#[derive(Clone)]
pub(super) enum Held {
    Nothing,
    Value(Val),
    Row(Rc<Class>),
}

/// What kind of data a class describes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DataKind {
    Pydantic,
    /// Dataclasses and attrs.
    Data,
    TypedDict,
    Tuple,
    Struct,
    Enum,
    Marshmallow,
    Colander,
    /// Serializers of Django REST framework.
    Serializer,
    DjangoModel,
    /// Declarative models of SQLAlchemy.
    Table,
}

/// One field of a data class.
#[derive(Clone)]
pub(super) struct FieldOf {
    pub name: String,
    pub schema: Value,
    pub required: bool,
}

pub(super) fn last(name: &str) -> &str {
    name.rsplit('.').next().unwrap_or(name)
}

/// The generic type and its arguments, for X[a, b].
pub(super) fn generic_of(ty: &Val) -> Option<(&Val, &[Val])> {
    let (of, args, _) = ty.as_call()?;
    let (base, name) = of.as_member()?;
    (name == "[]").then_some((base, args))
}

/// Package and last name of the library function a call is on.
pub(super) fn called(val: &Val) -> Option<(String, String)> {
    let (of, _, _) = val.as_call()?;
    if let Some((pkg, name)) = of.ext_name() {
        return Some((pkg.to_owned(), last(&name).to_owned()));
    }
    // db.Column, ma.Str: a member of an object a library made.
    let (inner, name) = of.as_member()?;
    if name == "[]" {
        return None;
    }
    let (pkg, _) = inner.origin()?;
    Some((pkg.to_owned(), name.to_owned()))
}

pub(super) fn named(val: &Val, key: &str) -> Option<Val> {
    let (_, _, named) = val.as_call()?;
    crate::langs::script::value::find(named, key)
}

pub(super) fn is_ellipsis(val: &Val) -> bool {
    val.ext_name() == Some(("builtins", "...".to_owned()))
}

/// Types of the standard library and of pydantic.
/// Marks that make a field look different where it is sent.
fn sent_otherwise(mark: &Val) -> bool {
    let Some((_, word)) = called(mark) else {
        return false;
    };
    matches!(word.as_str(), "PlainSerializer" | "WrapSerializer")
        || word == "Field"
            && (named(mark, "serialization_alias").is_some()
                || named(mark, "validation_alias").is_some()
                || named(mark, "exclude").and_then(|e| e.as_bool()) == Some(true))
}

/// Where it is noted that a number was made from this text of the request.
pub(super) fn text_key(slot: Slot, name: &str) -> String {
    format!("local:text:{slot:?}:{name}")
}

/// What pydantic takes for a Decimal.
/// The words of a schema that limit a number.
fn is_limit(word: &str) -> bool {
    matches!(
        word,
        "minimum" | "maximum" | "exclusiveMinimum" | "exclusiveMaximum" | "multipleOf"
    )
}

fn decimal() -> Value {
    json!({"anyOf": [{"type": "number"}, {"type": "string"}]})
}

fn named_type(pkg: &str, name: &str) -> Option<Value> {
    let word = last(name);
    Some(match (pkg, word) {
        ("builtins", "int") => json!({"type": "integer"}),
        ("builtins", "float") => json!({"type": "number"}),
        ("builtins", "bool") => json!({"type": "boolean"}),
        ("builtins", "str") => string_schema(),
        ("builtins", "bytes") => json!({"type": "string", "format": "binary"}),
        ("builtins", "dict")
        | (
            "typing" | "typing_extensions" | "collections",
            "Dict" | "Mapping" | "MutableMapping" | "OrderedDict" | "DefaultDict" | "defaultdict",
        ) => {
            json!({"type": "object"})
        }
        ("builtins", "list" | "tuple" | "set" | "frozenset")
        | (
            "typing" | "typing_extensions" | "collections",
            "List" | "Tuple" | "Set" | "FrozenSet" | "Sequence" | "Iterable" | "Deque" | "deque"
            | "Collection" | "MutableSequence" | "AbstractSet",
        ) => json!({"type": "array", "items": {}}),
        ("typing" | "typing_extensions", "Text" | "AnyStr" | "LiteralString") => string_schema(),
        ("datetime", "datetime")
        | ("pydantic", "AwareDatetime" | "NaiveDatetime" | "PastDatetime" | "FutureDatetime") => {
            json!({"type": "string", "format": "date-time"})
        }
        ("datetime", "date") | ("pydantic", "PastDate" | "FutureDate") => {
            json!({"type": "string", "format": "date"})
        }
        ("datetime", "time") => json!({"type": "string", "format": "time"}),
        ("datetime", "timedelta") => json!({"type": "string", "format": "duration"}),
        ("uuid", "UUID") | ("pydantic", "UUID1" | "UUID3" | "UUID4" | "UUID5" | "UUID7") => {
            json!({"type": "string", "format": "uuid"})
        }
        ("decimal", "Decimal") => decimal(),
        ("pathlib", "Path" | "PurePath")
        | ("pydantic", "FilePath" | "DirectoryPath" | "NewPath") => {
            json!({"type": "string", "format": "path"})
        }
        ("re", "Pattern") => json!({"type": "string", "format": "regex"}),
        ("ipaddress", "IPv4Address") => json!({"type": "string", "format": "ipv4"}),
        ("ipaddress", "IPv6Address") => json!({"type": "string", "format": "ipv6"}),
        ("pydantic", "EmailStr" | "NameEmail") => json!({"type": "string", "format": "email"}),
        ("pydantic", "AnyUrl" | "AnyHttpUrl" | "HttpUrl" | "FileUrl" | "WebsocketUrl") => {
            json!({"type": "string", "format": "uri"})
        }
        ("pydantic", "SecretStr" | "SecretBytes") => {
            json!({"type": "string", "format": "password", "writeOnly": true})
        }
        ("pydantic", "PositiveInt") => {
            json!({"type": "integer", "minimum": 0, "exclusiveMinimum": true})
        }
        ("pydantic", "NonNegativeInt") => json!({"type": "integer", "minimum": 0}),
        ("pydantic", "NegativeInt") => {
            json!({"type": "integer", "maximum": 0, "exclusiveMaximum": true})
        }
        ("pydantic", "NonPositiveInt") => json!({"type": "integer", "maximum": 0}),
        ("pydantic", "PositiveFloat") => {
            json!({"type": "number", "minimum": 0, "exclusiveMinimum": true})
        }
        ("pydantic", "NonNegativeFloat") => json!({"type": "number", "minimum": 0}),
        ("pydantic", "StrictStr" | "Json") => string_schema(),
        ("pydantic", "StrictInt") => json!({"type": "integer"}),
        ("pydantic", "StrictFloat" | "FiniteFloat") => json!({"type": "number"}),
        ("pydantic", "StrictBool") => json!({"type": "boolean"}),
        ("pydantic", "Base64Str" | "Base64Bytes") => json!({"type": "string", "format": "byte"}),
        ("pydantic", "ByteSize") => json!({"type": "integer"}),
        ("bson" | "beanie" | "odmantic" | "ulid", "ObjectId" | "PydanticObjectId" | "ULID") => {
            string_schema()
        }
        ("fastapi" | "starlette" | "litestar" | "ninja", "UploadFile" | "UploadedFile") => {
            json!({"type": "string", "format": "binary"})
        }
        _ => return None,
    })
}

impl Py {
    /// Evaluate a type that is written as a string.
    pub fn eval_text(&self, text: &str, scope: &Rc<Scope>) -> Val {
        let rel = self.module_at(scope.module).rel.clone();
        let Some(file) = ast::parse(Lang::Python, text.trim().to_owned(), &rel, "", false) else {
            return Val::opaque(None);
        };
        let kids = ast::root(&file).kids();
        match kids.first().and_then(|k| k.kids().first().cloned()) {
            Some(inner) => self.eval(&inner, scope),
            None => Val::opaque(None),
        }
    }

    /// The names a class body sees: its own, then those around the class.
    pub fn class_scope(&self, class: &Rc<Class>) -> Rc<Scope> {
        let scope = Scope::new(Some(Rc::clone(&class.scope)), class.module);
        for (name, val) in class.statics.borrow().iter() {
            // A field called like its type does not hide the type.
            if matches!(val, Val::Class(_)) {
                scope.declare(name, val.clone());
            }
        }
        scope
    }

    pub fn deeper<T>(&self, blank: T, work: impl FnOnce() -> T) -> T {
        let depth = self.nesting.get();
        let left = self.sizes.get();
        if depth > MAX_NESTING || left == 0 || crate::langs::script::out_of_stack() {
            self.notes
                .borrow_mut()
                .insert(crate::langs::script::CUT.to_owned());
            return blank;
        }
        self.sizes.set(left - 1);
        self.nesting.set(depth + 1);
        let out = work();
        self.nesting.set(depth);
        out
    }

    /// A type that names itself: Tree = Union[str, List["Tree"], Dict[str, "Tree"]].
    /// It is opened once more inside itself and no further.
    fn named_twice<T>(&self, text: &str, otherwise: T, work: impl FnOnce() -> T) -> T {
        let open = |list: &Vec<String>| list.iter().filter(|t| *t == text).count();
        if open(&self.asked.borrow()) > 1 {
            return otherwise;
        }
        self.asked.borrow_mut().push(text.to_owned());
        let out = work();
        self.asked.borrow_mut().pop();
        out
    }

    /// The schema of a type.
    pub fn type_schema(&self, ty: &Val, scope: &Rc<Scope>) -> Value {
        self.deeper(unknown_schema(), || self.type_schema_in(ty, scope))
    }

    fn type_schema_in(&self, ty: &Val, scope: &Rc<Scope>) -> Value {
        match ty {
            Val::Null | Val::Nothing => json!({"nullable": true}),
            Val::Str(text) => {
                let val = self.eval_text(text, scope);
                if matches!(val, Val::Str(_)) {
                    return unknown_schema();
                }
                if val.is_opaque() {
                    // Imported only for type checkers, in a way not followed.
                    return self
                        .class_named(text, scope.module)
                        .map_or_else(unknown_schema, |c| self.class_schema(&c));
                }
                self.named_twice(text, unknown_schema(), || self.type_schema(&val, scope))
            }
            Val::Class(class) => self.class_schema(class),
            Val::Inst(inst) => self.instance_schema(ty, inst),
            Val::OneOf(all) => union(all.iter().map(|t| self.type_schema(t, scope)).collect()),
            Val::Map(_) => ty
                .entry("%fields")
                .map_or_else(unknown_schema, |_| self.table_of_fields(ty)),
            Val::Sym(sym) => {
                if let Some(Ty::Schema(schema)) = &sym.ty {
                    return (**schema).clone();
                }
                if let Some((pkg, name)) = ty.ext_name() {
                    if self.outgoing.get() && (pkg, name.as_str()) == ("decimal", "Decimal") {
                        return string_schema();
                    }
                    if matches!(self.family.get(), "litestar") {
                        if let Some(schema) = super::litestar::own_type(pkg, &name) {
                            return schema;
                        }
                    }
                    return named_type(pkg, &name).unwrap_or_else(unknown_schema);
                }
                if let Some((base, args)) = generic_of(ty) {
                    return self.generic_schema(base, args, scope);
                }
                self.called_type(ty, scope)
            }
            _ => unknown_schema(),
        }
    }

    fn generic_schema(&self, base: &Val, args: &[Val], scope: &Rc<Scope>) -> Value {
        if let Val::Class(class) = base {
            return self.generic_class(class, args, scope);
        }
        let one = |i: usize| {
            args.get(i)
                .map_or_else(unknown_schema, |a| self.type_schema(a, scope))
        };
        let Some((pkg, name)) = base.ext_name().or_else(|| base.origin()) else {
            return unknown_schema();
        };
        match last(&name) {
            "list" | "List" | "Sequence" | "Iterable" | "Collection" | "Deque" | "deque"
            | "MutableSequence" | "AsyncIterator" | "Iterator" | "QuerySet" => {
                json!({"type": "array", "items": one(0)})
            }
            "Generator" | "AsyncGenerator" | "AsyncIterable" => {
                json!({"type": "array", "items": one(0)})
            }
            "set" | "Set" | "frozenset" | "FrozenSet" | "AbstractSet" => {
                json!({"type": "array", "items": one(0), "uniqueItems": true})
            }
            "tuple" | "Tuple" => {
                if args.len() == 2 && is_ellipsis(&args[1]) {
                    return json!({"type": "array", "items": one(0)});
                }
                let items = args.iter().map(|a| self.type_schema(a, scope)).collect();
                json!({
                    "type": "array", "items": any_of(items),
                    "minItems": args.len(), "maxItems": args.len(),
                })
            }
            "dict" | "Dict" | "Mapping" | "MutableMapping" | "DefaultDict" | "defaultdict"
            | "OrderedDict" => json!({"type": "object", "additionalProperties": open(one(1))}),
            "Counter" => json!({"type": "object", "additionalProperties": {"type": "integer"}}),
            "Optional" => union(vec![one(0), json!({"nullable": true})]),
            "Union" => union(args.iter().map(|a| self.type_schema(a, scope)).collect()),
            "Literal" => literal(args),
            "Annotated" => {
                let mut schema = one(0);
                for extra in args.iter().skip(1) {
                    self.constrain(&mut schema, extra);
                }
                schema
            }
            "Final" | "Required" | "NotRequired" | "ReadOnly" | "Mapped" | "Awaitable" | "Json"
            | "WriteOnly" | "Body" | "Form" | "Query" | "Path" | "Header" | "Cookie" | "File"
            | "JSONBody" | "URLEncodedBody" | "MultipartBody" | "MsgPackBody" | "FromPath"
            | "FromQuery" | "FromHeader" | "FromCookie" | "DynamicMapped" => one(0),
            "Coroutine" => one(2),
            "Type" | "type" | "ClassVar" => unknown_schema(),
            "Response" if pkg == "litestar" => one(0),
            // Pages of fastapi-pagination.
            "Page" | "LimitOffsetPage" if pkg == "fastapi_pagination" => {
                let mut fields = vec![
                    (
                        "items".to_owned(),
                        json!({"type": "array", "items": one(0)}),
                    ),
                    ("total".to_owned(), json!({"type": "integer"})),
                ];
                let more: &[&str] = if last(&name) == "Page" {
                    &["page", "size", "pages"]
                } else {
                    &["limit", "offset"]
                };
                for key in more {
                    fields.push(((*key).to_owned(), json!({"type": "integer"})));
                }
                let needed = fields.iter().map(|(n, _)| n.clone()).collect();
                object_schema(fields, needed)
            }
            _ => unknown_schema(),
        }
    }

    /// Types made by calling something: conint(gt=0), NewType, TypeVar.
    fn called_type(&self, ty: &Val, scope: &Rc<Scope>) -> Value {
        let Some((_, args, named_args)) = ty.as_call() else {
            return unknown_schema();
        };
        let Some((pkg, name)) = called(ty) else {
            return unknown_schema();
        };
        match (pkg.as_str(), name.as_str()) {
            ("pydantic" | "pydantic_core", kind) if kind.starts_with("con") => {
                let mut schema = match kind {
                    "conint" => json!({"type": "integer"}),
                    "confloat" | "condecimal" => json!({"type": "number"}),
                    "conlist" | "conset" | "confrozenset" => {
                        let item = args
                            .first()
                            .cloned()
                            .or_else(|| named(ty, "item_type"))
                            .map_or_else(unknown_schema, |t| self.type_schema(&t, scope));
                        json!({"type": "array", "items": item})
                    }
                    "condate" => json!({"type": "string", "format": "date"}),
                    _ => string_schema(),
                };
                self.constrain(&mut schema, ty);
                schema
            }
            (_, "NewType") => args
                .get(1)
                .map_or_else(unknown_schema, |t| self.type_schema(t, scope)),
            (_, "TypeVar") => {
                let name = args.first().map(key_text).unwrap_or_default();
                if let Some(bound) = self.bound_type(&name) {
                    return self.type_schema(&bound, scope);
                }
                let bound = crate::langs::script::value::find(named_args, "bound");
                bound.map_or_else(unknown_schema, |t| self.type_schema(&t, scope))
            }
            ("enum", "Enum" | "StrEnum" | "IntEnum") => {
                let vals: Vec<Val> = match args.get(1) {
                    Some(Val::Str(text)) => {
                        (1..=text.split([' ', ',']).filter(|w| !w.is_empty()).count())
                            .map(|i| Val::Int(i as i64))
                            .collect()
                    }
                    Some(map @ Val::Map(_)) => map.entries().into_iter().map(|(_, v)| v).collect(),
                    Some(list) => list
                        .items()
                        .iter()
                        .map(|pair| pair.items().get(1).cloned().unwrap_or(Val::Nothing))
                        .collect(),
                    None => Vec::new(),
                };
                literal(&vals)
            }
            ("typing" | "typing_extensions" | "collections", "TypedDict") => {
                let mut fields = Vec::new();
                for (key, val) in args.get(1).map(Val::entries).unwrap_or_default() {
                    fields.push((key, self.type_schema(&val, scope)));
                }
                let needed = fields.iter().map(|(n, _)| n.clone()).collect();
                object_schema(fields, needed)
            }
            ("pydantic", "create_model") => {
                let mut fields = Vec::new();
                let mut needed = Vec::new();
                if let Some(Val::Class(base)) =
                    crate::langs::script::value::find(named_args, "__base__")
                {
                    for field in self.fields_of_class(&base) {
                        if field.required {
                            needed.push(field.name.clone());
                        }
                        fields.push((field.name, field.schema));
                    }
                }
                for (key, val) in named_args.iter().filter(|(k, _)| !k.starts_with("__")) {
                    let pair = val.items();
                    let schema = pair
                        .first()
                        .map_or_else(unknown_schema, |t| self.type_schema(t, scope));
                    if pair.get(1).is_none_or(is_ellipsis) {
                        needed.push(key.clone());
                    }
                    fields.push((key.clone(), schema));
                }
                object_schema(fields, needed)
            }
            ("ninja" | "ninja_schema", "create_schema") => {
                self.ninja_schema(args, named_args, scope)
            }
            ("marshmallow", "from_dict") => {
                self.table_of_fields(&args.first().cloned().unwrap_or(Val::Nothing))
            }
            _ => self.field_schema(ty).map_or_else(unknown_schema, |f| f.0),
        }
    }

    fn bound_type(&self, name: &str) -> Option<Val> {
        let binds = self.binds.borrow();
        let found = crate::langs::script::value::find(binds.last()?, name)?;
        // T bound to T would never end.
        let again = found.as_call().is_some_and(|(_, args, _)| {
            args.first().and_then(Val::as_str).as_deref() == Some(name)
        });
        (!again).then_some(found)
    }

    /// A class with type arguments, such as Page[Item].
    fn generic_class(&self, class: &Rc<Class>, args: &[Val], scope: &Rc<Scope>) -> Value {
        let mut names = Vec::new();
        for owner in class.line_up() {
            for base in &owner.bases {
                if let Some((of, params)) = generic_of(base) {
                    if of
                        .ext_name()
                        .is_some_and(|(_, n)| matches!(last(&n), "Generic" | "Protocol"))
                    {
                        for param in params {
                            if let Some((_, args, _)) = param.as_call() {
                                names.push(args.first().map(key_text).unwrap_or_default());
                            }
                        }
                    }
                }
            }
        }
        if let Some(list) = class.nd.field("type_parameters") {
            names.extend(list.kids().iter().map(|k| {
                k.text()
                    .split([':', '='])
                    .next()
                    .unwrap_or("")
                    .trim()
                    .to_owned()
            }));
        }
        // Types named by strings are found where they are written.
        let args: Vec<Val> = args
            .iter()
            .map(|a| match a {
                Val::Str(text) => self.eval_text(text, scope),
                other => match self.bound_type(&type_var(other).unwrap_or_default()) {
                    Some(bound) => bound,
                    None => other.clone(),
                },
            })
            .collect();
        let binds: Vec<(String, Val)> = names.into_iter().zip(args.iter().cloned()).collect();
        let mut label = class.name.clone();
        for arg in &args {
            label.push('_');
            label.push_str(&self.type_label(arg));
        }
        self.binds.borrow_mut().push(binds);
        let schema = self.claimed_schema(class, &label);
        self.binds.borrow_mut().pop();
        schema
    }

    /// A short name of a type for the name of a generic one.
    fn type_label(&self, ty: &Val) -> String {
        self.deeper("Any".to_owned(), || self.type_label_in(ty))
    }

    fn type_label_in(&self, ty: &Val) -> String {
        if let Some((base, args)) = generic_of(ty) {
            let mut out = self.type_label(base);
            for arg in args {
                out.push('_');
                out.push_str(&self.type_label(arg));
            }
            return out;
        }
        match ty {
            Val::Class(class) => class.name.clone(),
            Val::Null => "None".to_owned(),
            other => other
                .ext_name()
                .map(|(_, n)| last(&n).to_owned())
                .unwrap_or_else(|| "Any".to_owned()),
        }
    }

    // ----- Classes -----

    pub fn data_kind(&self, class: &Rc<Class>) -> Option<DataKind> {
        let key = Rc::as_ptr(class) as usize;
        if let Some(known) = self.kinds.borrow().get(&key) {
            return *known;
        }
        let kind = self.find_kind(class);
        // Once handlers are followed all classes are there, and they all stay.
        if self.settled_classes() {
            self.kinds.borrow_mut().insert(key, kind);
        }
        kind
    }

    fn find_kind(&self, class: &Rc<Class>) -> Option<DataKind> {
        for owner in class.line_up() {
            for (dec, _) in &owner.decorators {
                let Some((pkg, name)) = dec.origin() else {
                    continue;
                };
                let word = last(&name).to_owned();
                match (pkg, word.as_str()) {
                    (
                        "dataclasses"
                        | "pydantic"
                        | "pydantic_dataclasses"
                        | "marshmallow_dataclass",
                        "dataclass",
                    )
                    | ("attr" | "attrs", _) => return Some(DataKind::Data),
                    ("strawberry", _) => return None,
                    _ => {}
                }
            }
        }
        for (pkg, name) in class.outside_bases() {
            let word = last(&name);
            let kind = match (pkg.as_str(), word) {
                (
                    "pydantic" | "sqlmodel" | "pydantic_settings" | "beanie" | "odmantic" | "ormar",
                    _,
                ) if !matches!(word, "Enum" | "str") => DataKind::Pydantic,
                ("fastapi_users", _) if name.contains("schemas") => DataKind::Pydantic,
                (
                    "ninja" | "ninja_schema" | "ninja_extra",
                    "Schema" | "ModelSchema" | "FilterSchema",
                ) => DataKind::Pydantic,
                ("enum", _) => DataKind::Enum,
                ("django", "TextChoices" | "IntegerChoices" | "Choices") => DataKind::Enum,
                ("typing" | "typing_extensions", "TypedDict") => DataKind::TypedDict,
                ("typing", "NamedTuple") => DataKind::Tuple,
                ("msgspec", "Struct") => DataKind::Struct,
                ("marshmallow" | "marshmallow_sqlalchemy" | "marshmallow_jsonapi", _) => {
                    DataKind::Marshmallow
                }
                ("flask_marshmallow", _) => DataKind::Marshmallow,
                ("colander", _) if super::colander::is_node_class(&name) => DataKind::Colander,
                ("flask_smorest" | "apiflask" | "webargs", "Schema") => DataKind::Marshmallow,
                ("rest_framework", _) if name.starts_with("serializers.") => DataKind::Serializer,
                ("django", _)
                    if name.ends_with("models.Model")
                        || name.ends_with("AbstractUser")
                        || name.ends_with("AbstractBaseUser") =>
                {
                    DataKind::DjangoModel
                }
                ("tortoise" | "peewee" | "playhouse", _) if word == "Model" => {
                    DataKind::DjangoModel
                }
                ("sqlalchemy" | "flask_sqlalchemy" | "advanced_alchemy", _) => DataKind::Table,
                (
                    "rest_framework_simplejwt"
                    | "drf_writable_nested"
                    | "rest_framework_gis"
                    | "drf_spectacular"
                    | "parler_rest",
                    _,
                ) if word.ends_with("Serializer") => DataKind::Serializer,
                _ => continue,
            };
            return Some(kind);
        }
        None
    }

    pub fn is_enum(&self, class: &Rc<Class>) -> bool {
        self.data_kind(class) == Some(DataKind::Enum)
    }

    /// Names and values of an enumeration, in the order they are written.
    pub fn enum_values(&self, class: &Rc<Class>) -> Vec<(String, Val)> {
        let django = class.outside_bases().iter().any(|(p, _)| p == "django");
        let text = class.outside_bases().iter().any(|(p, n)| {
            n.ends_with("StrEnum") || p == "builtins" && n == "str" || n.ends_with("TextChoices")
        });
        let mut out = Vec::new();
        for owner in class.line_up().iter().rev() {
            for (name, val) in owner.statics.borrow().iter() {
                if name.starts_with(['_', '%']) || matches!(val, Val::Func(_) | Val::Class(_)) {
                    continue;
                }
                let mut val = val.clone();
                if django {
                    if let Val::List(_) = &val {
                        val = val.items().first().cloned().unwrap_or(Val::Nothing);
                    }
                }
                if called(&val).is_some_and(|(p, n)| p == "enum" && n == "auto") {
                    val = if text {
                        Val::str(name.to_lowercase())
                    } else {
                        Val::Int(out.len() as i64 + 1)
                    };
                }
                out.push((name.clone(), val));
            }
        }
        out
    }

    /// A name read from a class. Members of an enumeration are values.
    pub fn class_item(&self, class: &Rc<Class>, name: &str, val: Val) -> Val {
        if name.starts_with(['_', '%']) || !self.is_enum(class) {
            return val;
        }
        let Some((_, val)) = self.enum_values(class).into_iter().find(|(n, _)| n == name) else {
            return val;
        };
        Val::Inst(Rc::new(Inst {
            class: Rc::clone(class),
            props: std::cell::RefCell::new(vec![
                ("value".to_owned(), val),
                ("name".to_owned(), Val::str(name)),
            ]),
        }))
    }

    /// The text of a value, also of a member of an enumeration.
    pub fn text_of(&self, val: &Val) -> Option<String> {
        match val {
            Val::Str(_) => val.as_str(),
            Val::Inst(inst) if self.is_enum(&inst.class) => val.entry("value")?.as_str(),
            _ => None,
        }
    }

    /// A class by its name, first in the same file.
    pub fn class_named(&self, name: &str, module: usize) -> Option<Rc<Class>> {
        let word = last(name.trim());
        let classes = self.classes.borrow();
        classes
            .iter()
            .find(|c| c.name == word && c.module == module)
            .or_else(|| classes.iter().find(|c| c.name == word))
            .cloned()
    }

    /// Schemas of what is sent, which pydantic 2 tells from what it takes.
    pub fn as_sent<T>(&self, work: impl FnOnce() -> T) -> T {
        let one = !self.is_before("pydantic", &[2]) && !self.is_before("fastapi", &[0, 100]);
        let before = self.outgoing.replace(one);
        let out = work();
        self.outgoing.set(before);
        out
    }

    /// The type a serializer of its own gives a field.
    fn serialized(
        &self,
        class: &Rc<Class>,
        name: &str,
        ty: &Val,
        scope: &Rc<Scope>,
    ) -> Option<Value> {
        let returned = |func: &Rc<Func>| {
            let scope = func
                .owner
                .as_ref()
                .map_or_else(|| Rc::clone(&func.scope), |o| self.class_scope(o));
            let ty = self.eval(&func.nd.field("return_type")?, &scope);
            Some(self.type_schema(&ty, &scope))
        };
        for owner in class.line_up() {
            for (_, func) in owner.methods.borrow().iter() {
                let meant = func.decorators.iter().any(|(d, _)| {
                    called(d).is_some_and(|(_, w)| w == "field_serializer")
                        && d.as_call().is_some_and(|(_, args, _)| {
                            args.iter().any(|a| matches!(a.as_str().as_deref(), Some(n) if n == name || n == "*"))
                        })
                });
                if meant {
                    return Some(returned(func).unwrap_or_else(unknown_schema));
                }
            }
        }
        let (base, args) = generic_of(ty)?;
        if base.ext_name().is_none_or(|(_, n)| last(&n) != "Annotated") {
            return None;
        }
        let mark = args.iter().find(|a| {
            called(a)
                .is_some_and(|(_, w)| matches!(w.as_str(), "PlainSerializer" | "WrapSerializer"))
        })?;
        if let Some(ty) = named(mark, "return_type") {
            return Some(self.type_schema(&ty, scope));
        }
        match mark
            .as_call()
            .and_then(|(_, args, _)| args.first().cloned())
        {
            Some(Val::Func(func)) => Some(returned(&func).unwrap_or_else(unknown_schema)),
            _ => Some(unknown_schema()),
        }
    }

    /// Whether a model is sent in another form than it is taken in.
    fn two_sided(&self, class: &Rc<Class>, seen: &mut Vec<usize>) -> bool {
        let id = Rc::as_ptr(class) as usize;
        if seen.contains(&id) {
            return false;
        }
        seen.push(id);
        // A decimal column behind a ModelSchema
        if let Some(Val::Class(meta)) = class.find_fixed("Meta") {
            if let Some(Val::Class(model)) = meta.find_fixed("model") {
                let digits = |v: &Val| called(v).is_some_and(|(_, w)| w == "DecimalField");
                if model
                    .line_up()
                    .iter()
                    .any(|o| o.statics.borrow().iter().any(|(_, v)| digits(v)))
                {
                    return true;
                }
            }
        }
        class.line_up().iter().any(|owner| {
            let marks = owner.methods.borrow().iter().any(|(_, f)| {
                f.decorators.iter().any(|(d, _)| {
                    d.origin().is_some_and(|(_, n)| {
                        matches!(last(&n), "computed_field" | "field_serializer")
                    })
                })
            });
            if marks {
                return true;
            }
            let scope = self.class_scope(owner);
            self.annotated(owner)
                .into_iter()
                .any(|(_, ty, default, _)| {
                    let ty = self.eval(&ty, &scope);
                    let said = default.map(|d| self.eval(&d, &scope));
                    said.is_some_and(|d| sent_otherwise(&d))
                        || self.type_two_sided(&ty, &scope, seen)
                })
        })
    }

    fn type_two_sided(&self, ty: &Val, scope: &Rc<Scope>, seen: &mut Vec<usize>) -> bool {
        match ty {
            Val::Str(text) => {
                let val = self.eval_text(text, scope);
                let again = || self.type_two_sided(&val, scope, seen);
                !matches!(val, Val::Str(_)) && self.named_twice(text, false, again)
            }
            Val::Class(class) => {
                self.data_kind(class) == Some(DataKind::Pydantic) && self.two_sided(class, seen)
            }
            Val::OneOf(all) => all.iter().any(|t| self.type_two_sided(t, scope, seen)),
            _ => {
                if let Some((base, args)) = generic_of(ty) {
                    return self.type_two_sided(base, scope, seen)
                        || args.iter().any(|a| self.type_two_sided(a, scope, seen));
                }
                sent_otherwise(ty)
                    || ty
                        .ext_name()
                        .is_some_and(|(p, n)| p == "decimal" && n == "Decimal")
            }
        }
    }

    pub fn class_schema(&self, class: &Rc<Class>) -> Value {
        self.binds.borrow_mut().push(Vec::new());
        let schema = self.claimed_schema(class, &class.name);
        self.binds.borrow_mut().pop();
        schema
    }

    fn claimed_schema(&self, class: &Rc<Class>, label: &str) -> Value {
        let Some(kind) = self.data_kind(class) else {
            // Some classes write their own schema or act as a plain value.
            for (pkg, name) in class.outside_bases() {
                if let Some(schema) = named_type(&pkg, &name) {
                    return schema;
                }
            }
            return unknown_schema();
        };
        if matches!(kind, DataKind::DjangoModel | DataKind::Table) {
            return self.model_schema(class);
        }
        if kind == DataKind::Tuple {
            let items = self.fields_of_class(class);
            let count = items.len();
            let items = any_of(items.into_iter().map(|f| f.schema).collect());
            return json!({"type": "array", "items": items, "minItems": count, "maxItems": count});
        }
        let rel = self.module_at(class.module).rel.clone();
        let mut identity = format!("python:{rel}:{}:{label}", class.nd.line());
        let taken = self.taking.get() && kind == DataKind::Serializer;
        // What is answered keeps the plain name.
        let given = taken.then(|| self.as_given(|| self.claimed_schema(class, label)));
        let sent = self.outgoing.get()
            && kind == DataKind::Pydantic
            && self.two_sided(class, &mut Vec::new());
        let label = &if sent {
            identity.push_str(":sent");
            format!("{label}-Output")
        } else if taken {
            identity.push_str(":taken");
            format!("{label}Request")
        } else {
            label.to_owned()
        };
        let owner = crate::langs::script::dir_of(&rel)
            .rsplit('/')
            .next()
            .unwrap_or("")
            .to_owned();
        let (name, new) = self.components.borrow_mut().claim(&identity, label, &owner);
        if new {
            if let Some(given) = given {
                self.sides.borrow_mut().push((name.clone(), given));
            }
            let schema = if kind == DataKind::Enum {
                let vals: Vec<Val> = self
                    .enum_values(class)
                    .into_iter()
                    .map(|(_, v)| v)
                    .collect();
                literal(&vals)
            } else if kind == DataKind::Colander {
                self.colander_class(class)
            } else {
                self.object_of(class, kind)
            };
            let schema = with_text(schema, docstring(&class.nd).as_deref());
            self.components.borrow_mut().fill(&name, schema);
        }
        reference(&name)
    }

    fn object_of(&self, class: &Rc<Class>, kind: DataKind) -> Value {
        // RootModel[list[int]] and models with __root__ are what they hold.
        for owner in class.line_up() {
            let scope = self.class_scope(&owner);
            for base in &owner.bases {
                if let Some((of, args)) = generic_of(base) {
                    if of.ext_name().is_some_and(|(_, n)| last(&n) == "RootModel") {
                        return args
                            .first()
                            .map_or_else(unknown_schema, |t| self.type_schema(t, &scope));
                    }
                }
            }
            for (name, ty, _, _) in self.annotated(&owner) {
                if name == "__root__"
                    || name == "root"
                        && kind == DataKind::Pydantic
                        && owner
                            .outside_bases()
                            .iter()
                            .any(|(_, n)| n.ends_with("RootModel"))
                {
                    let ty = self.eval(&ty, &scope);
                    return self.type_schema(&ty, &scope);
                }
            }
        }
        let fields = self.fields_of_class(class);
        let needed = fields
            .iter()
            .filter(|f| f.required)
            .map(|f| f.name.clone())
            .collect();
        let mut schema = object_schema(
            fields.into_iter().map(|f| (f.name, f.schema)).collect(),
            needed,
        );
        if kind == DataKind::Pydantic {
            match self
                .config(class, "extra")
                .and_then(|v| self.text_of(&v))
                .as_deref()
            {
                Some("allow") => schema["additionalProperties"] = json!(true),
                Some("forbid") => schema["additionalProperties"] = json!(false),
                _ => {}
            }
        }
        schema
    }

    /// A setting of a pydantic model or of the Meta class of another one.
    fn config(&self, class: &Rc<Class>, key: &str) -> Option<Val> {
        for owner in class.line_up() {
            if let Some(val) = owner.fixed(&format!("%{key}")) {
                return Some(val);
            }
            if let Some(table) = owner.fixed("model_config") {
                let found = table.entry(key).or_else(|| named(&table, key));
                if found.is_some() {
                    return found;
                }
            }
            for inner in ["Config", "Meta"] {
                if let Some(Val::Class(inner)) = owner.fixed(inner) {
                    if let Some(val) = inner.find_fixed(key) {
                        return Some(val);
                    }
                }
            }
        }
        None
    }

    /// The fields of a class that describes data, its bases' first.
    pub fn fields_of_class(&self, class: &Rc<Class>) -> Vec<FieldOf> {
        // Once handlers are followed all classes are there.
        let plain = self.settled_classes() && self.binds.borrow().iter().all(Vec::is_empty);
        let key = plain.then(|| {
            (
                Rc::as_ptr(class) as usize,
                self.outgoing.get(),
                self.taking.get(),
                self.family.get(),
            )
        });
        if let Some(known) = key
            .as_ref()
            .and_then(|k| self.fields_of.borrow().get(k).cloned())
        {
            return known;
        }
        let shallow = self.nesting.get() < 20;
        let out = self.fields_of_class_in(class);
        if let Some(key) = key.filter(|_| shallow && self.sizes.get() > 0) {
            self.fields_of.borrow_mut().insert(key, out.clone());
        }
        out
    }

    fn fields_of_class_in(&self, class: &Rc<Class>) -> Vec<FieldOf> {
        self.deeper(Vec::new(), || match self.data_kind(class) {
            Some(DataKind::Marshmallow) => self.marshmallow_fields(class),
            Some(DataKind::Colander) => self.colander_fields(class),
            Some(DataKind::Serializer) => self.serializer_fields(class),
            Some(DataKind::DjangoModel) => self.django_fields(class),
            Some(DataKind::Table) => self.table_fields(class),
            Some(DataKind::Enum) | None => Vec::new(),
            Some(kind) => self.annotated_fields(class, kind),
        })
    }

    fn annotated_fields(&self, class: &Rc<Class>, kind: DataKind) -> Vec<FieldOf> {
        let mut out: Vec<(String, FieldOf)> = Vec::new();
        let rename = self
            .config(class, "alias_generator")
            .or_else(|| self.config(class, "rename"))
            .map(|v| match &v {
                Val::Func(func) => func.name.clone(),
                other => self.text_of(other).unwrap_or_else(|| {
                    other
                        .ext_name()
                        .map(|(_, n)| last(&n).to_owned())
                        .unwrap_or_default()
                }),
            });
        for owner in class.line_up().iter().rev() {
            let scope = self.class_scope(owner);
            // Base[Item] gives the parameters of Base their types.
            let mut binds = self.binds.borrow().last().cloned().unwrap_or_default();
            for below in class.line_up() {
                for base in &below.bases {
                    if let Some((Val::Class(of), args)) = generic_of(base) {
                        if Rc::ptr_eq(of, owner) {
                            binds.extend(params_of_class(of).into_iter().zip(args.iter().cloned()));
                        }
                    }
                }
            }
            let total = owner.fixed("%total").and_then(|t| t.as_bool()) != Some(false);
            self.binds.borrow_mut().push(binds);
            for (name, ty, default, stmt) in self.annotated(owner) {
                if name.starts_with('_') || name == "model_config" {
                    continue;
                }
                let ty = self.eval(&ty, &scope);
                let ty = match &ty {
                    Val::Str(text) => self.eval_text(text, &scope),
                    _ => ty,
                };
                if generic_of(&ty)
                    .map_or_else(|| ty.ext_name(), |(b, _)| b.ext_name())
                    .is_some_and(|(_, n)| {
                        matches!(last(&n), "ClassVar" | "InitVar" | "PrivateAttr")
                    })
                {
                    continue;
                }
                let default = default.map(|d| self.eval(&d, &scope));
                let mut field = self.one_field(&name, &ty, default.as_ref(), &scope);
                if kind == DataKind::TypedDict {
                    let mark = generic_of(&ty)
                        .and_then(|(b, _)| b.ext_name())
                        .map(|(_, n)| last(&n).to_owned());
                    field.required = match mark.as_deref() {
                        Some("Required") => true,
                        Some("NotRequired") => false,
                        _ => total,
                    };
                }
                if field.name == name {
                    if let Some(how) = &rename {
                        field.name = renamed(&name, how);
                    }
                }
                if field.name.is_empty() {
                    continue;
                }
                if self.outgoing.get() {
                    if let Some(sent) = self.serialized(class, &name, &ty, &scope) {
                        field.schema = sent;
                    }
                }
                // The text below a field describes it.
                if field.schema.get("description").is_none() {
                    if let Some(doc) = text_below(&stmt) {
                        field.schema = with_text(field.schema, Some(&doc));
                    }
                }
                match out.iter_mut().find(|(n, _)| *n == name) {
                    Some(slot) => slot.1 = field,
                    None => out.push((name, field)),
                }
            }
            // Fields of older attrs classes have no annotation.
            for (name, val) in owner.statics.borrow().iter() {
                let is_attr = called(val).is_some_and(|(p, n)| {
                    matches!(p.as_str(), "attr" | "attrs")
                        && matches!(n.as_str(), "ib" | "attrib" | "field")
                });
                if is_attr && !out.iter().any(|(n, _)| n == name) {
                    let schema = named(val, "type")
                        .map_or_else(unknown_schema, |t| self.type_schema(&t, &scope));
                    let required =
                        named(val, "default").is_none() && named(val, "factory").is_none();
                    out.push((
                        name.clone(),
                        FieldOf {
                            name: name.clone(),
                            schema,
                            required,
                        },
                    ));
                }
            }
            self.computed_fields(owner, &mut out);
            self.binds.borrow_mut().pop();
        }
        // ModelSchema of Django Ninja takes its fields from a model.
        if let Some(Val::Class(meta)) = class
            .find_fixed("Meta")
            .or_else(|| class.find_fixed("Config"))
        {
            if let Some(Val::Class(model)) = meta.find_fixed("model") {
                let listed = meta
                    .find_fixed("fields")
                    .or_else(|| meta.find_fixed("model_fields"));
                let without = meta
                    .find_fixed("exclude")
                    .or_else(|| meta.find_fixed("model_exclude"));
                let mut fields: Vec<(String, FieldOf)> = Vec::new();
                let optional = meta
                    .find_fixed("fields_optional")
                    .or_else(|| meta.find_fixed("model_fields_optional"));
                let depth = meta
                    .find_fixed("depth")
                    .and_then(|d| d.as_int())
                    .unwrap_or(0);
                let columns = self.ninja_columns(
                    &model,
                    [listed.as_ref(), without.as_ref(), optional.as_ref()],
                    depth,
                );
                for field in columns {
                    fields.push((field.name.clone(), field));
                }
                for (name, field) in out {
                    match fields.iter_mut().find(|(n, _)| *n == name) {
                        Some(slot) => slot.1 = field,
                        None => fields.push((name, field)),
                    }
                }
                out = fields;
            }
        }
        out.into_iter().map(|(_, f)| f).collect()
    }

    fn computed_fields(&self, owner: &Rc<Class>, out: &mut Vec<(String, FieldOf)>) {
        for (name, func) in owner.methods.borrow().iter() {
            let computed = func.decorators.iter().find(|(d, _)| {
                d.origin()
                    .is_some_and(|(_, n)| last(&n) == "computed_field")
            });
            let Some((mark, _)) = computed else { continue };
            if !self.outgoing.get() && self.family.get() == "fastapi" {
                continue;
            }
            let scope = self.class_scope(owner);
            let schema = match func.nd.field("return_type") {
                Some(ty) => {
                    let ty = self.eval(&ty, &scope);
                    self.type_schema(&ty, &scope)
                }
                None => unknown_schema(),
            };
            let mut schema = if schema.get("$ref").is_some() {
                json!({ "allOf": [schema] })
            } else {
                schema
            };
            schema["readOnly"] = json!(true);
            let label = named(mark, "alias")
                .and_then(|a| a.as_str())
                .unwrap_or_else(|| name.clone());
            out.push((
                name.clone(),
                FieldOf {
                    name: label,
                    schema,
                    required: self.outgoing.get(),
                },
            ));
        }
    }

    /// One field from its type and its default.
    pub fn one_field(
        &self,
        name: &str,
        ty: &Val,
        default: Option<&Val>,
        scope: &Rc<Scope>,
    ) -> FieldOf {
        let mut schema = self.type_schema(ty, scope);
        let mut label = name.to_owned();
        let mut required = true;
        // Field() inside Annotated and as the default say the same things.
        let mut marks: Vec<Val> = Vec::new();
        let mut inner = ty.clone();
        while let Some((base, args)) = generic_of(&inner) {
            if base.ext_name().is_none_or(|(_, n)| last(&n) != "Annotated") {
                break;
            }
            marks.extend(args.iter().skip(1).cloned());
            inner = args.first().cloned().unwrap_or(Val::Nothing);
        }
        let mut plain = default.cloned();
        if let Some(val) = default {
            if called(val).is_some_and(|(_, n)| {
                matches!(
                    n.as_str(),
                    "Field"
                        | "field"
                        | "ib"
                        | "attrib"
                        | "PrivateAttr"
                        | "Relationship"
                        | "Column"
                        | "mapped_column"
                        | "Query"
                        | "Path"
                        | "Header"
                        | "Cookie"
                        | "Body"
                        | "Form"
                        | "File"
                        | "Parameter"
                        | "P"
                )
            }) {
                marks.push(val.clone());
                plain = None;
            }
        }
        for mark in &marks {
            let Some((_, args, given)) = mark.as_call() else {
                continue;
            };
            let word = called(mark).map(|(_, n)| n).unwrap_or_default();
            if matches!(
                word.as_str(),
                "Field"
                    | "field"
                    | "ib"
                    | "attrib"
                    | "Query"
                    | "Header"
                    | "Cookie"
                    | "Form"
                    | "File"
                    | "Body"
                    | "Path"
                    | "Parameter"
                    | "P"
            ) {
                let first = given
                    .iter()
                    .find(|(k, _)| k == "default")
                    .map(|(_, v)| v)
                    .or_else(|| args.first());
                if let Some(first) = first {
                    if !is_ellipsis(first) {
                        plain = Some(first.clone());
                    }
                }
                if given
                    .iter()
                    .any(|(k, _)| matches!(k.as_str(), "default_factory" | "factory"))
                {
                    required = false;
                }
                // The last one counts.
                let aliases: &[&str] = if self.outgoing.get() {
                    &["alias", "serialization_alias", "name"]
                } else if self.family.get() == "fastapi" {
                    &["alias", "validation_alias", "name"]
                } else {
                    &["serialization_alias", "validation_alias", "alias", "name"]
                };
                for key in aliases {
                    if let Some(text) = named(mark, key).and_then(|a| a.as_str()) {
                        label = text;
                    }
                }
                let hidden = named(mark, "exclude").and_then(|e| e.as_bool()) == Some(true);
                if hidden && (self.outgoing.get() || self.family.get() != "fastapi") {
                    label = String::new();
                }
                if named(mark, "init").and_then(|e| e.as_bool()) == Some(false) {
                    required = false;
                }
            }
            if word == "Relationship" {
                label = String::new();
            }
            self.constrain(&mut schema, mark);
        }
        if let Some(plain) = plain {
            if !is_ellipsis(&plain) {
                required = false;
                self.set_default(&mut schema, &plain);
            }
        }
        FieldOf {
            name: label,
            schema,
            required,
        }
    }

    pub fn set_default(&self, schema: &mut Value, default: &Val) {
        let json = match default {
            Val::Inst(inst) if self.is_enum(&inst.class) => {
                default.entry("value").and_then(|v| v.to_json())
            }
            other => other.to_json(),
        };
        let Some(json) = json.filter(|j| !j.is_null()) else {
            return;
        };
        if is_unknown_schema(schema) {
            return;
        }
        if schema.get("$ref").is_some() {
            *schema = json!({ "allOf": [schema.clone()] });
        }
        schema["default"] = json;
    }

    /// Put the limits and texts of a Field() or an annotation into a schema.
    pub fn constrain(&self, schema: &mut Value, mark: &Val) {
        let Some((_, args, given)) = mark.as_call() else {
            return;
        };
        let word = called(mark).map(|(_, n)| n).unwrap_or_default();
        let mut given: Vec<(String, Val)> = given.to_vec();
        // Classes of annotated_types.
        if let Some(first) = args.first() {
            let key = match word.as_str() {
                "Gt" => "gt",
                "Ge" => "ge",
                "Lt" => "lt",
                "Le" => "le",
                "MultipleOf" => "multiple_of",
                "MinLen" => "min_length",
                "MaxLen" => "max_length",
                "Doc" => "description",
                _ => "",
            };
            if word == "Len" {
                given.push(("min_length".to_owned(), first.clone()));
                if let Some(most) = args.get(1) {
                    given.push(("max_length".to_owned(), most.clone()));
                }
            } else if !key.is_empty() {
                given.push((key.to_owned(), first.clone()));
            }
        }
        let array = schema.get("type") == Some(&json!("array"));
        let mut more = Map::new();
        for (key, val) in &given {
            let Some(json) = val.to_json().filter(|j| !j.is_null()) else {
                if key == "discriminator" {
                    if let Some(name) = val.as_str() {
                        more.insert("discriminator".to_owned(), json!({ "propertyName": name }));
                    }
                }
                continue;
            };
            let place = match key.as_str() {
                "ge" | "min_value" => "minimum",
                "le" | "max_value" => "maximum",
                "gt" => {
                    more.insert("exclusiveMinimum".to_owned(), json!(true));
                    "minimum"
                }
                "lt" => {
                    more.insert("exclusiveMaximum".to_owned(), json!(true));
                    "maximum"
                }
                "multiple_of" => "multipleOf",
                "min_length" | "min_items" if array => "minItems",
                "max_length" | "max_items" if array => "maxItems",
                "min_length" => "minLength",
                "max_length" => "maxLength",
                "min_items" => "minItems",
                "max_items" => "maxItems",
                "pattern" | "regex" => "pattern",
                "description" | "help_text" => "description",
                "title" => "title",
                "example" => "example",
                "deprecated" if json == json!(true) => "deprecated",
                "discriminator" => {
                    more.insert("discriminator".to_owned(), json!({ "propertyName": json }));
                    continue;
                }
                "json_schema_extra" => {
                    if let Some(example) = json.get("example") {
                        more.insert("example".to_owned(), example.clone());
                    }
                    continue;
                }
                _ => continue,
            };
            more.insert(place.to_owned(), json);
        }
        if more.is_empty() || is_unknown_schema(schema) && !more.contains_key("description") {
            return;
        }
        if is_unknown_schema(schema) {
            return;
        }
        if schema.get("$ref").is_some() {
            *schema = json!({ "allOf": [schema.clone()] });
        }
        // A decimal is a number or its text: only the number has limits.
        if let Some(parts) = schema.get_mut("anyOf").and_then(Value::as_array_mut) {
            let numbers = parts
                .iter_mut()
                .filter(|p| {
                    matches!(
                        p.get("type").and_then(Value::as_str),
                        Some("number" | "integer")
                    )
                })
                .filter_map(Value::as_object_mut);
            let mut put = false;
            for number in numbers {
                put = true;
                number.extend(
                    more.iter()
                        .filter(|(k, _)| is_limit(k))
                        .map(|(k, v)| (k.clone(), v.clone())),
                );
            }
            if put {
                more.retain(|k, _| !is_limit(k));
            }
        }
        // Limits belong to the one alternative that is not null.
        if let Some(map) = schema.as_object_mut() {
            map.extend(more);
        }
    }

    // ----- Schemas already made -----

    /// The schema behind references.
    pub fn settled(&self, schema: &Value) -> Value {
        let mut at = schema.clone();
        for _ in 0..12 {
            let next = if let Some(name) = at.get("$ref").and_then(Value::as_str) {
                let name = name.rsplit('/').next().unwrap_or("");
                self.components.borrow().schemas.get(name).cloned()
            } else {
                match at.get("allOf").and_then(Value::as_array) {
                    Some(parts) if parts.len() == 1 && at.get("properties").is_none() => {
                        parts.first().cloned()
                    }
                    _ => None,
                }
            };
            match next {
                Some(next) => at = next,
                None => return at,
            }
        }
        at
    }

    pub fn property(&self, schema: &Value, name: &str) -> Option<Value> {
        let whole = self.settled(schema);
        if let Some(inner) = whole.get("properties").and_then(|p| p.get(name)) {
            return Some(inner.clone());
        }
        if let Some(parts) = whole.get("anyOf").and_then(Value::as_array) {
            let found: Vec<Value> = parts
                .iter()
                .filter_map(|p| self.settled(p).get("properties")?.get(name).cloned())
                .collect();
            if !found.is_empty() {
                return Some(any_of(found));
            }
        }
        None
    }

    // ----- Values -----

    /// The schema of what a value is.
    pub fn schema_of(&self, val: &Val) -> Value {
        self.deeper(unknown_schema(), || self.value_schema(val))
    }

    fn value_schema(&self, val: &Val) -> Value {
        if let Some(schema) = scalar_schema(val) {
            return schema;
        }
        match val {
            Val::List(items) => {
                let items: Vec<Value> = items.borrow().iter().map(|v| self.schema_of(v)).collect();
                json!({"type": "array", "items": any_of(items)})
            }
            Val::Map(map) => {
                if let Some(Val::Class(class)) = map.get("%query") {
                    let one = self.model_schema(&class);
                    return json!({"type": "array", "items": one});
                }
                if let Some(schema) = self.columns_schema(val) {
                    return schema;
                }
                if map.get("%row").is_some() {
                    let types = map
                        .items
                        .borrow()
                        .iter()
                        .filter(|(k, _)| k != "%row")
                        .map(|(_, v)| self.schema_of(v))
                        .collect();
                    return json!({"type": "array", "items": any_of(types)});
                }
                if map.get("%json").is_some() {
                    return string_schema();
                }
                if map.get("%reply").is_some() || map.get("%super").is_some() {
                    return unknown_schema();
                }
                let mut fields = Vec::new();
                let mut needed = Vec::new();
                for (key, val) in map.items.borrow().iter() {
                    fields.push((key.clone(), self.schema_of(val)));
                    needed.push(key.clone());
                }
                // Numbers are keys of data, not names of fields.
                if !fields.is_empty()
                    && fields
                        .iter()
                        .all(|(k, _)| k.bytes().all(|b| b.is_ascii_digit()))
                {
                    let inner = any_of(fields.into_iter().map(|(_, s)| s).collect());
                    return json!({"type": "object", "additionalProperties": inner});
                }
                if fields.is_empty() && map.open.get() {
                    return unknown_schema();
                }
                let mut schema = object_schema(fields, needed);
                if map.open.get() {
                    schema["additionalProperties"] = json!(true);
                }
                schema
            }
            Val::Inst(inst) => self.instance_schema(val, inst),
            Val::OneOf(all) => union(all.iter().map(|v| self.schema_of(v)).collect()),
            Val::Sym(sym) => {
                if let Some(Ty::Schema(schema)) = &sym.ty {
                    return (**schema).clone();
                }
                match &sym.kind {
                    SymKind::Http(Http::Field(slot, name))
                        if self.shared.borrow().contains_key(&text_key(*slot, name)) =>
                    {
                        string_schema()
                    }
                    SymKind::Http(Http::Field(slot, name)) => self
                        .records
                        .borrow()
                        .last()
                        .and_then(|r| {
                            r.reads
                                .iter()
                                .find(|x| x.slot == *slot && x.name == *name)
                                .map(|x| x.schema.clone())
                        })
                        // Everything outside a body arrives as text.
                        .map(|s| match slot {
                            Slot::Body | Slot::Form => s,
                            _ if is_unknown_schema(&s) => string_schema(),
                            _ => s,
                        })
                        .unwrap_or_else(unknown_schema),
                    SymKind::Http(Http::Body) => self
                        .records
                        .borrow()
                        .last()
                        .and_then(|r| r.bodies.first().map(|b| b.schema.clone()))
                        .unwrap_or_else(unknown_schema),
                    SymKind::Http(Http::Params) => {
                        let known = self.shared.borrow().get("local:%params").cloned();
                        known.map_or_else(unknown_schema, |k| self.schema_of(&k))
                    }
                    SymKind::Env(_) | SymKind::Http(Http::Method | Http::Url) => string_schema(),
                    _ => unknown_schema(),
                }
            }
            _ => unknown_schema(),
        }
    }

    /// The schema of an object of a class.
    fn instance_schema(&self, val: &Val, inst: &Rc<Inst>) -> Value {
        let many = val.entry("many").and_then(|m| m.as_bool()) == Some(true);
        let class = &inst.class;
        let mut one = match self.data_kind(class) {
            Some(_) => self.class_schema(class),
            None => match val.entry("%base").and_then(|b| self.data_of_base(&b)) {
                Some(schema) => schema,
                None => return unknown_schema(),
            },
        };
        // UserSchema(only=(...)), exclude, partial
        let list = |key: &str| -> Option<Vec<String>> {
            let items = val.entry(key)?.items();
            Some(items.iter().filter_map(Val::as_str).collect())
        };
        let only = list("only");
        let without =
            list("exclude").filter(|_| self.data_kind(class) == Some(DataKind::Marshmallow));
        let partial = val.entry("partial").and_then(|p| p.as_bool()) == Some(true);
        if self.data_kind(class) == Some(DataKind::Marshmallow)
            && (only.is_some() || without.is_some() || partial)
        {
            let mut whole = self.settled(&one);
            if let Some(props) = whole.get_mut("properties").and_then(Value::as_object_mut) {
                props.retain(|k, _| {
                    only.as_ref().is_none_or(|o| o.contains(k))
                        && without.as_ref().is_none_or(|w| !w.contains(k))
                });
            }
            let kept: Vec<Value> = whole
                .get("required")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|n| !partial && whole["properties"].get(n.as_str().unwrap_or("")).is_some())
                .collect();
            if let Some(map) = whole.as_object_mut() {
                map.shift_remove("required");
                if !kept.is_empty() {
                    map.insert("required".to_owned(), Value::Array(kept));
                }
            }
            one = whole;
        }
        if many {
            json!({"type": "array", "items": one})
        } else {
            one
        }
    }

    fn data_of_base(&self, base: &Val) -> Option<Value> {
        let schema = self.field_schema(base)?.0;
        (!is_unknown_schema(&schema)).then_some(schema)
    }

    /// An unknown value of a declared type.
    pub fn value_of_type(&self, ty: &Val, scope: &Rc<Scope>) -> Val {
        self.deeper(Val::opaque(None), || self.value_of_type_in(ty, scope))
    }

    fn value_of_type_in(&self, ty: &Val, scope: &Rc<Scope>) -> Val {
        match ty {
            Val::Str(text) => {
                let val = self.eval_text(text, scope);
                if matches!(val, Val::Str(_)) || val.is_opaque() {
                    return match self.class_named(text, scope.module) {
                        Some(class) => self.value_of_type(&Val::Class(class), scope),
                        None => Val::opaque(None),
                    };
                }
                self.named_twice(text, Val::opaque(None), || self.value_of_type(&val, scope))
            }
            Val::Class(class) => {
                if let Some(what) = class
                    .outside_bases()
                    .iter()
                    .find_map(|(p, n)| super::request::request_type(p, n))
                {
                    return Val::http(what);
                }
                match self.data_kind(class) {
                    Some(_) => self.row(class),
                    None => self.stand_in(class),
                }
            }
            Val::Sym(_) => {
                if let Some((pkg, name)) = ty.ext_name() {
                    if let Some(what) = super::request::request_type(pkg, &name) {
                        return Val::http(what);
                    }
                    if let Some(schema) = named_type(pkg, &name) {
                        return Val::shaped(schema);
                    }
                    if matches!(
                        pkg,
                        "typing" | "typing_extensions" | "builtins" | "%late" | "%missing"
                    ) {
                        return Val::opaque(None);
                    }
                    // An object of a library, such as a database session.
                    return Val::call(ty.clone(), Vec::new(), Vec::new(), None);
                }
                if let Some((base, args)) = generic_of(ty) {
                    let word = base
                        .ext_name()
                        .map(|(_, n)| last(&n).to_owned())
                        .unwrap_or_default();
                    if matches!(word.as_str(), "Annotated" | "Optional" | "Final" | "Mapped") {
                        if let Some(first) = args.first() {
                            return self.value_of_type(first, scope);
                        }
                    }
                    if word == "Union" {
                        let some: Vec<Val> = args
                            .iter()
                            .filter(|a| !a.is_nothing())
                            .map(|a| self.value_of_type(a, scope))
                            .collect();
                        return Val::one_of(some);
                    }
                }
                let schema = self.type_schema(ty, scope);
                if is_unknown_schema(&schema) {
                    Val::opaque(None)
                } else {
                    Val::shaped(schema)
                }
            }
            _ => Val::opaque(None),
        }
    }

    /// One object of a data class of which only the class is known.
    pub fn row(&self, class: &Rc<Class>) -> Val {
        Val::Inst(Rc::new(Inst {
            class: Rc::clone(class),
            props: std::cell::RefCell::new(Vec::new()),
        }))
    }
}

/// The name of a type parameter.
fn type_var(val: &Val) -> Option<String> {
    let (_, args, _) = val.as_call()?;
    (called(val)?.1 == "TypeVar").then(|| args.first().map(key_text))?
}

fn params_of_class(class: &Rc<Class>) -> Vec<String> {
    let mut out = Vec::new();
    for base in &class.bases {
        if let Some((_, args)) = generic_of(base) {
            out.extend(args.iter().filter_map(type_var));
        }
    }
    if let Some(list) = class.nd.field("type_parameters") {
        out.extend(list.kids().iter().map(|k| {
            k.text()
                .split([':', '='])
                .next()
                .unwrap_or("")
                .trim()
                .to_owned()
        }));
    }
    out
}

/// Any value at all, for the values of a dictionary.
fn open(schema: Value) -> Value {
    if is_unknown_schema(&schema) {
        json!({})
    } else {
        schema
    }
}

/// An enumeration of fixed values.
pub(super) fn literal(vals: &[Val]) -> Value {
    let mut items = Vec::new();
    let mut null = false;
    for val in vals {
        let json = match val {
            Val::Inst(_) => val.entry("value").and_then(|v| v.to_json()),
            other => other.to_json(),
        };
        match json {
            Some(Value::Null) => null = true,
            Some(json) => items.push(json),
            None => return unknown_schema(),
        }
    }
    if items.is_empty() {
        return unknown_schema();
    }
    let kind = if items.iter().all(Value::is_string) {
        Some("string")
    } else if items.iter().all(Value::is_i64) {
        Some("integer")
    } else if items.iter().all(Value::is_boolean) {
        Some("boolean")
    } else if items.iter().all(Value::is_number) {
        Some("number")
    } else {
        None
    };
    let schema = match kind {
        Some(kind) => json!({"type": kind, "enum": items}),
        None => json!({ "enum": items }),
    };
    if null {
        nullable(schema)
    } else {
        schema
    }
}

/// The text at the start of a class or function body.
pub(super) fn docstring(nd: &crate::ast::Nd) -> Option<String> {
    let body = nd.field("body")?;
    let first = body.kids().into_iter().next()?;
    if !first.is("expression_statement") {
        return None;
    }
    let text = first.kids().into_iter().next().filter(|k| k.is("string"))?;
    plain_text(&text)
}

fn plain_text(nd: &crate::ast::Nd) -> Option<String> {
    let mut out = String::new();
    for part in nd.kids() {
        match part.kind() {
            "string_content" => out.push_str(part.text()),
            "interpolation" => return None,
            _ => {}
        }
    }
    // The lines below the first one are indented with the code.
    let least = out
        .lines()
        .skip(1)
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.len() - l.trim_start().len())
        .min()
        .unwrap_or(0);
    let lines: Vec<&str> = out
        .lines()
        .enumerate()
        .map(|(i, l)| {
            if i == 0 {
                l.trim()
            } else {
                l.get(least..).unwrap_or("").trim_end()
            }
        })
        .collect();
    let text = lines.join("\n").trim().to_owned();
    (!text.is_empty()).then_some(text)
}

fn text_below(stmt: &crate::ast::Nd) -> Option<String> {
    let parent = stmt.parent()?;
    let kids = parent.kids();
    let at = kids.iter().position(|k| k == stmt)?;
    let next = kids.get(at + 1).filter(|k| k.is("expression_statement"))?;
    let text = next.kids().into_iter().next().filter(|k| k.is("string"))?;
    plain_text(&text)
}

pub(super) fn with_text(schema: Value, text: Option<&str>) -> Value {
    let Some(text) = text else { return schema };
    if is_unknown_schema(&schema) {
        return schema;
    }
    let mut schema = if schema.get("$ref").is_some() {
        json!({ "allOf": [schema] })
    } else {
        schema
    };
    schema["description"] = json!(text);
    schema
}

/// The name a rule for all fields gives one of them.
fn renamed(name: &str, how: &str) -> String {
    let words: Vec<&str> = name.split('_').filter(|w| !w.is_empty()).collect();
    let upper = |w: &str| {
        let mut chars = w.chars();
        chars
            .next()
            .map(|c| format!("{}{}", c.to_uppercase(), chars.as_str()))
            .unwrap_or_default()
    };
    match how {
        "to_camel" | "camel" | "camelize" | "to_lower_camel" | "to_camel_case" => words
            .iter()
            .enumerate()
            .map(|(i, w)| if i == 0 { (*w).to_owned() } else { upper(w) })
            .collect(),
        "to_pascal" | "pascal" => words.iter().map(|w| upper(w)).collect(),
        "kebab" | "to_kebab" => words.join("-"),
        "lower" => name.to_lowercase(),
        "upper" => name.to_uppercase(),
        _ => name.to_owned(),
    }
}
