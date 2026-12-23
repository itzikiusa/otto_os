//! What the annotation-based frameworks have in common: finding the methods of a
//! controller with everything they inherit, and reading their parameters.

use std::rc::Rc;

use serde_json::Value;

use crate::langs::oo::answers::{answers, is_response, refine, typed, Style};
use crate::langs::oo::eval::{Args, Frame, Val, Vm};
use crate::langs::oo::handler::{Reading, JSON};
use crate::langs::oo::ir::*;
use crate::langs::oo::program::{Program, Scope};
use crate::langs::oo::routes::{Login, Route, Web};
use crate::langs::oo::schema::{constrained, is_file, is_simple, items, unwrap};
use crate::model::Place;

/// A method that answers requests.
pub(crate) struct Action {
    /// The method that runs.
    pub func: Rc<Func>,
    /// The one with the annotations, which may belong to an interface.
    pub told: Rc<Func>,
    /// The class of `told` with its type arguments.
    pub ty: Type,
    pub scope: Scope,
}

impl Action {
    /// Type parameters of the declaring class.
    pub fn bound(&self, vm: &Vm<'_>) -> Vec<(String, Type)> {
        match vm.prog.class(&self.ty.name) {
            Some(class) => Program::bind(class, &self.ty),
            None => Vec::new(),
        }
    }

    pub fn resolve(&self, vm: &Vm<'_>, ty: &Type) -> Type {
        vm.prog.resolve(ty, &self.scope, &self.bound(vm))
    }

    pub fn returns(&self, vm: &Vm<'_>) -> Type {
        match &self.told.ret {
            Some(ty) => self.resolve(vm, ty),
            None => vm
                .result_type(&self.func, &self.ty)
                .unwrap_or_else(|| Type::plain(if self.func.body.is_some() { "" } else { "void" })),
        }
    }

    /// Annotations of the method that runs and of the one it implements.
    pub fn annos(&self, vm: &Vm<'_>) -> Vec<Anno> {
        let mut out = expand(vm, &self.told.annos, &self.scope);
        if !Rc::ptr_eq(&self.func, &self.told) {
            if let Some(scope) = vm.prog.func_scope(&self.func) {
                out.extend(expand(vm, &self.func.annos, &scope));
            }
        }
        out
    }

    /// Annotations and type of each parameter.
    pub fn params(&self, vm: &Vm<'_>) -> Vec<Given> {
        self.told
            .params
            .iter()
            .enumerate()
            .map(|(i, p)| {
                let mut annos = p.annos.clone();
                let own = self.func.params.get(i);
                if !Rc::ptr_eq(&self.func, &self.told) {
                    annos.extend(own.iter().flat_map(|o| o.annos.iter().cloned()));
                }
                Given {
                    name: p.name.clone(),
                    ty: p
                        .ty
                        .as_ref()
                        .map(|t| self.resolve(vm, t))
                        .unwrap_or_default(),
                    annos: expand(vm, &annos, &self.scope),
                    has_default: p.default.is_some(),
                }
            })
            .collect()
    }
}

/// One parameter of a method that answers requests.
pub(crate) struct Given {
    pub name: String,
    pub ty: Type,
    pub annos: Vec<Anno>,
    pub has_default: bool,
}

impl Given {
    pub fn is_optional(&self) -> bool {
        self.ty.nullable
            || self.has_default
            || self.ty.simple() == "Optional"
            || has_anno(&self.annos, &["Nullable"])
    }
}

/// The methods of a class and its parents that `mapped` accepts, overridden ones
/// once.
pub(crate) fn actions(
    vm: &Vm<'_>,
    class: &Rc<Class>,
    mapped: &dyn Fn(&[Anno]) -> bool,
) -> Vec<Action> {
    let mut out: Vec<Action> = Vec::new();
    let lineage = vm.prog.lineage(&Type::plain(&class.fq));
    for (at, ty) in &lineage {
        let Some(scope) = vm.prog.scope_of(at) else {
            continue;
        };
        for told in &at.methods {
            if told.is("private") || told.is("static") {
                continue;
            }
            if !mapped(&expand(vm, &told.annos, &scope)) {
                continue;
            }
            let same = |f: &Func| f.name == told.name && f.params.len() == told.params.len();
            // Nearer classes were seen first, so theirs is the one that counts.
            if out.iter().any(|a| same(&a.told) && alike(&a.told, told)) {
                continue;
            }
            let func = lineage
                .iter()
                .flat_map(|(c, _)| c.methods.iter())
                .find(|m| same(m) && m.body.is_some() && alike(m, told))
                .unwrap_or(told);
            out.push(Action {
                func: Rc::clone(func),
                told: Rc::clone(told),
                ty: ty.clone(),
                scope: scope.clone(),
            });
        }
    }
    out.sort_by_key(|a| (a.told.file.to_string(), a.told.line));
    out
}

/// Whether two methods of one name take the same parameters, as far as their
/// types are written the same way; a type parameter fits everything.
fn alike(a: &Func, b: &Func) -> bool {
    a.params
        .iter()
        .zip(&b.params)
        .all(|(x, y)| match (&x.ty, &y.ty) {
            (Some(x), Some(y)) => {
                x.simple() == y.simple() || x.simple().len() <= 2 || y.simple().len() <= 2
            }
            _ => true,
        })
}

/// Annotations together with the ones their own declarations carry, so that
/// `@AdminOnly` also counts as the `@PreAuthorize` on it.
pub(crate) fn expand(vm: &Vm<'_>, annos: &[Anno], scope: &Scope) -> Vec<Anno> {
    fn add(vm: &Vm<'_>, anno: &Anno, scope: &Scope, depth: usize, out: &mut Vec<Anno>) {
        out.push(anno.clone());
        let Some(class) = vm
            .prog
            .find_class(&anno.name, scope)
            .filter(|c| c.kind == Kind::Annotation && depth < 4)
        else {
            return;
        };
        let Some(inner) = vm.prog.scope_of(&class) else {
            return;
        };
        for own in &class.annos {
            if matches!(
                own.name.as_str(),
                "Target" | "Retention" | "Documented" | "Inherited"
            ) {
                continue;
            }
            let mut own = own.clone();
            alias(anno, &class, &mut own);
            add(vm, &own, &inner, depth + 1, out);
        }
    }
    let mut out = Vec::new();
    for anno in annos {
        add(vm, anno, scope, 0, &mut out);
    }
    out
}

/// Hand arguments on as `@AliasFor` says.
fn alias(given: &Anno, class: &Class, inner: &mut Anno) {
    let methods = class.methods.iter().map(|m| (&m.name, &m.annos));
    let fields = class.fields.iter().map(|f| (&f.name, &f.annos));
    for (name, annos) in methods.chain(fields) {
        let Some(a) = annos.iter().find(|a| a.name == "AliasFor") else {
            continue;
        };
        let meant = a
            .get("annotation")
            .is_some_and(|e| matches!(&*e.ex, Ex::TypeOf(t) if t.simple() == inner.name));
        if !meant {
            continue;
        }
        let attribute = a
            .get("attribute")
            .or_else(|| a.value())
            .and_then(Expr::as_str)
            .unwrap_or_else(|| name.clone());
        let value = given
            .get(name)
            .or_else(|| (name == "value").then(|| given.value()).flatten());
        if let Some(value) = value {
            inner.args.retain(|x| x.name.as_deref() != Some(&attribute));
            inner.args.push(Arg {
                name: Some(attribute),
                value: value.clone(),
            });
        }
    }
}

/// Every text in an annotation value, constants worked out. `Err` holds the
/// line of one that is not known.
pub(crate) fn texts(vm: &Vm<'_>, e: Option<&Expr>, scope: &Scope) -> Result<Vec<String>, u32> {
    let Some(e) = e else { return Ok(Vec::new()) };
    let mut out = Vec::new();
    for v in vm.constant(e, scope).items() {
        match v {
            Val::Str(s) => out.push(placeholders(vm, &s, scope).ok_or(e.line)?),
            _ => return Err(e.line),
        }
    }
    Ok(out)
}

/// Replace `${key:default}` by the setting; `None` when it is not set.
pub(crate) fn placeholders(vm: &Vm<'_>, text: &str, scope: &Scope) -> Option<String> {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("${") {
        out.push_str(&rest[..at]);
        let end = rest[at..].find('}')? + at;
        let inner = &rest[at + 2..end];
        let (key, default) = match inner.split_once(':') {
            Some((k, d)) => (k, Some(d)),
            None => (inner, None),
        };
        let set = vm.prog.config.get(&scope.unit.file, key);
        out.push_str(&set.or_else(|| default.map(str::to_owned))?);
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    Some(out)
}

/// The names in values such as `{RequestMethod.GET, RequestMethod.POST}`.
pub(crate) fn words(vm: &Vm<'_>, e: Option<&Expr>, scope: &Scope) -> Vec<String> {
    match e {
        Some(e) => vm
            .constant(e, scope)
            .items()
            .iter()
            .filter_map(Val::word)
            .collect(),
        None => Vec::new(),
    }
}

/// Media types in an annotation value.
pub(crate) fn mimes(vm: &Vm<'_>, e: Option<&Expr>, scope: &Scope) -> Vec<String> {
    words(vm, e, scope)
        .iter()
        .filter_map(|w| crate::langs::oo::handler::mime_named(w))
        .collect()
}

/// Add a parameter with what its annotations say of it.
pub(crate) fn add_param(
    w: &mut Web<'_>,
    reading: &mut Reading,
    place: Place,
    name: &str,
    given: &Given,
    required: bool,
) {
    let schema = param_schema(w, given);
    reading.param(place, name, schema, required);
    let described = given.annos.iter().find_map(|a| match a.name.as_str() {
        "Parameter" | "ApiParam" => a
            .get("description")
            .or_else(|| (a.name == "ApiParam").then(|| a.value()).flatten())
            .and_then(Expr::as_str),
        _ => None,
    });
    if let Some(p) = reading
        .params
        .iter_mut()
        .find(|p| p.name == name && p.place == place)
    {
        if described.is_some() {
            p.description = described;
        }
    }
    if place == Place::Header || place == Place::Cookie {
        note_key(reading, place, name);
    }
}

/// A credential among the parameters is how the handler checks a login.
fn note_key(reading: &mut Reading, place: Place, name: &str) {
    let lower = name.to_ascii_lowercase().replace(['-', '_'], "");
    let secret = ["authorization", "apikey", "token", "secret"]
        .iter()
        .any(|w| lower.contains(w));
    if secret {
        reading.keys.push(match place {
            Place::Cookie => crate::model::Scheme::Cookie(name.to_owned()),
            _ => crate::model::Scheme::Header(name.to_owned()),
        });
    }
}

pub(crate) fn param_schema(w: &Web<'_>, given: &Given) -> Value {
    let mut ty = given.ty.clone();
    ty.nullable = false;
    let annos: Vec<&Anno> = given.annos.iter().collect();
    let mut schema = constrained(w.schemas.of(&ty), &annos, None);
    if let Some(map) = schema.as_object_mut() {
        map.shift_remove("nullable");
        let default = given.annos.iter().find_map(|a| match a.name.as_str() {
            "DefaultValue" => a.value().and_then(Expr::as_str),
            "RequestParam" | "RequestHeader" | "CookieValue" | "QueryValue" | "Header"
            | "PathVariable" | "Param" => a.get("defaultValue").and_then(Expr::as_str),
            _ => None,
        });
        if let Some(default) = default {
            let kind = map.get("type").and_then(Value::as_str).unwrap_or("");
            let value = match kind {
                "integer" => default.parse::<i64>().ok().map(Value::from),
                "number" => default.parse::<f64>().ok().map(Value::from),
                "boolean" => default.parse::<bool>().ok().map(Value::from),
                "string" => Some(Value::from(default)),
                _ => None,
            };
            if let Some(value) = value {
                map.insert("default".to_owned(), value);
            }
        }
    }
    schema
}

/// Add the body, in the media types the method takes.
pub(crate) fn add_body(
    w: &Web<'_>,
    reading: &mut Reading,
    ty: &Type,
    consumes: &[String],
    required: bool,
) {
    let ty = unwrap(ty);
    let schema = w.schemas.of(&ty);
    if consumes.is_empty() {
        let mime = if is_file(&ty) {
            crate::langs::oo::handler::BINARY
        } else {
            JSON
        };
        reading.body(mime, schema.clone(), required);
    }
    for mime in consumes {
        reading.body(mime, schema.clone(), required);
    }
}

/// Properties of an object bound from a form or the query.
pub(crate) fn object_params(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    reading: &mut Reading,
    ty: &Type,
    place: Option<Place>,
) {
    for (class, at) in vm.prog.lineage(ty) {
        let Some(scope) = vm.prog.scope_of(&class) else {
            continue;
        };
        let bound = Program::bind(&class, &at);
        for field in class
            .fields
            .iter()
            .filter(|f| !f.is("static") && !f.is("const"))
        {
            let Some(of) = &field.ty else { continue };
            let of = vm.prog.resolve(of, &scope, &bound);
            if !is_simple(vm.prog, &of) && !is_file(&of) {
                continue;
            }
            let annos: Vec<&Anno> = field.annos.iter().collect();
            let schema = constrained(w.schemas.of(&of), &annos, field.doc.as_deref());
            let must = has_anno(&field.annos, &["NotNull", "NotBlank", "NotEmpty"])
                || (field.param
                    && class.tongue == Tongue::Kotlin
                    && !field.optional
                    && !of.nullable);
            match place {
                Some(place) => reading.param(place, &field.name, schema, must),
                None => reading.form_field(&field.name, schema, must),
            }
        }
    }
}

/// Run the method and work out its replies. `given` are its arguments by name.
pub(crate) fn run(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    class: &Rc<Class>,
    action: &Action,
    reading: Reading,
    mut style: Style,
) -> (Reading, Val) {
    let mut args: Args = Vec::new();
    for (i, p) in action.func.params.iter().enumerate() {
        let ty = action
            .told
            .params
            .get(i)
            .and_then(|t| t.ty.as_ref())
            .or(p.ty.as_ref())
            .map(|t| action.resolve(vm, t));
        let val = match ty {
            Some(ty) => vm.instance(w, &ty),
            None => Val::Unknown,
        };
        args.push((Some(p.name.clone()), val));
    }
    let on = Val::Obj(vm.injected(class, Type::plain(&class.fq)));
    let returns = action.returns(vm);
    let mut declared = typed(&w.schemas, &returns, style);
    let mut replies = Vec::new();
    let mut ran = Reading::new();
    let mut result = Val::Unknown;
    if action.func.body.is_some() {
        let (reading, val) = w.handle_method(vm, &action.func, on, args);
        ran = reading;
        let void = matches!(unwrap(&returns).simple(), "void" | "Void" | "Unit");
        // Set on the raw response before the value is written.
        if let Some(status) = ran.set_status() {
            style = Style {
                status,
                nothing: style.nothing.and(Some(status)),
                ..style
            };
            declared = typed(&w.schemas, &returns, style);
        }
        // A void method that wrote to the raw response has answered already.
        if !void {
            replies = answers(&w.schemas, vm, &val, style);
        } else if ran.replies.is_empty() {
            replies.clone_from(&declared);
        }
        result = val;
    }
    if !(replies.is_empty() && !ran.replies.is_empty()) {
        // C# puts any value into an `ActionResult<T>`.
        let open = class.tongue == Tongue::CSharp && is_response(unwrap(&returns).simple());
        refine(&mut replies, declared, !open);
    }
    let mut out = reading;
    for reply in replies {
        out.answer(reply);
    }
    out.absorb(&ran);
    out.take_request(&ran);
    for key in ran.keys {
        if !out.keys.contains(&key) {
            out.keys.push(key);
        }
    }
    out.words.extend(ran.words);
    out.finish(None);
    (out, result)
}

/// A route of an annotated method.
pub(crate) fn method_route(
    w: &Web<'_>,
    node: usize,
    class: &Rc<Class>,
    action: &Action,
    (method, path): (&str, &str),
) -> Route {
    let frame = Frame::new(action.scope.clone(), Vec::new());
    let mut op = w.op(node, method, path, &frame, action.told.line);
    op.handler = format!("{}.{}", class.name, action.func.name);
    op.description = action.func.doc.clone().or_else(|| action.told.doc.clone());
    Route {
        op,
        class: class.fq.clone(),
        ..Route::default()
    }
}

/// Annotations written inside another one.
pub(crate) fn nested(e: Option<&Expr>) -> Vec<Anno> {
    let Some(e) = e else { return Vec::new() };
    items(e)
        .iter()
        .filter_map(|e| {
            let (name, args) = match &*e.ex {
                Ex::New(new) => (new.ty.simple().to_owned(), &new.args),
                Ex::Call(c) if c.recv.is_none() => (c.name.clone(), &c.args),
                _ => return None,
            };
            Some(Anno {
                name,
                types: Vec::new(),
                args: args.clone(),
                line: e.line,
            })
        })
        .collect()
}

/// A type named by an annotation, as `X.class`.
pub(crate) fn class_arg(vm: &Vm<'_>, e: Option<&Expr>, scope: &Scope) -> Option<Type> {
    match vm.constant(e?, scope) {
        Val::Type(t) => Some(t),
        _ => None,
    }
}

/// Every type named by an annotation value.
pub(crate) fn class_args(vm: &Vm<'_>, e: Option<&Expr>, scope: &Scope) -> Vec<Type> {
    let Some(e) = e else { return Vec::new() };
    vm.constant(e, scope)
        .items()
        .into_iter()
        .filter_map(|v| match v {
            Val::Type(t) => Some(t),
            _ => None,
        })
        .collect()
}

/// The login the common annotations ask for. `open` tells whether
/// `@PermitAll` lifts what is set elsewhere.
pub(crate) fn login_of(vm: &Vm<'_>, annos: &[Anno], scope: &Scope, open: bool) -> Option<Login> {
    annos.iter().find_map(|a| match a.name.as_str() {
        "RolesAllowed" | "DenyAll" | "Authenticated" | "PermissionsAllowed" => {
            Some(Login::Need(Vec::new()))
        }
        "PermitAll" if open => Some(Login::Open),
        "PreAuthorize" | "Secured" => {
            let rule = words(vm, a.value(), scope).join(" ");
            let free = rule.contains("permitAll")
                || rule.contains("isAnonymous")
                || rule.contains("IS_ANONYMOUS")
                || rule.contains("ANONYMOUSLY");
            Some(if free {
                Login::Open
            } else {
                Login::Need(Vec::new())
            })
        }
        _ => None,
    })
}
