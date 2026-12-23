//! What the common database libraries return: Prisma by its schema file,
//! TypeORM, Sequelize and Mongoose by their classes and schemas, Drizzle by its
//! tables. Everything else that is read from a database stays unknown.

use std::collections::BTreeMap;
use std::rc::Rc;

use serde_json::{json, Value};

use super::interp::Js;
use crate::ast::Nd;
use crate::langs::script::value::{Class, Ty, Val};
use crate::langs::script::Sources;
use crate::model::{is_unknown_schema, object_schema, reference, unknown_schema};

/// A field of a Prisma model.
#[derive(Debug, Clone, PartialEq)]
struct Field {
    name: String,
    /// Int, DateTime, or the name of an enum or a model.
    kind: String,
    list: bool,
    optional: bool,
}

/// The data models of the Prisma schema files of the repository.
#[derive(Default)]
pub(super) struct Stored {
    models: BTreeMap<String, Vec<Field>>,
    enums: BTreeMap<String, Vec<String>>,
}

impl Stored {
    pub fn read(sources: &Sources) -> Self {
        let mut out = Stored::default();
        for (rel, text) in &sources.texts {
            if rel.ends_with(".prisma") {
                out.take(text);
            }
        }
        out
    }

    fn take(&mut self, text: &str) {
        let mut lines = text
            .lines()
            .map(|l| l.split("//").next().unwrap_or("").trim());
        while let Some(line) = lines.next() {
            let mut words = line.trim_end_matches('{').split_whitespace();
            let (Some(what), Some(name)) = (words.next(), words.next()) else {
                continue;
            };
            if !line.ends_with('{') || !matches!(what, "model" | "type" | "view" | "enum") {
                continue;
            }
            let body: Vec<&str> = lines.by_ref().take_while(|l| !l.starts_with('}')).collect();
            let inside = body
                .iter()
                .filter(|l| !l.is_empty() && !l.starts_with("@@"));
            if what == "enum" {
                let words = inside
                    .filter_map(|l| l.split_whitespace().next())
                    .map(str::to_owned)
                    .collect();
                self.enums.insert(name.to_owned(), words);
                continue;
            }
            let mut fields = Vec::new();
            for line in inside {
                let mut words = line.split_whitespace();
                let (Some(field), Some(kind)) = (words.next(), words.next()) else {
                    continue;
                };
                if line.split_whitespace().any(|w| w == "@ignore") {
                    continue;
                }
                fields.push(Field {
                    name: field.to_owned(),
                    kind: kind.trim_end_matches(['?', '[', ']']).to_owned(),
                    list: kind.contains("[]"),
                    optional: kind.ends_with('?'),
                });
            }
            self.models.insert(name.to_owned(), fields);
        }
    }

    /// The model behind prisma.userProfile.
    fn by_member(&self, name: &str) -> Option<&String> {
        self.models.keys().find(|m| {
            let mut chars = m.chars();
            let first = chars
                .next()
                .map(|c| c.to_lowercase().collect::<String>())
                .unwrap_or_default();
            name.strip_prefix(&first)
                .is_some_and(|rest| rest == chars.as_str())
        })
    }
}

/// Words that sort, narrow or run a query and leave its rows as they are.
fn same_rows(name: &str) -> bool {
    matches!(
        name,
        "where"
            | "orderBy"
            | "limit"
            | "offset"
            | "groupBy"
            | "having"
            | "for"
            | "execute"
            | "$dynamic"
            | "exec"
            | "lean"
            | "sort"
            | "skip"
            | "orFail"
            | "session"
            | "hint"
            | "$withCache"
            | "cache"
    )
}

fn list_of(one: Value) -> Value {
    json!({"type": "array", "items": one})
}

fn integer() -> Value {
    json!({"type": "integer"})
}

fn or_null(schema: Value) -> Val {
    Val::one_of(vec![Val::shaped(schema), Val::Null])
}

impl Js {
    /// Whether an object that a library made has a model of this name.
    pub fn is_stored(&self, name: &str) -> bool {
        self.stored.by_member(name).is_some()
    }

    /// A call that reads or writes rows of a model that is known.
    pub fn stored_call(&self, callee: &Val, args: &[Val], at: Option<&Nd>) -> Option<Val> {
        let (of, name) = callee.as_member()?;
        if name == "$transaction" {
            return match args.first()? {
                Val::Func(run) => Some(self.call_func(run, vec![of.clone()], None, at)),
                list @ Val::List(_) => Some(list.clone()),
                _ => None,
            };
        }
        if let Some(Ty::Schema(schema)) = of.as_sym().and_then(|s| s.ty.as_ref()) {
            let rows = same_rows(name) || name == "populate" && !args.is_empty();
            if rows && schema.get("type").is_some() | schema.get("$ref").is_some() {
                self.outside(args);
                return Some(of.clone());
            }
            if name.ends_with("Join") && schema.get("type") == Some(&json!("array")) {
                // Rows of all columns are grouped by table after a join.
                let named = schema
                    .get("items")
                    .and_then(|i| i.get("x-picked"))
                    .is_some();
                return Some(if named {
                    of.clone()
                } else {
                    Val::shaped(list_of(unknown_schema()))
                });
            }
        }
        let found = self
            .prisma_call(of, name, args)
            .or_else(|| self.repository_call(of, name, args))
            .or_else(|| self.document_call(of, name))
            .or_else(|| self.drizzle_call(of, name, args))?;
        self.outside(args);
        Some(found)
    }

    // ----- Prisma -----

    fn prisma_call(&self, of: &Val, name: &str, args: &[Val]) -> Option<Val> {
        let (_, member) = of.as_member()?;
        let model = self.stored.by_member(member)?;
        let one = || self.prisma_rows(model, args.first(), 0);
        Some(match name {
            "findMany" | "createManyAndReturn" | "updateManyAndReturn" => {
                Val::shaped(list_of(one()))
            }
            "findUnique" | "findFirst" => or_null(one()),
            "findUniqueOrThrow" | "findFirstOrThrow" | "create" | "update" | "upsert"
            | "delete" => Val::shaped(one()),
            "createMany" | "updateMany" | "deleteMany" => Val::shaped(object_schema(
                vec![("count".to_owned(), integer())],
                vec!["count".to_owned()],
            )),
            "count" if args.first().and_then(|a| a.entry("select")).is_none() => {
                Val::shaped(integer())
            }
            "count" | "aggregate" | "groupBy" => Val::shaped(unknown_schema()),
            _ => return None,
        })
    }

    /// The fields that select, include and omit leave.
    fn prisma_rows(&self, model: &str, options: Option<&Val>, depth: u32) -> Value {
        let Some(options) = options.filter(|o| !o.is_nothing()) else {
            return self.prisma_model(model);
        };
        if !matches!(options, Val::Map(_)) {
            return unknown_schema();
        }
        let part = |key: &str| options.entry(key).filter(|v| !v.is_nothing());
        let (select, include, omit) = (part("select"), part("include"), part("omit"));
        if select.is_none() && include.is_none() && omit.is_none() {
            return self.prisma_model(model);
        }
        if [&select, &include, &omit]
            .iter()
            .any(|p| p.as_ref().is_some_and(|v| !matches!(v, Val::Map(_))))
            || depth > 6
        {
            return unknown_schema();
        }
        let Some(fields) = self.stored.models.get(model) else {
            return unknown_schema();
        };
        let mut out: Vec<(String, Value)> = Vec::new();
        let wanted = |set: &Option<Val>, name: &str| {
            set.as_ref()
                .and_then(|s| s.entry(name))
                .filter(|v| v.truthy() != Some(false))
        };
        for field in fields {
            let relation = self.stored.models.contains_key(&field.kind);
            let picked = match &select {
                Some(_) => wanted(&select, &field.name),
                None if relation => wanted(&include, &field.name),
                None if wanted(&omit, &field.name).is_some() => None,
                None => Some(Val::Bool(true)),
            };
            let Some(picked) = picked else { continue };
            let schema = if relation {
                let inner = Some(&picked).filter(|p| matches!(p, Val::Map(_)));
                self.in_field(field, self.prisma_rows(&field.kind, inner, depth + 1))
            } else {
                self.prisma_field(field)
            };
            out.push((field.name.clone(), schema));
        }
        if let Some(count) = wanted(&select, "_count").or_else(|| wanted(&include, "_count")) {
            let named = count
                .entry("select")
                .map(|s| s.entries())
                .unwrap_or_default();
            let of: Vec<String> = if named.is_empty() {
                fields
                    .iter()
                    .filter(|f| f.list && self.stored.models.contains_key(&f.kind))
                    .map(|f| f.name.clone())
                    .collect()
            } else {
                named.into_iter().map(|(k, _)| k).collect()
            };
            let props = of.iter().map(|n| (n.clone(), integer())).collect();
            out.push(("_count".to_owned(), object_schema(props, of)));
        }
        let needed = out.iter().map(|(n, _)| n.clone()).collect();
        object_schema(out, needed)
    }

    /// The model with the columns of its own.
    fn prisma_model(&self, model: &str) -> Value {
        let Some(fields) = self.stored.models.get(model) else {
            return unknown_schema();
        };
        let claimed =
            self.components
                .borrow_mut()
                .claim(&format!("prisma:{model}"), model, "prisma");
        if claimed.1 {
            let own: Vec<&Field> = fields.iter().filter(|f| !self.is_relation(f)).collect();
            let props = own
                .iter()
                .map(|f| (f.name.clone(), self.prisma_field(f)))
                .collect();
            let schema = object_schema(props, own.iter().map(|f| f.name.clone()).collect());
            self.components.borrow_mut().fill(&claimed.0, schema);
        }
        reference(&claimed.0)
    }

    fn is_relation(&self, field: &Field) -> bool {
        self.stored.models.contains_key(&field.kind)
    }

    fn prisma_field(&self, field: &Field) -> Value {
        let one = match field.kind.as_str() {
            "String" => json!({"type": "string"}),
            "Int" => integer(),
            "BigInt" => json!({"type": "integer", "format": "int64"}),
            "Float" => json!({"type": "number"}),
            "Decimal" => json!({"type": "string", "format": "decimal"}),
            "Boolean" => json!({"type": "boolean"}),
            "DateTime" => json!({"type": "string", "format": "date-time"}),
            kind => match self.stored.enums.get(kind) {
                Some(words) => json!({"type": "string", "enum": words}),
                None => unknown_schema(),
            },
        };
        self.in_field(field, one)
    }

    fn in_field(&self, field: &Field, one: Value) -> Value {
        if field.list {
            return list_of(one);
        }
        if field.optional && !is_unknown_schema(&one) {
            return self.schema_of(&or_null(one));
        }
        one
    }

    /// User and Prisma.UserGetPayload<{...}> of the generated client.
    pub fn prisma_type(&self, name: &str, args: &[Ty], module: usize) -> Option<Value> {
        if self.stored.models.is_empty() && self.stored.enums.is_empty() {
            return None;
        }
        let head = name.split('.').next().unwrap_or(name);
        if !self.module_at(module).imports.contains_key(head) {
            return None;
        }
        let word = name.rsplit('.').next().unwrap_or(name);
        if let Some(words) = self.stored.enums.get(word) {
            return Some(json!({"type": "string", "enum": words}));
        }
        if self.stored.models.contains_key(word) {
            return Some(self.prisma_model(word));
        }
        let model = word
            .strip_suffix("GetPayload")
            .filter(|m| self.stored.models.contains_key(*m))?;
        let Some(Ty::Written { nd, .. }) = args.first() else {
            return Some(unknown_schema());
        };
        Some(match written_options(nd) {
            Some(options) => self.prisma_rows(model, Some(&options), 0),
            None => unknown_schema(),
        })
    }

    // ----- Classes and documents -----

    /// repository.find() of TypeORM and MikroORM, and Model<Cat> of Mongoose.
    fn repository_call(&self, of: &Val, name: &str, args: &[Val]) -> Option<Val> {
        // manager.find(User, ...), dataSource.getRepository(User).find()
        if let Some(Val::Class(class)) = args.first() {
            if self.is_entity(class) && name != "getRepository" {
                return self.entity_call(class, name, args.get(1));
            }
        }
        if let Some((made, made_args, _)) = of.as_call() {
            if made
                .as_member()
                .is_some_and(|(_, n)| matches!(n, "getRepository" | "getCustomRepository"))
            {
                if let Some(Val::Class(class)) = made_args.first() {
                    return self.entity_call(class, name, args.first());
                }
            }
        }
        let Ty::Written { nd, module, binds } = of.as_sym()?.ty.as_ref()? else {
            return None;
        };
        let (holder, library) = (nd.field_text("name"), self.type_source(nd, *module));
        let known = matches!(
            (library.as_deref()?, holder.rsplit('.').next()?),
            (
                "typeorm"
                    | "@mikro-orm/core"
                    | "@mikro-orm/postgresql"
                    | "@mikro-orm/mysql"
                    | "@mikro-orm/knex",
                "Repository" | "EntityRepository" | "TreeRepository" | "MongoRepository"
            ) | ("mongoose", "Model" | "PaginateModel")
        );
        let ty = nd
            .field("type_arguments")
            .filter(|_| known)?
            .kids()
            .into_iter()
            .next()?;
        let of = Ty::Written {
            nd: ty,
            module: *module,
            binds: Rc::clone(binds),
        };
        rows_of(name, self.type_schema(&of), args.first())
    }

    fn is_entity(&self, class: &Rc<Class>) -> bool {
        let marked = class.decorators.iter().any(|(d, _)| {
            d.as_call()
                .and_then(|(of, _, _)| of.ext_name())
                .is_some_and(|(_, n)| matches!(n.as_str(), "Entity" | "Table" | "ViewEntity"))
        });
        marked
            || class.outside_bases().iter().any(|(pkg, n)| {
                matches!(
                    (pkg.as_str(), n.as_str()),
                    ("typeorm", "BaseEntity") | ("sequelize-typescript" | "sequelize", "Model")
                )
            })
    }

    /// User.find() of an entity class.
    pub fn entity_call(&self, class: &Rc<Class>, name: &str, options: Option<&Val>) -> Option<Val> {
        if !self.is_entity(class) {
            return None;
        }
        rows_of(name, self.class_schema(class), options)
    }

    /// Cat.find() where Cat = mongoose.model('Cat', schema).
    fn document_call(&self, of: &Val, name: &str) -> Option<Val> {
        let (made, args, _) = of.as_call()?;
        let (pkg, word) = made.ext_name()?;
        if pkg != "mongoose" || !word.ends_with("model") {
            return None;
        }
        let (made, parts, _) = args.get(1)?.as_call()?;
        if !made.ext_name()?.1.ends_with("Schema") {
            return None;
        }
        let mut whole = self.document_schema(parts.first()?, 0);
        let stamps = parts
            .get(1)
            .and_then(|o| o.entry("timestamps"))
            .is_some_and(|t| t.truthy() != Some(false));
        let extra = [("_id", json!({"type": "string"})), ("__v", integer())]
            .into_iter()
            .chain(
                ["createdAt", "updatedAt"]
                    .map(|n| (n, json!({"type": "string", "format": "date-time"})))
                    .into_iter()
                    .filter(|_| stamps),
            );
        for (key, schema) in extra {
            if whole["properties"].get(key).is_none() {
                whole["properties"][key] = schema;
            }
        }
        rows_of(name, whole, None)
    }

    /// { name: String, age: { type: Number, required: true }, tags: [String] }
    fn document_schema(&self, fields: &Val, depth: u32) -> Value {
        let mut props = Vec::new();
        let mut needed = Vec::new();
        for (name, val) in fields.entries() {
            if val
                .entry("required")
                .is_some_and(|r| r.truthy() != Some(false))
            {
                needed.push(name.clone());
            }
            props.push((name, self.document_field(&val, depth)));
        }
        object_schema(props, needed)
    }

    fn document_field(&self, val: &Val, depth: u32) -> Value {
        if depth > 6 {
            return unknown_schema();
        }
        if let Val::List(items) = val {
            let one = items
                .borrow()
                .first()
                .map_or_else(unknown_schema, |v| self.document_field(v, depth + 1));
            return list_of(one);
        }
        if let Val::Map(_) = val {
            let Some(kind) = val.entry("type") else {
                return self.document_schema(val, depth + 1);
            };
            let mut schema = self.document_field(&kind, depth + 1);
            if let Some(words) = val
                .entry("enum")
                .and_then(|e| e.entry("values").or(Some(e)))
            {
                let words: Vec<Value> = match &words {
                    Val::List(_) => words.items(),
                    other => other.entries().into_iter().map(|(_, v)| v).collect(),
                }
                .iter()
                .filter_map(Val::to_json)
                .collect();
                if !words.is_empty() {
                    schema["enum"] = json!(words);
                }
            }
            return schema;
        }
        if let Some((_, parts, _)) = val
            .as_call()
            .filter(|(of, ..)| of.ext_name().is_some_and(|(_, n)| n.ends_with("Schema")))
        {
            return parts
                .first()
                .map_or_else(unknown_schema, |p| self.document_schema(p, depth + 1));
        }
        match val
            .ext_name()
            .map(|(_, n)| n.rsplit('.').next().unwrap_or("").to_owned())
            .as_deref()
        {
            Some("String" | "ObjectId" | "UUID") => json!({"type": "string"}),
            Some("Number") => json!({"type": "number"}),
            Some("Boolean") => json!({"type": "boolean"}),
            Some("Date") => json!({"type": "string", "format": "date-time"}),
            _ => unknown_schema(),
        }
    }

    // ----- Drizzle -----

    fn drizzle_call(&self, of: &Val, name: &str, args: &[Val]) -> Option<Val> {
        match name {
            // db.select().from(users), db.select({ id: users.id }).from(users)
            "from" => {
                let (made, picked, _) = of.as_call()?;
                let (_, word) = made.as_member()?;
                if !matches!(word, "select" | "selectDistinct") {
                    return None;
                }
                let one = match picked.first() {
                    Some(fields) => self.picked_columns(fields),
                    None => self.drizzle_table(args.first()?)?,
                };
                Some(Val::shaped(list_of(one)))
            }
            // db.insert(users).values(user).returning()
            "returning" => {
                let mut at = of.clone();
                loop {
                    let next = {
                        let (made, given, _) = at.as_call()?;
                        let (inner, word) = made.as_member()?;
                        if matches!(word, "insert" | "update" | "delete") {
                            let one = match args.first() {
                                Some(fields) => self.picked_columns(fields),
                                None => self.drizzle_table(given.first()?)?,
                            };
                            return Some(Val::shaped(list_of(one)));
                        }
                        inner.clone()
                    };
                    at = next;
                }
            }
            // db.query.users.findMany()
            "findMany" | "findFirst" => {
                let (inner, table) = of.as_member()?;
                if inner.as_member()?.1 != "query" {
                    return None;
                }
                let modules = self.modules.borrow().clone();
                let found = modules.iter().find_map(|m| {
                    m.scope
                        .get(table)
                        .filter(|v| self.drizzle_table(v).is_some())
                })?;
                let plain = args.first().is_none_or(|o| {
                    o.entry("columns").is_none()
                        && o.entry("with").is_none()
                        && o.entry("extras").is_none()
                });
                let one = if plain {
                    self.drizzle_table(&found)?
                } else {
                    unknown_schema()
                };
                Some(if name == "findMany" {
                    Val::shaped(list_of(one))
                } else {
                    or_null(one)
                })
            }
            _ => None,
        }
    }

    /// The columns of pgTable('users', { id: serial('id'), ... }).
    fn drizzle_table(&self, val: &Val) -> Option<Value> {
        let (made, args, _) = val.as_call()?;
        let (pkg, word) = made.ext_name()?;
        if !pkg.starts_with("drizzle-orm") || !word.ends_with("Table") {
            return None;
        }
        let columns = args.get(1).filter(|c| matches!(c, Val::Map(_)))?.entries();
        let needed = columns.iter().map(|(n, _)| n.clone()).collect();
        let props = columns
            .iter()
            .map(|(n, c)| (n.clone(), self.table_column(c)))
            .collect();
        Some(object_schema(props, needed))
    }

    fn picked_columns(&self, fields: &Val) -> Value {
        let mut props = Vec::new();
        for (name, val) in fields.entries() {
            let column = val.as_member().and_then(|(table, column)| {
                self.drizzle_table(table)?["properties"]
                    .get(column)
                    .cloned()
            });
            props.push((name, column.unwrap_or_else(unknown_schema)));
        }
        if props.is_empty() {
            return unknown_schema();
        }
        let needed = props.iter().map(|(n, _)| n.clone()).collect();
        let mut one = object_schema(props, needed);
        one["x-picked"] = json!(true);
        one
    }

    /// serial('id').primaryKey(), text('name').notNull()
    fn table_column(&self, column: &Val) -> Value {
        let mut at = column.clone();
        let (mut nullable, mut list) = (true, false);
        loop {
            let next = {
                let Some((made, args, _)) = at.as_call() else {
                    return unknown_schema();
                };
                if let Some((inner, word)) = made.as_member() {
                    match word {
                        "notNull" | "primaryKey" => nullable = false,
                        "array" => list = true,
                        "$type" => return unknown_schema(),
                        _ => {}
                    }
                    inner.clone()
                } else {
                    let one = column_type(made, args);
                    let serial = made.ext_name().is_some_and(|(_, n)| n.contains("serial"));
                    let one = if list { list_of(one) } else { one };
                    return if nullable && !serial && !is_unknown_schema(&one) {
                        self.schema_of(&or_null(one))
                    } else {
                        one
                    };
                }
            };
            at = next;
        }
    }
}

/// The type of a column function of Drizzle.
fn column_type(made: &Val, args: &[Val]) -> Value {
    // const role = pgEnum('role', ['admin', 'guest'])
    if let Some((of, words, _)) = made.as_call() {
        if of.ext_name().is_some_and(|(_, n)| n.ends_with("Enum")) {
            let words: Vec<Value> = words
                .get(1)
                .map(|w| w.items())
                .unwrap_or_default()
                .iter()
                .filter_map(Val::to_json)
                .collect();
            return json!({"type": "string", "enum": words});
        }
        return unknown_schema();
    }
    let Some((pkg, word)) = made.ext_name() else {
        return unknown_schema();
    };
    if !pkg.starts_with("drizzle-orm") {
        return unknown_schema();
    }
    let mode = args
        .iter()
        .find_map(|a| a.entry("mode"))
        .and_then(|m| m.as_str());
    match (word.as_str(), mode.as_deref()) {
        (_, Some("boolean")) => json!({"type": "boolean"}),
        (_, Some("timestamp" | "timestamp_ms" | "date")) => {
            json!({"type": "string", "format": "date-time"})
        }
        (_, Some("json")) => unknown_schema(),
        (
            "serial" | "smallserial" | "bigserial" | "integer" | "int" | "smallint" | "bigint"
            | "tinyint" | "mediumint" | "year",
            _,
        ) => integer(),
        ("real" | "doublePrecision" | "double" | "float", _) => json!({"type": "number"}),
        (
            "text" | "varchar" | "char" | "numeric" | "decimal" | "time" | "tinytext"
            | "mediumtext" | "longtext" | "inet" | "interval",
            _,
        ) => {
            let words = args
                .iter()
                .find_map(|a| a.entry("enum"))
                .map(|w| w.items())
                .unwrap_or_default();
            let words: Vec<Value> = words.iter().filter_map(Val::to_json).collect();
            if words.is_empty() {
                json!({"type": "string"})
            } else {
                json!({"type": "string", "enum": words})
            }
        }
        ("uuid", _) => json!({"type": "string", "format": "uuid"}),
        ("boolean", _) => json!({"type": "boolean"}),
        ("timestamp" | "datetime", Some("string")) => json!({"type": "string"}),
        ("timestamp" | "datetime", _) => json!({"type": "string", "format": "date-time"}),
        ("date", _) => json!({"type": "string", "format": "date"}),
        _ => unknown_schema(),
    }
}

/// What the methods of repositories and models return.
fn rows_of(name: &str, one: Value, options: Option<&Val>) -> Option<Val> {
    // Only some columns were asked for.
    let cut = options.is_some_and(|o| {
        ["select", "relations", "attributes", "include"]
            .iter()
            .any(|k| o.entry(k).is_some())
    });
    let one = if cut { unknown_schema() } else { one };
    Some(match name {
        "find" | "findBy" | "findAll" | "findByIds" | "bulkCreate" | "insertMany" => {
            Val::shaped(list_of(one))
        }
        "findOne" | "findOneBy" | "findById" | "findByPk" | "findOneAndUpdate"
        | "findByIdAndUpdate" | "findOneAndDelete" | "findByIdAndDelete" => or_null(one),
        "findOneOrFail" | "findOneByOrFail" | "create" | "findOneByOrThrow" => Val::shaped(one),
        "save" => Val::shaped(one),
        "findAndCount" => Val::list(vec![Val::shaped(list_of(one)), Val::shaped(integer())]),
        "findAndCountAll" => Val::map(vec![
            ("rows".to_owned(), Val::shaped(list_of(one))),
            ("count".to_owned(), Val::shaped(integer())),
        ]),
        "count" | "countBy" | "countDocuments" | "estimatedDocumentCount" => Val::shaped(integer()),
        "exists" | "exist" | "existsBy" => Js::boolean(),
        _ => return None,
    })
}

/// { include: { posts: true } } written as a type.
fn written_options(nd: &Nd) -> Option<Val> {
    if nd.is("literal_type") || nd.text() == "true" {
        return Some(Val::Bool(nd.text() == "true"));
    }
    if !nd.is("object_type") {
        return None;
    }
    let mut out = Vec::new();
    for item in nd.kids() {
        let ty = item.field("type")?.kids().into_iter().next()?;
        out.push((item.field_text("name"), written_options(&ty)?));
    }
    Some(Val::map(out))
}

#[cfg(test)]
mod tests {
    use super::Stored;

    #[test]
    fn prisma_schema_file() {
        let mut stored = Stored::default();
        stored.take(
            "enum Kind {\n  BIG\n  SMALL // the usual\n}\n\nmodel BoatYard {\n  id    Int     @id\n  kind  Kind?\n  names String[]\n  boats Boat[]\n\n  @@map(\"yards\")\n}\n",
        );
        assert_eq!(stored.enums["Kind"], ["BIG", "SMALL"]);
        let fields = &stored.models["BoatYard"];
        assert_eq!(fields.len(), 4);
        assert!(fields[1].optional && fields[2].list);
        assert_eq!(
            stored.by_member("boatYard").map(String::as_str),
            Some("BoatYard")
        );
        assert!(stored.by_member("BoatYard").is_none());
    }
}
