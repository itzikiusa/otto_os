//! Django's forms: their fields, what they take from a request and the views
//! that are built around one.

use std::rc::Rc;

use serde_json::{json, Value};

use super::interp::{Given, Py};
use super::types::{called, last, named, FieldOf};
use crate::ast::Nd;
use crate::langs::script::record::string_schema;
use crate::langs::script::value::{Class, Http, Slot, Val};
use crate::model::object_schema;

/// Forms of django.contrib.auth with what they ask for.
fn library_form(name: &str) -> &'static [&'static str] {
    match name {
        "AuthenticationForm" => &["username", "password"],
        "UserCreationForm" | "BaseUserCreationForm" => &["username", "password1", "password2"],
        "PasswordResetForm" => &["email"],
        "SetPasswordForm" => &["new_password1", "new_password2"],
        "PasswordChangeForm" => &["old_password", "new_password1", "new_password2"],
        _ => &[],
    }
}

fn text(format: &str) -> Value {
    json!({"type": "string", "format": format})
}

/// The part of the request a value is, also in request.POST or None.
fn part_of(val: &Val) -> Option<Http> {
    match val {
        Val::OneOf(all) => all.iter().find_map(part_of),
        other => other.as_http().cloned(),
    }
}

impl Py {
    pub fn is_form(&self, class: &Rc<Class>) -> bool {
        class.outside_bases().iter().any(|(pkg, name)| {
            pkg == "django" && name.contains("forms.") && last(name).ends_with("Form")
        })
    }

    /// The schema of a form field and whether it has to be filled in.
    fn form_field(&self, val: &Val) -> Option<(Value, bool)> {
        let (pkg, word) = called(val)?;
        let origin = val.as_call()?.0.ext_name()?.1;
        if pkg != "django" || !origin.contains("forms.") {
            return None;
        }
        let choices = || {
            let given = named(val, "choices");
            given.map_or_else(string_schema, |c| self.choices(Some(&c)))
        };
        let rows = || {
            let model = named(val, "queryset").or_else(|| val.as_call()?.1.first().cloned());
            match model.and_then(|q| q.entry("%query")) {
                Some(Val::Class(model)) => self.key_schema(&model),
                _ => json!({"type": "integer"}),
            }
        };
        let mut schema = match word.as_str() {
            "CharField"
            | "GenericIPAddressField"
            | "FilePathField"
            | "ComboField"
            | "JSONField" => string_schema(),
            "RegexField" => {
                let rule = named(val, "regex").or_else(|| val.as_call()?.1.first().cloned());
                match rule.and_then(|r| r.as_str()) {
                    Some(rule) => json!({"type": "string", "pattern": rule}),
                    None => string_schema(),
                }
            }
            "SlugField" => json!({"type": "string", "pattern": "^[-a-zA-Z0-9_]+$"}),
            "EmailField" => text("email"),
            "URLField" => text("uri"),
            "UUIDField" => text("uuid"),
            "IntegerField" => json!({"type": "integer"}),
            "FloatField" => json!({"type": "number"}),
            "DecimalField" => text("decimal"),
            "BooleanField" | "NullBooleanField" => json!({"type": "boolean"}),
            "DateField" => text("date"),
            "DateTimeField" | "SplitDateTimeField" => text("date-time"),
            "TimeField" => text("time"),
            "DurationField" => text("duration"),
            "ChoiceField" | "TypedChoiceField" => choices(),
            "MultipleChoiceField" | "TypedMultipleChoiceField" => {
                json!({"type": "array", "items": choices()})
            }
            "ModelChoiceField" => rows(),
            "ModelMultipleChoiceField" => json!({"type": "array", "items": rows()}),
            "FileField" | "ImageField" => text("binary"),
            _ => return None,
        };
        self.constrain(&mut schema, val);
        let needed = named(val, "required").and_then(|r| r.as_bool()) != Some(false)
            && word != "NullBooleanField";
        Some((schema, needed))
    }

    /// The fields of a form class, those of its model first.
    pub fn form_fields(&self, class: &Rc<Class>) -> Vec<FieldOf> {
        let mut out: Vec<FieldOf> = Vec::new();
        for (_, name) in class.outside_bases() {
            out.extend(library_form(last(&name)).iter().map(|f| FieldOf {
                name: (*f).to_owned(),
                schema: string_schema(),
                required: true,
            }));
        }
        if let Some(Val::Class(meta)) = class.find_fixed("Meta") {
            if let Some(Val::Class(model)) = meta.find_fixed("model") {
                out.extend(self.model_form(
                    &model,
                    meta.find_fixed("fields"),
                    meta.find_fixed("exclude"),
                ));
            }
        }
        for owner in class.line_up().iter().rev() {
            for (name, val) in owner.statics.borrow().iter() {
                let Some((schema, required)) = self.form_field(val) else {
                    // A field set to None is taken out again.
                    if val.is_nothing() {
                        out.retain(|f| f.name != *name);
                    }
                    continue;
                };
                let field = FieldOf {
                    name: name.clone(),
                    schema,
                    required,
                };
                match out.iter_mut().find(|f| f.name == *name) {
                    Some(slot) => *slot = field,
                    None => out.push(field),
                }
            }
        }
        out
    }

    /// The fields a form gets from the columns of a model.
    fn model_form(
        &self,
        model: &Rc<Class>,
        only: Option<Val>,
        without: Option<Val>,
    ) -> Vec<FieldOf> {
        let list = |val: Option<Val>| -> Vec<String> {
            val.map(|v| v.items().iter().filter_map(Val::as_str).collect())
                .unwrap_or_default()
        };
        let all = only
            .as_ref()
            .is_none_or(|o| o.as_str().as_deref() == Some("__all__"));
        let (only, without) = (list(only), list(without));
        self.as_taken(|| {
            self.django_fields(model)
                .into_iter()
                .map(|f| self.shown_column(model, f, false, 0))
                // Only blank=True lets a field of a form empty, a default does not.
                .map(|mut f| {
                    if let Some(column) = model.find_fixed(&f.name) {
                        let word = called(&column).map(|(_, w)| w).unwrap_or_default();
                        f.required =
                            word != "BooleanField" && !super::models::flag(&column, &["blank"]);
                    }
                    f
                })
                .filter(|f| f.schema.get("readOnly").is_none())
                .filter(|f| (all || only.contains(&f.name)) && !without.contains(&f.name))
                .collect()
        })
    }

    /// Note that data of the request has to fit these fields.
    fn takes_fields(&self, fields: Vec<FieldOf>, data: &Val) {
        let files = fields
            .iter()
            .any(|f| f.schema.get("format") == Some(&json!("binary")));
        let needed = fields
            .iter()
            .filter(|f| f.required)
            .map(|f| f.name.clone())
            .collect();
        let schema = object_schema(
            fields.into_iter().map(|f| (f.name, f.schema)).collect(),
            needed,
        );
        match part_of(data) {
            Some(Http::Form | Http::Files) => {
                let mime = if files {
                    "multipart/form-data"
                } else {
                    "application/x-www-form-urlencoded"
                };
                self.note(|r| {
                    r.body_optional = schema.get("required").is_none();
                    r.body(mime, schema);
                });
            }
            Some(Http::Query) => self.fields_as_reads(Slot::Query, schema),
            Some(other) => self.checks(&Val::http(other), schema),
            None => {}
        }
    }

    /// The data a form was made with.
    fn form_data(owner: &Val) -> Option<Val> {
        owner
            .entry("data")
            .or_else(|| owner.entry("%base")?.as_call()?.1.first().cloned())
    }

    pub fn form_get(&self, owner: &Val, class: &Rc<Class>, name: &str) -> Option<Val> {
        Some(match name {
            "cleaned_data" => {
                let fields = self.form_fields(class);
                let names = fields.iter().map(|f| f.name.clone()).collect();
                Val::shaped(object_schema(
                    fields.into_iter().map(|f| (f.name, f.schema)).collect(),
                    names,
                ))
            }
            "data" => Self::form_data(owner)?,
            "errors" => Val::shaped(json!({
                "type": "object",
                "additionalProperties": {"type": "array", "items": {"type": "string"}},
            })),
            "instance" => self.row(&self.model_of(class)?),
            _ => return None,
        })
    }

    pub fn form_method(&self, owner: &Val, class: &Rc<Class>, name: &str, at: Option<&Nd>) -> Val {
        match name {
            "is_valid" | "full_clean" => {
                if let Some(data) = Self::form_data(owner) {
                    self.takes_fields(self.form_fields(class), &data);
                }
                super::eval::boolean()
            }
            "save" => match self.model_of(class) {
                Some(model) => self.row(&model),
                None => Val::opaque(at),
            },
            // clean() of the form itself gives the checked values.
            "clean" => self
                .form_get(owner, class, "cleaned_data")
                .unwrap_or(Val::Nothing),
            _ => Val::opaque(at),
        }
    }

    /// The form of a class-based view, filled with the request.
    pub fn view_form(&self, owner: &Val, class: &Rc<Class>) -> Val {
        let kind = if class.find_method("get_form_class").is_some() {
            Some(self.call_method(owner, "get_form_class", Given::default(), None))
        } else {
            owner
                .entry("form_class")
                .or_else(|| class.find_fixed("form_class"))
        };
        if let Some(Val::Class(form)) = &kind {
            let named = vec![
                ("data".to_owned(), Val::http(Http::Form)),
                ("files".to_owned(), Val::http(Http::Files)),
            ];
            return self.instance(
                form,
                Given {
                    args: Vec::new(),
                    named,
                },
                None,
            );
        }
        let known = kind
            .as_ref()
            .and_then(|k| k.ext_name())
            .map(|(_, n)| last(&n).to_owned());
        let fields: Vec<FieldOf> = match known.as_deref().map(library_form) {
            Some(names) if !names.is_empty() => names
                .iter()
                .map(|n| FieldOf {
                    name: (*n).to_owned(),
                    schema: string_schema(),
                    required: true,
                })
                .collect(),
            _ => match (self.view_model(class), class.find_fixed("fields")) {
                (Some(model), Some(only)) => self.model_form(&model, Some(only), None),
                _ => Vec::new(),
            },
        };
        if fields.is_empty() {
            self.note(|r| r.form_whole = true);
            return Val::opaque(None);
        }
        let names = fields.iter().map(|f| f.name.clone()).collect();
        let whole = object_schema(
            fields
                .iter()
                .map(|f| (f.name.clone(), f.schema.clone()))
                .collect(),
            names,
        );
        self.takes_fields(fields, &Val::http(Http::Form));
        Val::map(vec![("cleaned_data".to_owned(), Val::shaped(whole))])
    }

    /// What a view with a form does with a POST: it goes one way with good
    /// values and another with wrong ones.
    pub fn form_posted(&self, owner: &Val, class: &Rc<Class>) -> Val {
        let form = self.view_form(owner, class);
        if let Val::Inst(inst) = &form {
            if self.is_form(&inst.class) {
                self.form_method(&form, &inst.class, "is_valid", None);
            }
        }
        let good = self.call_method(owner, "form_valid", Given::of(vec![form.clone()]), None);
        let bad = self.call_method(owner, "form_invalid", Given::of(vec![form]), None);
        Val::one_of(vec![good, bad])
    }
}
