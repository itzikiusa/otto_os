//! What the models of Laravel look like: from the tables their migrations make,
//! their casts and what is written about them.

use std::collections::HashMap;
use std::rc::Rc;

use serde_json::{json, Value};

use super::schema::properties;
use crate::langs::tokens::lex::{lex, Dialect, Tok};
use crate::langs::tokens::out::{Of, Prop, Shape};
use crate::langs::tokens::syn::{Program, Ty, TypeDecl, E, X};

/// What a class of Eloquent extends.
pub(super) const MODELS: &[&str] = &["Model", "Authenticatable", "Pivot", "MorphPivot"];

/// The columns of each table.
pub(crate) type Tables = HashMap<String, Vec<(String, Value)>>;

/// The type of a column by the method that makes it.
fn column(kind: &str) -> Option<Value> {
    Some(match kind {
        "id"
        | "increments"
        | "bigIncrements"
        | "smallIncrements"
        | "tinyIncrements"
        | "mediumIncrements"
        | "integer"
        | "bigInteger"
        | "smallInteger"
        | "tinyInteger"
        | "mediumInteger"
        | "unsignedInteger"
        | "unsignedBigInteger"
        | "unsignedSmallInteger"
        | "unsignedTinyInteger"
        | "unsignedMediumInteger"
        | "foreignId"
        | "year" => {
            json!({"type": "integer"})
        }
        "string" | "text" | "char" | "longText" | "mediumText" | "tinyText" | "enum"
        | "ipAddress" | "macAddress" | "time" | "timeTz" => json!({"type": "string"}),
        "uuid" | "foreignUuid" => json!({"type": "string", "format": "uuid"}),
        "ulid" | "foreignUlid" => json!({"type": "string"}),
        "float" | "double" => json!({"type": "number"}),
        "date" => json!({"type": "string"}),
        "dateTime" | "dateTimeTz" | "timestamp" | "timestampTz" => {
            json!({"type": "string", "format": "date-time"})
        }
        // The database decides whether these are text, a number or a boolean.
        "boolean" | "decimal" | "unsignedDecimal" | "json" | "jsonb" | "set" | "binary"
        | "geometry" | "point" | "polygon" | "foreignIdFor" => json!({}),
        _ => return None,
    })
}

/// Add the tables a migration makes or changes.
pub(super) fn migration(text: &str, tables: &mut Tables) {
    schema(&lex(Dialect::Php, text).toks, tables, 0);
}

fn schema(toks: &[Tok], tables: &mut Tables, depth: u8) {
    if depth > 20 {
        return;
    }
    for (i, t) in toks.iter().enumerate() {
        let made = matches!(toks.get(i + 2), Some(m) if m.is("create") || m.is("table"));
        if made && t.id().is_some_and(|w| w.ends_with("Schema")) {
            if let Some(args) = toks.get(i + 3).filter(|g| g.group("(")) {
                if let Some(name) = args.kids().first().and_then(Tok::text) {
                    let all = tables.entry(name.to_owned()).or_default();
                    for body in args.kids().iter().filter(|g| g.group("{")) {
                        columns(body.kids(), all);
                    }
                    continue;
                }
            }
        }
        schema(t.kids(), tables, depth + 1);
    }
}

/// `$table->string('title')->nullable();`
fn columns(toks: &[Tok], out: &mut Vec<(String, Value)>) {
    for line in toks.split(|t| t.is(";")) {
        let Some(args) = line.get(3).filter(|g| g.group("(")) else {
            continue;
        };
        let kind = line.get(2).and_then(Tok::id).unwrap_or("");
        let nullable = line
            .windows(2)
            .any(|w| w[0].is("nullable") && w[1].group("("));
        let name = args.kids().first().and_then(Tok::text);
        let when = || json!({"type": "string", "format": "date-time", "nullable": true});
        let mut put = |name: &str, mut of: Value| {
            if nullable && of.get("type").is_some() {
                of["nullable"] = json!(true);
            }
            out.retain(|(n, _)| n != name);
            out.push((name.to_owned(), of));
        };
        match kind {
            "timestamps" | "timestampsTz" | "nullableTimestamps" => {
                put("created_at", when());
                put("updated_at", when());
            }
            "softDeletes" | "softDeletesTz" => put(name.unwrap_or("deleted_at"), when()),
            "id" => put(name.unwrap_or("id"), json!({"type": "integer"})),
            "dropColumn" => {
                for t in args
                    .kids()
                    .iter()
                    .flat_map(|t| std::iter::once(t).chain(t.kids()))
                {
                    out.retain(|(n, _)| Some(n.as_str()) != t.text());
                }
            }
            _ => {
                if let (Some(name), Some(of)) = (name, column(kind)) {
                    put(name, of);
                }
            }
        }
    }
}

/// The table of a model without a name of its own: `BlogPost` is `blog_posts`.
fn table(class: &str) -> String {
    let mut out = String::new();
    for c in class.chars() {
        if c.is_ascii_uppercase() && !out.is_empty() {
            out.push('_');
        }
        out.push(c.to_ascii_lowercase());
    }
    let odd = [
        ("person", "people"),
        ("child", "children"),
        ("man", "men"),
        ("woman", "women"),
        ("media", "media"),
        ("news", "news"),
        ("series", "series"),
        ("equipment", "equipment"),
        ("information", "information"),
        ("staff", "staff"),
    ];
    let last = out.rsplit('_').next().unwrap_or("").to_owned();
    if let Some((one, many)) = odd.iter().find(|(one, _)| *one == last) {
        out.truncate(out.len() - one.len());
        out.push_str(many);
        return out;
    }
    let before = out.chars().rev().nth(1).unwrap_or(' ');
    if out.ends_with('y') && !"aeiou".contains(before) {
        out.pop();
        out.push_str("ies");
    } else if ["s", "x", "z", "ch", "sh"]
        .iter()
        .any(|end| out.ends_with(end))
    {
        out.push_str("es");
    } else {
        out.push('s');
    }
    out
}

/// What a cast makes of a column.
fn cast(x: &X) -> Of {
    let E::Str(name) = &x.e else {
        // `Status::class`
        return match &x.e {
            E::Name(parts, _)
                if parts.len() > 1 && parts.last().is_some_and(|l| &**l == "class") =>
            {
                Of::Ty(Ty::new(&parts[parts.len() - 2], Vec::new()))
            }
            _ => Of::Value(json!({})),
        };
    };
    Of::Value(match name.split(':').next().unwrap_or("") {
        "int" | "integer" | "timestamp" => json!({"type": "integer"}),
        "float" | "double" | "real" => json!({"type": "number"}),
        "bool" | "boolean" => json!({"type": "boolean"}),
        "string" | "decimal" | "hashed" | "encrypted" => json!({"type": "string"}),
        "date" | "immutable_date" if name.contains(':') => json!({"type": "string"}),
        "datetime" | "immutable_datetime" if name.contains(':') => json!({"type": "string"}),
        "date" | "datetime" | "immutable_date" | "immutable_datetime" => {
            json!({"type": "string", "format": "date-time"})
        }
        _ => json!({}),
    })
}

fn said(x: &X) -> Option<&str> {
    match &x.e {
        E::Str(s) => Some(s),
        _ => None,
    }
}

fn texts(x: &X) -> Vec<String> {
    match &x.e {
        E::List(all) => all
            .iter()
            .filter_map(|x| said(x).map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    }
}

pub(super) fn model(p: &Program, tables: &Tables, d: &TypeDecl) -> Shape {
    let field = |name: &str| d.fields.iter().find(|f| *f.name == *name)?.default.clone();
    let given = |name: &str| {
        let body = p
            .method(&d.name, name)
            .filter(|f| f.owner.as_deref() == Some(&*d.name))?
            .body();
        body.iter().find_map(|x| match &x.e {
            E::Return(Some(v)) => Some(Rc::clone(v)),
            _ => None,
        })
    };
    let mut props = properties(d);
    let told = !props.is_empty();
    let mut put = |name: &str, of: Of, over: bool| {
        let known = props.iter_mut().find(|p| p.name == name);
        match known {
            Some(known) if over => known.of = of,
            Some(_) => {}
            None => {
                let mut prop = Prop::new(name, Ty::default(), false);
                prop.of = of;
                props.push(prop);
            }
        }
    };
    let own = field("table").and_then(|x| said(&x).map(str::to_owned));
    let columns = tables.get(&own.unwrap_or_else(|| table(&d.name)));
    for (name, of) in columns.into_iter().flatten() {
        put(name, Of::Value(of.clone()), false);
    }
    if columns.is_none() && !told {
        let key = field("primaryKey").and_then(|x| said(&x).map(str::to_owned));
        let word = ["HasUuids", "HasUlids"]
            .iter()
            .any(|t| p.is_a(&d.name, &[t]))
            || field("keyType").is_some_and(|x| said(&x) == Some("string"));
        let kind = if word { "string" } else { "integer" };
        put(
            key.as_deref().unwrap_or("id"),
            Of::Value(json!({"type": kind})),
            false,
        );
    }
    for all in [field("casts"), given("casts")].into_iter().flatten() {
        if let E::Map(pairs) = &all.e {
            for (k, v) in pairs {
                if let Some(name) = said(k) {
                    put(name, cast(v), !told);
                }
            }
        }
    }
    for list in ["fillable", "appends"] {
        for name in field(list).iter().flat_map(texts) {
            put(&name, Of::Value(json!({})), false);
        }
    }
    let hidden = field("hidden").map(|x| texts(&x)).unwrap_or_default();
    props.retain(|p| !hidden.contains(&p.name));
    if told || columns.is_some() {
        Shape::Object(props)
    } else {
        Shape::Open(props)
    }
}

/// The model a chain of calls starts at and the last call:
/// `Album::where(..)->orderBy(..)->get()`.
pub(super) fn queried<'x>(p: &Program, x: &'x X) -> Option<(Ty, &'x str)> {
    let E::Call(f, _) = &x.e else { return None };
    let mut last: Option<&str> = None;
    let mut at = f;
    for _ in 0..40 {
        match &at.e {
            E::Dot(Some(on), name, _) => {
                last.get_or_insert(name);
                let E::Call(inner, _) = &on.e else {
                    return None;
                };
                at = inner;
            }
            E::Name(parts, _) => {
                let [.., owner, name] = &parts[..] else {
                    return None;
                };
                let known = p.types.contains_key(owner) && p.is_a(owner, MODELS);
                // A function of the model says itself what it gives.
                let own = p.method(owner, name).is_some();
                return (known && !own).then(|| (Ty::new(owner, Vec::new()), last.unwrap_or(name)));
            }
            _ => return None,
        }
    }
    None
}

/// The type a query of Eloquent gives.
pub(super) fn result(p: &Program, x: &X) -> Option<Ty> {
    let (model, last) = queried(p, x)?;
    Some(match last {
        "find" | "first" | "firstWhere" => Ty::new("?", vec![model]),
        "findOrFail" | "firstOrFail" | "create" | "firstOrCreate" | "updateOrCreate"
        | "firstOrNew" | "sole" | "make" | "forceCreate" | "findOrNew" => model,
        "all" | "get" | "cursor" | "lazy" => Ty::new("[]", vec![model]),
        "count" | "delete" | "update" | "increment" | "decrement" => Ty::new("int", Vec::new()),
        "exists" | "doesntExist" | "insert" => Ty::new("bool", Vec::new()),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tables_of_migrations() {
        let mut all = Tables::new();
        migration(
            "<?php return new class extends Migration { public function up(): void {
                Schema::create('barn_owls', function (Blueprint $table) {
                    $table->id(); $table->string('name', 80)->nullable(); $table->timestamps();
                });
                Schema::table('barn_owls', function (Blueprint $table) { $table->integer('age'); });
            } };",
            &mut all,
        );
        let names: Vec<&str> = all["barn_owls"].iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["id", "name", "created_at", "updated_at", "age"]);
        assert_eq!(
            all["barn_owls"][1].1,
            json!({"type": "string", "nullable": true})
        );
        assert_eq!(table("BarnOwl"), "barn_owls");
        assert_eq!(table("Category"), "categories");
    }
}
