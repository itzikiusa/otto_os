//! TypeScript types as schemas, and what they say about values.

use std::rc::Rc;

use serde_json::{json, Map, Value};

use super::interp::{field_name, key_text, Js};
use super::project::Target;
use crate::ast::{self, Nd};
use crate::langs::script::record::union;
use crate::langs::script::value::{Class, Func, Ty, Val};
use crate::model::{object_schema, reference, unknown_schema};

const MAX_DEPTH: u32 = 24;

type Binds = Rc<Vec<(String, Ty)>>;

impl Js {
    /// The declaration a type name stands for, and its file.
    fn type_decl(&self, name: &str, module: usize, depth: u32) -> Option<(Nd, usize)> {
        if depth > 12 {
            return None;
        }
        let module = self.module_at(module);
        if let Some(nd) = module.types.get(name) {
            return Some((nd.clone(), module.id));
        }
        let (source, other) = module.imports.get(name)?;
        match self.project.resolve(source, &module.rel) {
            Target::File(rel) => {
                let from = self.module(&rel)?;
                self.exported_type(other, from.id, depth + 1)
            }
            Target::Library(_) => None,
        }
    }

    fn exported_type(&self, name: &str, id: usize, depth: u32) -> Option<(Nd, usize)> {
        if depth > 12 {
            return None;
        }
        let module = self.module_at(id);
        if name == "default" {
            for item in module.root.kids() {
                if item.is("export_statement") && item.has_token("default") {
                    if let Some(decl) = item.field("declaration") {
                        return Some((decl, id));
                    }
                    if let Some(value) = item.field("value") {
                        return self.type_decl(value.text(), id, depth + 1);
                    }
                }
            }
        }
        if let Some(local) = module.renamed.get(name) {
            return self.type_decl(local, id, depth + 1);
        }
        if let Some(nd) = module.types.get(name) {
            return Some((nd.clone(), id));
        }
        let onward = module
            .passed_on
            .get(name)
            .map(|(s, n)| (s.clone(), n.clone()))
            .into_iter()
            .chain(module.stars.iter().map(|s| (s.clone(), name.to_owned())));
        for (source, other) in onward {
            if let Target::File(rel) = self.project.resolve(&source, &module.rel) {
                if let Some(next) = self.module(&rel) {
                    if let Some(found) = self.exported_type(&other, next.id, depth + 1) {
                        return Some(found);
                    }
                }
            }
        }
        None
    }

    /// The library a type name is imported from.
    fn type_library(&self, name: &str, module: usize) -> Option<String> {
        let module = self.module_at(module);
        let (source, _) = module.imports.get(name)?;
        match self.project.resolve(source, &module.rel) {
            Target::Library(library) => Some(library),
            Target::File(_) => None,
        }
    }

    /// The library the name of a written type comes from.
    pub fn type_source(&self, nd: &Nd, module: usize) -> Option<String> {
        let name = if nd.is("generic_type") {
            nd.field_text("name")
        } else {
            nd.text().to_owned()
        };
        self.type_library(name.split('.').next().unwrap_or(&name), module)
    }

    /// Whether a type belongs to a library or the runtime, so that the value at
    /// hand says more than the type.
    pub fn is_framework_type(
        &self,
        nd: &Nd,
        scope: &Rc<crate::langs::script::value::Scope>,
    ) -> bool {
        let name = match nd.kind() {
            "generic_type" => nd.field_text("name"),
            "type_identifier" | "nested_type_identifier" => nd.text().to_owned(),
            _ => return false,
        };
        let head = name.split('.').next().unwrap_or(&name).to_owned();
        if matches!(
            head.as_str(),
            "Promise" | "Array" | "Record" | "Partial" | "Date"
        ) {
            return false;
        }
        if self.type_decl(&head, scope.module, 0).is_some() {
            return false;
        }
        if head == "z" || head == "Static" || head == "Infer" || head == "InferType" {
            return false;
        }
        self.type_library(&head, scope.module).is_some()
            || matches!(
                head.as_str(),
                "Request" | "Response" | "Express" | "RequestHandler" | "ReadableStream"
            )
    }

    /// The class a declared type names, when it is one of the repository.
    pub fn class_of(&self, ty: &Ty) -> Option<Rc<Class>> {
        self.deeper(None, || self.class_of_in(ty))
    }

    fn class_of_in(&self, ty: &Ty) -> Option<Rc<Class>> {
        let Ty::Written { nd, module, binds } = ty else {
            return None;
        };
        let name = match nd.kind() {
            "type_identifier" => nd.text().to_owned(),
            "generic_type" => nd.field_text("name"),
            _ => return None,
        };
        if let Some((_, inner)) = binds.iter().find(|(n, _)| *n == name) {
            return self.class_of(inner);
        }
        let (decl, home) = self.type_decl(&name, *module, 0)?;
        self.class_value(&decl, home)
    }

    fn class_value(&self, decl: &Nd, home: usize) -> Option<Rc<Class>> {
        if !decl.kind().contains("class") {
            return None;
        }
        let rel = self.module_at(home).rel.clone();
        let module = self.load(&rel)?;
        let name = decl.field_text("name");
        let val = if name.is_empty() {
            module.exports.get("default")
        } else {
            module.scope.get(&name)
        };
        match val {
            Some(Val::Class(class)) => Some(class),
            _ => None,
        }
    }

    // ----- Types to schemas -----

    pub fn type_schema(&self, ty: &Ty) -> Value {
        match ty {
            Ty::Schema(schema) => (**schema).clone(),
            Ty::Written { nd, module, binds } => self.schema_at(nd, *module, binds, 0),
        }
    }

    fn schema_at(&self, nd: &Nd, module: usize, binds: &Binds, depth: u32) -> Value {
        if depth > MAX_DEPTH {
            return unknown_schema();
        }
        self.deeper(unknown_schema(), || {
            self.schema_at_in(nd, module, binds, depth)
        })
    }

    fn schema_at_in(&self, nd: &Nd, module: usize, binds: &Binds, depth: u32) -> Value {
        let deeper = |n: &Nd| self.schema_at(n, module, binds, depth + 1);
        match nd.kind() {
            "type_annotation" | "parenthesized_type" | "readonly_type" | "optional_type"
            | "rest_type" => match nd.kids().last() {
                Some(inner) => deeper(inner),
                None => unknown_schema(),
            },
            "predefined_type" => match nd.text() {
                "string" => json!({"type": "string"}),
                "number" => json!({"type": "number"}),
                "boolean" => json!({"type": "boolean"}),
                "object" => json!({"type": "object"}),
                "bigint" => json!({"type": "integer", "format": "int64"}),
                _ => unknown_schema(),
            },
            "literal_type" => literal_schema(nd),
            "template_literal_type" => json!({"type": "string"}),
            "array_type" => match nd.kids().first() {
                Some(inner) => json!({"type": "array", "items": deeper(inner)}),
                None => unknown_schema(),
            },
            "tuple_type" => {
                let items: Vec<Value> = nd.kids().iter().map(deeper).collect();
                json!({"type": "array", "items": union(items)})
            }
            "union_type" => {
                let mut parts = Vec::new();
                flatten(nd, "union_type", &mut parts);
                let schemas: Vec<Value> = parts
                    .iter()
                    .filter(|p| p.text() != "undefined")
                    .map(deeper)
                    .collect();
                union(join_booleans(schemas))
            }
            "intersection_type" => {
                let ty = written(nd, module, binds);
                let fields = self.type_fields(&ty);
                if fields.is_empty() {
                    let mut parts = Vec::new();
                    flatten(nd, "intersection_type", &mut parts);
                    json!({"allOf": parts.iter().map(deeper).collect::<Vec<_>>()})
                } else {
                    self.fields_schema(&fields, depth)
                }
            }
            "object_type" | "interface_body" => {
                let ty = written(nd, module, binds);
                let fields = self.type_fields(&ty);
                if fields.is_empty() {
                    if let Some(values) = self.index_value(nd, module, binds) {
                        return json!({
                            "type": "object",
                            "additionalProperties": self.type_schema_at(&values, depth + 1),
                        });
                    }
                }
                self.fields_schema(&fields, depth)
            }
            "type_query" => self.queried(nd, module, None),
            "lookup_type" => self.lookup(nd, module, binds, depth),
            "index_type_query" => {
                let keys: Vec<Value> = nd
                    .kids()
                    .first()
                    .map(|inner| self.type_fields(&written(inner, module, binds)))
                    .unwrap_or_default()
                    .iter()
                    .map(|(name, _, _)| json!(name))
                    .collect();
                if keys.is_empty() {
                    json!({"type": "string"})
                } else {
                    json!({"type": "string", "enum": keys})
                }
            }
            "type_identifier" | "identifier" => self.named(nd.text(), &[], module, binds, depth),
            "generic_type" => {
                let name = nd.field_text("name");
                let args: Vec<Ty> = nd
                    .field("type_arguments")
                    .map(|a| a.kids())
                    .unwrap_or_default()
                    .iter()
                    .map(|a| written(a, module, binds))
                    .collect();
                self.named(&name, &args, module, binds, depth)
            }
            "nested_type_identifier" => self.named(nd.text(), &[], module, binds, depth),
            _ => unknown_schema(),
        }
    }

    fn type_schema_at(&self, ty: &Ty, depth: u32) -> Value {
        match ty {
            Ty::Schema(schema) => (**schema).clone(),
            Ty::Written { nd, module, binds } => self.schema_at(nd, *module, binds, depth),
        }
    }

    fn fields_schema(&self, fields: &[(String, Ty, bool)], depth: u32) -> Value {
        let mut props = Vec::new();
        let mut required = Vec::new();
        for (name, ty, optional) in fields {
            let mut schema = self.type_schema_at(ty, depth + 1);
            if let Ty::Written { nd, .. } = ty {
                describe(&mut schema, nd);
            }
            props.push((name.clone(), schema));
            if !optional {
                required.push(name.clone());
            }
        }
        object_schema(props, required)
    }

    /// A type used by its name.
    fn named(&self, name: &str, args: &[Ty], module: usize, binds: &Binds, depth: u32) -> Value {
        if args.is_empty() {
            if let Some((_, ty)) = binds.iter().find(|(n, _)| n == name) {
                return self.type_schema_at(ty, depth + 1);
            }
        }
        let arg = |i: usize| match args.get(i) {
            Some(ty) => self.type_schema_at(ty, depth + 1),
            None => unknown_schema(),
        };
        if let Some((decl, home)) =
            self.type_decl(name.split('.').next().unwrap_or(name), module, 0)
        {
            if name.contains('.') && !decl.is("enum_declaration") {
                return unknown_schema();
            }
            return self.declared_schema(&decl, home, args, depth);
        }
        if let Some(schema) = self.prisma_type(name, args, module) {
            return schema;
        }
        match name.rsplit('.').next().unwrap_or(name) {
            "Array" | "ReadonlyArray" | "Set" | "Iterable" | "AsyncIterable" => {
                json!({"type": "array", "items": arg(0)})
            }
            "Promise" | "Observable" | "Awaited" | "Readonly" | "NonNullable" | "Jsonify"
            | "Serialize" | "ResponseType" | "Required" | "Partial" | "Pick" | "Omit"
                if !args.is_empty() =>
            {
                if matches!(name, "Required" | "Partial" | "Pick" | "Omit") {
                    let fields = self.utility_fields(name, args);
                    if !fields.is_empty() {
                        return self.fields_schema(&fields, depth);
                    }
                }
                arg(0)
            }
            "Record" | "Map" | "Dictionary" => {
                json!({"type": "object", "additionalProperties": arg(1)})
            }
            "Date" => json!({"type": "string", "format": "date-time"}),
            "String" => json!({"type": "string"}),
            "Number" => json!({"type": "number"}),
            "Boolean" => json!({"type": "boolean"}),
            "Buffer" | "Blob" | "File" | "ReadableStream" | "StreamableFile" | "Uint8Array"
            | "ArrayBuffer" => json!({"type": "string", "format": "binary"}),
            "UUID" => json!({"type": "string", "format": "uuid"}),
            "infer" | "output" | "input" | "Infer" | "InferType" | "InferOutput" | "InferInput"
            | "Static" | "TypeOf" | "InferRequestType"
                if !args.is_empty() =>
            {
                match &args[0] {
                    Ty::Written { nd, module, .. } => self.queried(nd, *module, Some(())),
                    Ty::Schema(schema) => (**schema).clone(),
                }
            }
            "ReturnType" if !args.is_empty() => match &args[0] {
                Ty::Written { nd, module, .. } => {
                    let func = nd
                        .kids()
                        .first()
                        .map(|n| self.value_at(n, *module))
                        .unwrap_or(Val::Nothing);
                    match &func {
                        Val::Func(func) => match self.declared_result(func) {
                            Some(val) => self.schema_of(&val),
                            None => unknown_schema(),
                        },
                        _ => unknown_schema(),
                    }
                }
                Ty::Schema(_) => unknown_schema(),
            },
            _ => unknown_schema(),
        }
    }

    /// The value an expression in a type stands for.
    fn value_at(&self, nd: &Nd, module: usize) -> Val {
        let rel = self.module_at(module).rel.clone();
        match self.load(&rel) {
            Some(module) => self.eval(nd, &module.scope),
            None => Val::opaque(Some(nd)),
        }
    }

    /// The type of a value: typeof x, or the type a schema object describes.
    fn queried(&self, nd: &Nd, module: usize, schema: Option<()>) -> Value {
        let inner = if nd.is("type_query") {
            match nd.kids().first() {
                Some(inner) => inner.clone(),
                None => return unknown_schema(),
            }
        } else {
            nd.clone()
        };
        let val = self.value_at(&inner, module);
        if schema.is_some() {
            return self
                .built_schema(&val)
                .map_or_else(unknown_schema, |(schema, _)| schema);
        }
        self.schema_of(&val)
    }

    /// T[K], most often (typeof LIST)[number].
    fn lookup(&self, nd: &Nd, module: usize, binds: &Binds, depth: u32) -> Value {
        let kids = nd.kids();
        let (Some(of), Some(key)) = (kids.first(), kids.get(1)) else {
            return unknown_schema();
        };
        let mut base = of.clone();
        while base.is("parenthesized_type") {
            match base.kids().first() {
                Some(inner) => base = inner.clone(),
                None => return unknown_schema(),
            }
        }
        if base.is("type_query") {
            let val = match base.kids().first() {
                Some(inner) => self.value_at(inner, module),
                None => return unknown_schema(),
            };
            let items: Vec<Value> = match &val {
                Val::List(items) if key.text() == "number" => {
                    items.borrow().iter().filter_map(Val::to_json).collect()
                }
                Val::Map(map) if key.is("index_type_query") => map
                    .items
                    .borrow()
                    .iter()
                    .filter_map(|(_, v)| v.to_json())
                    .collect(),
                _ => return unknown_schema(),
            };
            return enum_schema(items);
        }
        if key.text() == "number" {
            let ty = written(&base, module, binds);
            return match self.element_type(&ty, None) {
                Some(inner) => self.type_schema_at(&inner, depth + 1),
                None => unknown_schema(),
            };
        }
        let name = key_text(key.text());
        match self.member_type(&written(&base, module, binds), &name) {
            Some(ty) => self.type_schema_at(&ty, depth + 1),
            None => unknown_schema(),
        }
    }

    /// The schema of an interface, class, enum or alias, as a component.
    fn declared_schema(&self, decl: &Nd, home: usize, args: &[Ty], depth: u32) -> Value {
        if decl.kind().contains("class") {
            return match self.class_value(decl, home) {
                Some(class) => self.class_schema(&class),
                None => unknown_schema(),
            };
        }
        let name = decl.field_text("name");
        let binds = self.bound(decl, args, home);
        if decl.is("type_alias_declaration") {
            let Some(value) = decl.field("value") else {
                return unknown_schema();
            };
            let worth_a_name = matches!(
                value.kind(),
                "object_type" | "intersection_type" | "union_type"
            ) || value.is("generic_type")
                && matches!(
                    value.field_text("name").as_str(),
                    "Pick" | "Omit" | "Partial" | "Required"
                );
            if !worth_a_name {
                return self.schema_at(&value, home, &binds, depth + 1);
            }
        }
        let rel = self.module_at(home).rel.clone();
        let mut label = name.clone();
        for arg in args {
            label.push('_');
            label.push_str(&self.type_label(arg));
        }
        let identity = format!("js:{rel}#{label}");
        let owner = owner_of(&rel);
        let (component, new) = self
            .components
            .borrow_mut()
            .claim(&identity, &label, &owner);
        if new {
            let mut schema = match decl.kind() {
                "enum_declaration" => {
                    let val = match self.load(&rel) {
                        Some(module) => module.scope.get(&name).unwrap_or(Val::Nothing),
                        None => Val::Nothing,
                    };
                    enum_schema(
                        val.entries()
                            .iter()
                            .filter_map(|(_, v)| v.to_json())
                            .collect(),
                    )
                }
                "interface_declaration" => {
                    let ty = Ty::Written {
                        nd: decl.clone(),
                        module: home,
                        binds: Rc::clone(&binds),
                    };
                    let fields = self.type_fields(&ty);
                    let body = decl.field("body");
                    let index = body
                        .as_ref()
                        .and_then(|b| self.index_value(b, home, &binds));
                    let mut schema = self.fields_schema(&fields, depth);
                    if let (Some(index), Some(map)) = (index, schema.as_object_mut()) {
                        map.insert(
                            "additionalProperties".to_owned(),
                            self.type_schema_at(&index, depth + 1),
                        );
                    }
                    schema
                }
                _ => match decl.field("value") {
                    Some(value) => self.schema_at(&value, home, &binds, depth + 1),
                    None => unknown_schema(),
                },
            };
            describe(&mut schema, decl);
            self.components.borrow_mut().fill(&component, schema);
        }
        reference(&component)
    }

    /// A short name for a type argument.
    fn type_label(&self, ty: &Ty) -> String {
        self.deeper("Value".to_owned(), || self.type_label_in(ty))
    }

    fn type_label_in(&self, ty: &Ty) -> String {
        match ty {
            Ty::Written { nd, binds, .. } => {
                if let Some((_, inner)) = binds.iter().find(|(n, _)| n == nd.text()) {
                    return self.type_label(inner);
                }
                crate::model::component_name(nd.text())
            }
            Ty::Schema(schema) => schema
                .get("$ref")
                .and_then(Value::as_str)
                .and_then(|r| r.rsplit('/').next())
                .unwrap_or("Value")
                .to_owned(),
        }
    }

    /// The parameters of a declaration with what they stand for.
    fn bound(&self, decl: &Nd, args: &[Ty], home: usize) -> Binds {
        let mut out = Vec::new();
        if let Some(params) = decl.field("type_parameters") {
            for (i, param) in params.kids().iter().enumerate() {
                let name = param.field_text("name");
                let ty = args.get(i).cloned().or_else(|| {
                    let default = param.field("value")?.kids().first().cloned()?;
                    Some(Ty::Written {
                        nd: default,
                        module: home,
                        binds: Rc::new(Vec::new()),
                    })
                });
                out.push((
                    name,
                    ty.unwrap_or_else(|| Ty::Schema(Rc::new(unknown_schema()))),
                ));
            }
        }
        Rc::new(out)
    }

    // ----- Parts of types -----

    /// The type itself, with aliases, promises and the like taken away.
    fn plain(&self, ty: &Ty, depth: u32) -> Ty {
        let Ty::Written { nd, module, binds } = ty else {
            return ty.clone();
        };
        if depth > 16 {
            return ty.clone();
        }
        let next = |nd: &Nd| self.plain(&written(nd, *module, binds), depth + 1);
        match nd.kind() {
            "type_annotation" | "parenthesized_type" | "readonly_type" | "optional_type" => {
                match nd.kids().last() {
                    Some(inner) => next(inner),
                    None => ty.clone(),
                }
            }
            "union_type" => {
                let mut parts = Vec::new();
                flatten(nd, "union_type", &mut parts);
                parts.retain(|p| !matches!(p.text(), "undefined" | "null"));
                match parts.as_slice() {
                    [one] => next(one),
                    _ => ty.clone(),
                }
            }
            "type_identifier" | "generic_type" => {
                let name = if nd.is("generic_type") {
                    nd.field_text("name")
                } else {
                    nd.text().to_owned()
                };
                if nd.is("type_identifier") {
                    if let Some((_, inner)) = binds.iter().find(|(n, _)| *n == name) {
                        return self.plain(inner, depth + 1);
                    }
                }
                let args: Vec<Nd> = nd
                    .field("type_arguments")
                    .map(|a| a.kids())
                    .unwrap_or_default();
                if let Some((decl, home)) = self.type_decl(&name, *module, 0) {
                    if decl.is("type_alias_declaration") {
                        let given: Vec<Ty> =
                            args.iter().map(|a| written(a, *module, binds)).collect();
                        if let Some(value) = decl.field("value") {
                            let inner = Ty::Written {
                                nd: value,
                                module: home,
                                binds: self.bound(&decl, &given, home),
                            };
                            return self.plain(&inner, depth + 1);
                        }
                    }
                    return ty.clone();
                }
                match name.rsplit('.').next().unwrap_or(&name) {
                    "Promise" | "Observable" | "Awaited" | "Readonly" | "NonNullable" => {
                        match args.first() {
                            Some(inner) => next(inner),
                            None => ty.clone(),
                        }
                    }
                    "infer" | "Static" | "Infer" | "InferType" | "InferOutput" | "output" => {
                        Ty::Schema(Rc::new(self.type_schema(ty)))
                    }
                    _ => ty.clone(),
                }
            }
            "type_query" | "lookup_type" => Ty::Schema(Rc::new(self.type_schema(ty))),
            _ => ty.clone(),
        }
    }

    /// Follow a reference to a component.
    pub fn settled(&self, schema: &Value) -> Value {
        let mut at = schema.clone();
        for _ in 0..8 {
            let Some(name) = at
                .get("$ref")
                .and_then(Value::as_str)
                .and_then(|r| r.strip_prefix("#/components/schemas/"))
                .map(str::to_owned)
            else {
                break;
            };
            match self.components.borrow().schemas.get(&name) {
                Some(found) => at = found.clone(),
                None => break,
            }
        }
        at
    }

    /// The properties of an object type: name, type, whether it may be absent.
    pub fn type_fields(&self, ty: &Ty) -> Vec<(String, Ty, bool)> {
        self.deeper(Vec::new(), || self.type_fields_in(ty))
    }

    fn type_fields_in(&self, ty: &Ty) -> Vec<(String, Ty, bool)> {
        let ty = self.plain(ty, 0);
        match &ty {
            Ty::Schema(schema) => {
                let schema = self.settled(schema);
                let required: Vec<&str> = schema
                    .get("required")
                    .and_then(Value::as_array)
                    .map(|a| a.iter().filter_map(Value::as_str).collect())
                    .unwrap_or_default();
                schema
                    .get("properties")
                    .and_then(Value::as_object)
                    .map(|props| {
                        props
                            .iter()
                            .map(|(name, schema)| {
                                (
                                    name.clone(),
                                    Ty::Schema(Rc::new(schema.clone())),
                                    !required.contains(&name.as_str()),
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default()
            }
            Ty::Written { nd, module, binds } => self.written_fields(nd, *module, binds),
        }
    }

    fn written_fields(&self, nd: &Nd, module: usize, binds: &Binds) -> Vec<(String, Ty, bool)> {
        let mut out: Vec<(String, Ty, bool)> = Vec::new();
        let mut add = |field: (String, Ty, bool)| {
            if let Some(known) = out.iter_mut().find(|f| f.0 == field.0) {
                *known = field;
            } else {
                out.push(field);
            }
        };
        match nd.kind() {
            "object_type" | "interface_body" => {
                for item in nd.kids() {
                    if !item.is("property_signature") {
                        continue;
                    }
                    let Some(ty) = item.field("type") else {
                        continue;
                    };
                    if ty.kids().first().is_some_and(|t| t.is("function_type")) {
                        continue;
                    }
                    let optional = item.has_token("?") || may_be_undefined(&ty);
                    add((
                        key_text(&item.field_text("name")),
                        written(&ty, module, binds),
                        optional,
                    ));
                }
            }
            "interface_declaration" => {
                for clause in nd.kids().iter().filter(|k| k.is("extends_type_clause")) {
                    for base in clause.kids() {
                        for field in self.type_fields(&written(&base, module, binds)) {
                            add(field);
                        }
                    }
                }
                if let Some(body) = nd.field("body") {
                    for field in self.written_fields(&body, module, binds) {
                        add(field);
                    }
                }
            }
            "intersection_type" => {
                let mut parts = Vec::new();
                flatten(nd, "intersection_type", &mut parts);
                for part in parts {
                    for field in self.type_fields(&written(&part, module, binds)) {
                        add(field);
                    }
                }
            }
            "type_identifier" | "generic_type" => {
                let name = if nd.is("generic_type") {
                    nd.field_text("name")
                } else {
                    nd.text().to_owned()
                };
                let args: Vec<Ty> = nd
                    .field("type_arguments")
                    .map(|a| a.kids())
                    .unwrap_or_default()
                    .iter()
                    .map(|a| written(a, module, binds))
                    .collect();
                match self.type_decl(&name, module, 0) {
                    Some((decl, home)) if decl.kind().contains("class") => {
                        if let Some(class) = self.class_value(&decl, home) {
                            for (name, schema, required) in self.class_fields(&class) {
                                add((name, Ty::Schema(Rc::new(schema)), !required));
                            }
                        }
                    }
                    Some((decl, home)) if decl.is("interface_declaration") => {
                        let inner = self.bound(&decl, &args, home);
                        return self.written_fields(&decl, home, &inner);
                    }
                    Some(_) => {}
                    None => return self.utility_fields(&name, &args),
                }
            }
            _ => {}
        }
        out
    }

    /// Partial, Required, Pick and Omit.
    fn utility_fields(&self, name: &str, args: &[Ty]) -> Vec<(String, Ty, bool)> {
        let Some(of) = args.first() else {
            return Vec::new();
        };
        let fields = self.type_fields(of);
        let keys = || -> Vec<String> {
            let Some(keys) = args.get(1) else {
                return Vec::new();
            };
            let schema = self.settled(&self.type_schema(keys));
            schema
                .get("enum")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()
        };
        match name {
            "Partial" => fields.into_iter().map(|(n, t, _)| (n, t, true)).collect(),
            "Required" => fields.into_iter().map(|(n, t, _)| (n, t, false)).collect(),
            "Pick" => {
                let keys = keys();
                fields.into_iter().filter(|f| keys.contains(&f.0)).collect()
            }
            "Omit" => {
                let keys = keys();
                fields
                    .into_iter()
                    .filter(|f| !keys.contains(&f.0))
                    .collect()
            }
            _ => Vec::new(),
        }
    }

    /// The value type of an object that may have any key.
    fn index_value(&self, body: &Nd, module: usize, binds: &Binds) -> Option<Ty> {
        let index = body.kid("index_signature")?;
        let ty = index.field("type")?;
        Some(written(&ty, module, binds))
    }

    pub fn member_type(&self, ty: &Ty, name: &str) -> Option<Ty> {
        let fields = self.type_fields(ty);
        if let Some((_, ty, _)) = fields.into_iter().find(|(n, _, _)| n == name) {
            return Some(ty);
        }
        if name == "length" {
            return Some(Ty::Schema(Rc::new(json!({"type": "number"}))));
        }
        // A property of a class that is not part of its data, such as a service.
        let class = self.class_of(&self.plain(ty, 0))?;
        for class in class.line_up() {
            let body = class.nd.field("body")?;
            for item in body.kids() {
                if matches!(item.kind(), "public_field_definition" | "field_definition")
                    && field_name(&item) == name
                {
                    let ty = item.field("type")?;
                    return Some(written(&ty, class.module, &Rc::new(Vec::new())));
                }
            }
            if let Some(ctor) = class.method("constructor") {
                for param in self.params_of(&ctor.nd) {
                    if param.property && param.pattern.text() == name {
                        return Some(written(&param.ty?, class.module, &Rc::new(Vec::new())));
                    }
                }
            }
        }
        None
    }

    pub fn element_type(&self, ty: &Ty, index: Option<usize>) -> Option<Ty> {
        match self.plain(ty, 0) {
            Ty::Schema(schema) => {
                let schema = self.settled(&schema);
                schema
                    .get("items")
                    .map(|items| Ty::Schema(Rc::new(items.clone())))
            }
            Ty::Written { nd, module, binds } => match nd.kind() {
                "array_type" => Some(written(nd.kids().first()?, module, &binds)),
                "tuple_type" => {
                    let kids = nd.kids();
                    Some(written(kids.get(index.unwrap_or(0))?, module, &binds))
                }
                "generic_type"
                    if matches!(
                        nd.field_text("name").as_str(),
                        "Array" | "ReadonlyArray" | "Set" | "Iterable"
                    ) =>
                {
                    let args = nd.field("type_arguments")?;
                    Some(written(args.kids().first()?, module, &binds))
                }
                _ => None,
            },
        }
    }

    /// The class or interface member a method call on a typed value leads to.
    fn signature(&self, ty: &Ty, name: &str) -> Option<(Nd, usize, Binds)> {
        let Ty::Written { nd, module, binds } = self.plain(ty, 0) else {
            return None;
        };
        let head = match nd.kind() {
            "type_identifier" => nd.text().to_owned(),
            "generic_type" => nd.field_text("name"),
            _ => return None,
        };
        let (decl, home) = self.type_decl(&head, module, 0)?;
        if !decl.is("interface_declaration") {
            return None;
        }
        let args: Vec<Ty> = nd
            .field("type_arguments")
            .map(|a| a.kids())
            .unwrap_or_default()
            .iter()
            .map(|a| written(a, module, &binds))
            .collect();
        let inner = self.bound(&decl, &args, home);
        let body = decl.field("body")?;
        for item in body.kids() {
            if key_text(&item.field_text("name")) != name {
                continue;
            }
            if item.is("method_signature") {
                return Some((item.field("return_type")?, home, inner));
            }
            if item.is("property_signature") {
                let ty = item.field("type")?.kids().first().cloned()?;
                if ty.is("function_type") {
                    return Some((ty.field("return_type")?, home, inner));
                }
            }
        }
        None
    }

    /// Call a method of a value of which only the type is known.
    pub fn typed_method(
        &self,
        owner: &Val,
        ty: &Ty,
        name: &str,
        args: &[Val],
        at: Option<&Nd>,
    ) -> Option<Val> {
        if let Some(class) = self.class_of(&self.plain(ty, 0)) {
            if let Some(func) = class.find_method(name) {
                return Some(self.call_func(&func, args.to_vec(), Some(owner.clone()), at));
            }
        }
        if let Some((result, module, binds)) = self.signature(ty, name) {
            self.outside(args);
            return Some(Val::typed(written(&result, module, &binds), at));
        }
        let element = self.element_type(ty, None)?;
        let item = || Val::typed(element.clone(), at);
        let run = args.first().filter(|a| a.is_callable());
        Some(match name {
            "flatMap" if run.is_some() => {
                let run = run?;
                Val::list(self.spread(&self.call_val(run, vec![item()], at)))
            }
            "map" | "flatMap" => Val::list(vec![self.call_val(run?, vec![item()], at)]),
            "forEach" => {
                if let Some(run) = run {
                    self.call_val(run, vec![item()], at);
                }
                Val::Nothing
            }
            "find" | "at" | "pop" | "shift" => item(),
            "filter" | "slice" | "sort" | "reverse" | "concat" | "toSorted" => owner.clone(),
            "some" | "every" | "includes" => Js::boolean(),
            "join" => Val::shaped(json!({"type": "string"})),
            _ => return None,
        })
    }

    /// The declared result of a function, as a value of that type.
    pub fn declared_result(&self, func: &Rc<Func>) -> Option<Val> {
        let annotation = func.nd.field("return_type")?;
        let nd = annotation.kids().first().cloned()?;
        let ty = Ty::Written {
            nd: nd.clone(),
            module: func.module,
            binds: Rc::new(Vec::new()),
        };
        let Ty::Written { nd: inner, .. } = self.plain(&ty, 0) else {
            return Some(Val::typed(self.plain(&ty, 0), Some(&nd)));
        };
        let text = inner.text().trim().to_owned();
        if matches!(
            text.as_str(),
            "any" | "unknown" | "void" | "never" | "undefined" | "object"
        ) || inner.is("function_type")
            || self.is_framework_type(&inner, &func.scope)
        {
            return None;
        }
        // A generic function says nothing about its result here.
        if let Some(params) = func.nd.field("type_parameters") {
            if params.kids().iter().any(|p| {
                let name = p.field_text("name");
                inner.text() == name
                    || inner
                        .all("type_identifier")
                        .iter()
                        .any(|t| t.text() == name)
            }) {
                return None;
            }
        }
        Some(Val::typed(ty, Some(&nd)))
    }
}

fn written(nd: &Nd, module: usize, binds: &Binds) -> Ty {
    Ty::Written {
        nd: nd.clone(),
        module,
        binds: Rc::clone(binds),
    }
}

/// The members of nested unions or intersections.
fn flatten(nd: &Nd, kind: &str, out: &mut Vec<Nd>) {
    if crate::langs::script::out_of_stack() {
        out.push(nd.clone());
        return;
    }
    for kid in nd.kids() {
        if kid.is(kind) {
            flatten(&kid, kind, out);
        } else {
            out.push(kid);
        }
    }
}

fn may_be_undefined(annotation: &Nd) -> bool {
    annotation.kids().first().is_some_and(|t| {
        let mut parts = Vec::new();
        if t.is("union_type") {
            flatten(t, "union_type", &mut parts);
        }
        parts.iter().any(|p| p.text() == "undefined")
    })
}

fn literal_schema(nd: &Nd) -> Value {
    let Some(inner) = nd.kids().first().cloned() else {
        // null and undefined have no named child in some grammar versions.
        return match nd.text() {
            "null" => json!({"nullable": true}),
            "true" | "false" => json!({"type": "boolean"}),
            _ => unknown_schema(),
        };
    };
    match inner.kind() {
        "string" => json!({
            "type": "string",
            "enum": [ast::string_value(&inner).unwrap_or_default()],
        }),
        "number" | "unary_expression" => match inner.text().parse::<f64>() {
            Ok(n) if n.fract() == 0.0 => json!({"type": "integer", "enum": [n as i64]}),
            Ok(n) => json!({"type": "number", "enum": [n]}),
            Err(_) => json!({"type": "number"}),
        },
        "true" | "false" => json!({"type": "boolean", "enum": [inner.text() == "true"]}),
        "null" => json!({"nullable": true}),
        _ => unknown_schema(),
    }
}

/// true | false is a boolean.
fn join_booleans(schemas: Vec<Value>) -> Vec<Value> {
    let count = schemas
        .iter()
        .filter(|s| s.get("type") == Some(&json!("boolean")) && s.get("enum").is_some())
        .count();
    if count < 2 {
        return schemas;
    }
    let mut out: Vec<Value> = schemas
        .into_iter()
        .filter(|s| s.get("type") != Some(&json!("boolean")))
        .collect();
    out.push(json!({"type": "boolean"}));
    out
}

pub(super) fn enum_schema(items: Vec<Value>) -> Value {
    if items.is_empty() {
        return unknown_schema();
    }
    let kind = if items.iter().all(Value::is_string) {
        "string"
    } else if items.iter().all(Value::is_i64) {
        "integer"
    } else if items.iter().all(Value::is_number) {
        "number"
    } else {
        return json!({"enum": items});
    };
    json!({"type": kind, "enum": items})
}

/// Take over the comment above a declaration.
fn describe(schema: &mut Value, nd: &Nd) {
    let mut at = nd.clone();
    // The comment stands above the property, not above its type.
    while at.is("type_annotation") {
        match at.parent() {
            Some(up) => at = up,
            None => return,
        }
    }
    if !matches!(
        at.kind(),
        "property_signature"
            | "interface_declaration"
            | "type_alias_declaration"
            | "enum_declaration"
            | "public_field_definition"
    ) {
        return;
    }
    if let (Some(doc), Some(map)) = (at.doc(), schema.as_object_mut()) {
        // Nothing may stand beside a reference in OpenAPI 3.0.
        if !map.contains_key("$ref") && !map.contains_key("description") {
            let first = doc
                .lines()
                .take_while(|l| !l.trim_start().starts_with('@'))
                .collect::<Vec<_>>()
                .join("\n");
            if !first.trim().is_empty() {
                map.insert("description".to_owned(), json!(first.trim()));
            }
        }
    }
}

/// What tells two types of the same name apart: the name of the file.
pub(super) fn owner_of(rel: &str) -> String {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    let stem = name.split('.').next().unwrap_or(name);
    if stem == "index" {
        crate::langs::script::dir_of(rel)
            .rsplit('/')
            .next()
            .unwrap_or("index")
            .to_owned()
    } else {
        stem.to_owned()
    }
}

pub(super) fn merge_into(schema: &mut Value, more: Map<String, Value>) {
    if schema.get("$ref").is_some() {
        if more.is_empty() {
            return;
        }
        let inner = schema.clone();
        *schema = json!({ "allOf": [inner] });
    }
    if let Some(map) = schema.as_object_mut() {
        for (key, val) in more {
            map.insert(key, val);
        }
    }
}
