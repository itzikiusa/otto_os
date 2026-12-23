//! Queries for single columns, as SQLAlchemy writes them, and the fields of
//! Tortoise and Peewee models.

use serde_json::{json, Value};

use super::interp::Py;
use super::models::flag;
use super::types::{called, last, named, DataKind};
use crate::langs::script::record::string_schema;
use crate::langs::script::value::Val;
use crate::model::{any_of, unknown_schema};

/// One column of the answer, with its name.
type Column = (String, Val);

/// Rows that hold the columns that were asked for. The rows of one column can
/// be the values themselves.
fn rows(columns: Vec<Column>, single: bool) -> Val {
    let (names, values): (Vec<Val>, Vec<Val>) =
        columns.into_iter().map(|(n, v)| (Val::str(n), v)).unzip();
    Val::map(vec![
        ("%query".to_owned(), Val::list(values)),
        ("%names".to_owned(), Val::list(names)),
        ("%single".to_owned(), Val::Bool(single)),
    ])
}

/// The columns of rows made above, and whether a row is the value itself.
fn columns_of(rows: &Val) -> Option<(Vec<Column>, bool)> {
    let Some(values @ Val::List(_)) = rows.entry("%query") else {
        return None;
    };
    let names = rows.entry("%names")?.items();
    let single = rows.entry("%single").and_then(|s| s.as_bool()) == Some(true);
    let columns = names
        .iter()
        .filter_map(Val::as_str)
        .zip(values.items())
        .collect();
    Some((columns, single))
}

impl Py {
    /// Room.name of a table of SQLAlchemy.
    fn is_column(&self, val: &Val) -> Option<Column> {
        let (of, name) = val.as_member()?;
        let Val::Class(class) = of else {
            return None;
        };
        if self.data_kind(class) != Some(DataKind::Table) {
            return None;
        }
        let field = self
            .table_fields(class)
            .into_iter()
            .find(|f| f.name == name)?;
        Some((name.to_owned(), Val::shaped(field.schema)))
    }

    pub fn names_column(
        &self,
        class: &std::rc::Rc<crate::langs::script::value::Class>,
        name: &str,
    ) -> bool {
        let sure = class.find_fixed(name).and_then(|v| called(&v));
        sure.is_some_and(|(_, word)| matches!(word.as_str(), "Column" | "mapped_column"))
            && self.data_kind(class) == Some(DataKind::Table)
    }

    /// A thing that is selected, and whether its type is known.
    fn selected(&self, val: &Val) -> (Column, bool) {
        if let Some(column) = self.is_column(val) {
            return (column, true);
        }
        if let Val::Class(class) = val {
            return ((class.name.clone(), self.row(class)), true);
        }
        let open = ((String::new(), Val::opaque(None)), false);
        let Some((of, args, _)) = val.as_call() else {
            return open;
        };
        // Room.name.label("title"), func.count().label("n")
        if let Some((inner, "label")) = of.as_member() {
            let ((_, value), known) = self.selected(inner);
            let name = args.first().and_then(Val::as_str).unwrap_or_default();
            return ((name, value), known);
        }
        let word = called(val).map(|(_, w)| w).unwrap_or_default();
        let first = || args.first().map(|a| self.selected(a).0 .1);
        match word.as_str() {
            "count" => ((word, Val::shaped(json!({"type": "integer"}))), true),
            "max" | "min" | "distinct" => match first() {
                Some(value) => ((word, value), true),
                None => open,
            },
            _ => open,
        }
    }

    /// select(Room.name, Bed.wide)
    pub fn select_columns(&self, args: &[Val]) -> Option<Val> {
        let found: Vec<(Column, bool)> = args.iter().map(|a| self.selected(a)).collect();
        let plain = matches!(args, [Val::Class(_)]);
        if plain || !found.iter().any(|(_, known)| *known) {
            return None;
        }
        Some(rows(found.into_iter().map(|(c, _)| c).collect(), false))
    }

    /// What a method of such rows, or a call that is given them, returns.
    pub fn columns_call(&self, of: &Val, name: &str) -> Option<Val> {
        let (columns, single) = columns_of(of)?;
        let first = columns
            .first()
            .map_or_else(|| Val::opaque(None), |(_, v)| v.clone());
        let row = self.column_row(of);
        Some(match name {
            // A count is always there.
            "scalar" if columns.first().is_some_and(|(n, _)| n == "count") => first,
            "scalar" | "scalar_one_or_none" => Val::one_of(vec![first, Val::Null]),
            "scalar_one" => first,
            "first" | "one_or_none" | "fetchone" => Val::one_of(vec![row, Val::Null]),
            "one" | "get" => row,
            "count" => Val::shaped(json!({"type": "integer"})),
            "scalars" => rows(columns.into_iter().take(1).collect(), true),
            _ => rows(columns, single),
        })
    }

    /// One of the rows.
    pub fn column_row(&self, of: &Val) -> Val {
        let Some((mut columns, single)) = columns_of(of) else {
            return Val::opaque(None);
        };
        if single {
            return columns.swap_remove(0).1;
        }
        columns.push(("%row".to_owned(), Val::Bool(true)));
        Val::map(columns)
    }

    /// A list of rows as JSON.
    pub fn columns_schema(&self, of: &Val) -> Option<Value> {
        let (columns, single) = columns_of(of)?;
        let types: Vec<Value> = columns.iter().map(|(_, v)| self.schema_of(v)).collect();
        let one = if single {
            types.into_iter().next().unwrap_or_else(unknown_schema)
        } else {
            json!({"type": "array", "items": any_of(types)})
        };
        Some(json!({"type": "array", "items": one}))
    }

    /// The type of a field of Tortoise and Peewee, by the word Django has for
    /// it where that is another one.
    pub fn small_model_field(&self, word: &str, val: &Val, args: &[Val]) -> Option<Value> {
        let kind = || named(val, "enum_type").or_else(|| args.first().cloned());
        let django = match word {
            "IntField" | "BigIntField" | "SmallIntField" | "TimestampField" => "IntegerField",
            "PrimaryKeyField" | "IdentityField" => "AutoField",
            "FixedCharField" => "CharField",
            "DatetimeField" => "DateTimeField",
            "TimeDeltaField" => "DurationField",
            "ForeignKeyField" | "ForeignKeyRelation" => "ForeignKey",
            "DoubleField" => "FloatField",
            "DecimalField" => return Some(json!({"type": "number"})),
            "CharEnumField" | "IntEnumField" => {
                return match kind()? {
                    Val::Class(class) => Some(self.class_schema(&class)),
                    _ => Some(if word == "CharEnumField" {
                        string_schema()
                    } else {
                        json!({"type": "integer"})
                    }),
                }
            }
            "ArrayField" if named(val, "element_type").is_some() => {
                return Some(json!({"type": "array", "items": unknown_schema()}))
            }
            other => other,
        };
        self.django_field(django, val, args)
    }
}

/// Whether a field of a small ORM is the key.
pub(super) fn is_key(val: &Val) -> bool {
    flag(val, &["pk", "primary_key"])
        || called(val).is_some_and(|(_, w)| matches!(last(&w), "PrimaryKeyField" | "IdentityField"))
}
