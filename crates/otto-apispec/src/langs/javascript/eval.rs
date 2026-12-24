//! Expressions and the built-in functions that shape routes and values.

use std::rc::Rc;

use serde_json::{json, Value};

use super::interp::{key_text, push_new, Js};
use crate::ast::{self, Nd};
use crate::langs::script::pattern::{self, Match, Pattern};
use crate::langs::script::value::{
    fits, put, short, Http, MapVal, Scope, Slot, SymKind, Ty, Val, MOST_ITEMS, MOST_TEXT,
};
use crate::langs::script::{clean_path, dir_of};
use crate::model::{is_unknown_schema, unknown_schema, Scheme};

const BACKTICK: char = '\x60';

impl Js {
    pub fn eval(&self, nd: &Nd, scope: &Rc<Scope>) -> Val {
        if self.too_deep(Some(nd)) {
            return Val::opaque(Some(nd));
        }
        match nd.kind() {
            "identifier" | "shorthand_property_identifier" | "undefined" => self
                .name_in(nd.text(), scope)
                .unwrap_or_else(|| Val::opaque(Some(nd))),
            "string" => Val::str(unescape(nd)),
            "template_string" => self.template(nd, scope),
            "number" => number(nd.text()),
            "true" => Val::Bool(true),
            "false" => Val::Bool(false),
            "null" => Val::Null,
            "regex" => {
                let pattern = nd.field_text("pattern");
                self.keep_flags(&pattern, &nd.field_text("flags"));
                Val::Regex(Rc::from(pattern))
            }
            "this" => scope.get("this").unwrap_or(Val::Nothing),
            "parenthesized_expression" | "non_null_expression" | "instantiation_expression" => {
                match nd.kids().first() {
                    Some(inner) => self.eval(inner, scope),
                    None => Val::Nothing,
                }
            }
            "yield_expression" => {
                let val = match nd.kids().first() {
                    Some(inner) => self.eval(inner, scope),
                    None => Val::Nothing,
                };
                self.yielded(&val, nd.has_token("*"));
                val
            }
            "await_expression" => match nd.kids().first() {
                Some(inner) => self.eval(inner, scope),
                None => Val::Nothing,
            },
            "as_expression" | "satisfies_expression" => {
                let kids = nd.kids();
                let Some(inner) = kids.first() else {
                    return Val::Nothing;
                };
                let val = self.eval(inner, scope);
                match kids.get(1) {
                    // (['GET', 'PUT'] as string[]).includes(...): the words tell more.
                    _ if val.items().iter().any(|v| v.as_str().is_some()) => val,
                    Some(ty) if nd.is("as_expression") && ty.text() != "const" => {
                        self.with_type(val, ty, scope)
                    }
                    _ => val,
                }
            }
            "type_assertion" => {
                let kids = nd.kids();
                let Some(inner) = kids.last() else {
                    return Val::Nothing;
                };
                let val = self.eval(inner, scope);
                let ty = kids.first().filter(|_| kids.len() > 1);
                let ty = ty.map(|t| {
                    if t.is("type_arguments") {
                        t.kids().first().cloned()
                    } else {
                        Some(t.clone())
                    }
                });
                match ty.flatten() {
                    Some(ty) if ty.text() != "const" => self.with_type(val, &ty, scope),
                    _ => val,
                }
            }
            "sequence_expression" => {
                let mut last = Val::Nothing;
                for kid in nd.kids() {
                    last = self.eval(&kid, scope);
                }
                last
            }
            "array" => Val::list(self.arguments(nd, scope)),
            "object" => self.object(nd, scope),
            "arrow_function"
            | "function_expression"
            | "function"
            | "generator_function"
            | "function_declaration"
            | "generator_function_declaration" => self.function(nd, scope, &nd.field_text("name")),
            "class" | "class_declaration" | "abstract_class_declaration" => {
                self.class(nd, scope, Vec::new())
            }
            "member_expression" => {
                match nd.text() {
                    "import.meta.url" | "import.meta.filename" => {
                        return Val::str(format!("/{}", nd.f.rel));
                    }
                    "import.meta.dirname" | "import.meta.dir" => {
                        return Val::str(format!("/{}", dir_of(&nd.f.rel)));
                    }
                    "import.meta.glob" => return Val::ext("%global", &["import", "meta", "glob"]),
                    "import.meta.env" => return Val::ext("%global", &["process", "env"]),
                    _ => {}
                }
                let Some(object) = nd.field("object") else {
                    return Val::opaque(Some(nd));
                };
                let name = nd.field_text("property");
                if object.is("super") {
                    return match scope.get("this") {
                        Some(this) => self.get(&this, &name, Some(nd)),
                        None => Val::opaque(Some(nd)),
                    };
                }
                let owner = self.eval(&object, scope);
                self.get(&owner, &name, Some(nd))
            }
            "subscript_expression" => {
                let (Some(object), Some(index)) = (nd.field("object"), nd.field("index")) else {
                    return Val::opaque(Some(nd));
                };
                let owner = self.eval(&object, scope);
                let key = self.eval(&index, scope);
                if matches!(key.as_http(), Some(Http::Method)) {
                    if let Some(found) = self.by_method(&owner) {
                        return found;
                    }
                }
                match key.display() {
                    Some(name) => self.get(&owner, &name, Some(nd)),
                    None => match &owner {
                        // An entry chosen at run time is any of them.
                        Val::Map(map) if !map.items.borrow().is_empty() => {
                            let mut all: Vec<Val> =
                                map.items.borrow().iter().map(|(_, v)| v.clone()).collect();
                            if self.following() {
                                all.push(Val::Nothing);
                            }
                            Val::one_of(all)
                        }
                        Val::List(_) => self.element_of(&owner),
                        Val::Sym(sym) if sym.ty.is_some() => self.element_of(&owner),
                        _ => {
                            if let Some(what) = owner.as_http() {
                                self.whole_part(what);
                            }
                            Val::opaque(Some(nd))
                        }
                    },
                }
            }
            "call_expression" => self.call_expression(nd, scope),
            "new_expression" => {
                let Some(callee) = nd.field("constructor") else {
                    return Val::opaque(Some(nd));
                };
                let args = match nd.field("arguments") {
                    Some(list) => self.arguments(&list, scope),
                    None => Vec::new(),
                };
                let made = self.eval(&callee, scope);
                let val = self.construct_val(&made, args, nd);
                if let Some(kinds) = nd.field("type_arguments") {
                    if let Some(ty) = kinds.kids().last() {
                        self.holds(&val, self.type_here(ty, scope));
                    }
                }
                val
            }
            "assignment_expression" => {
                let val = match nd.field("right") {
                    Some(right) => self.eval(&right, scope),
                    None => Val::Nothing,
                };
                if let Some(left) = nd.field("left") {
                    self.assign(&left, val.clone(), scope);
                }
                val
            }
            "augmented_assignment_expression" => {
                let (Some(left), Some(right)) = (nd.field("left"), nd.field("right")) else {
                    return Val::Nothing;
                };
                let old = self.eval(&left, scope);
                let new = self.eval(&right, scope);
                let op = nd
                    .field("operator")
                    .map(|o| o.text().to_owned())
                    .unwrap_or_default();
                let val = match op.as_str() {
                    "+=" => add(&old, &new, nd),
                    "||=" | "??=" => {
                        if old.truthy() == Some(true) {
                            old
                        } else {
                            new
                        }
                    }
                    "&&=" => new,
                    _ => Val::shaped(json!({"type": "number"})),
                };
                self.assign(&left, val.clone(), scope);
                val
            }
            "update_expression" => {
                let Some(target) = nd.field("argument") else {
                    return Val::Nothing;
                };
                let old = self.eval(&target, scope);
                let up = nd.has_token("++");
                let new = match old.as_int() {
                    Some(i) => Val::Num((if up { i + 1 } else { i - 1 }) as f64),
                    None => Val::shaped(json!({"type": "number"})),
                };
                self.assign(&target, new, scope);
                old
            }
            "unary_expression" => self.unary(nd, scope),
            "binary_expression" => self.binary(nd, scope),
            "ternary_expression" => {
                let known = nd
                    .field("condition")
                    .and_then(|c| self.condition(&c, scope));
                let part = |name: &str| match nd.field(name) {
                    Some(p) => self.eval(&p, scope),
                    None => Val::Nothing,
                };
                // Array.isArray(x) ? x : [x]
                let listed = nd.field("condition").is_some_and(|c| {
                    let plain = c.text().trim_matches(['(', ')']).trim();
                    plain.strip_prefix("Array.isArray(").is_some_and(|rest| {
                        rest.trim_end_matches(')').trim() == nd.field_text("consequence").trim()
                    })
                });
                if let (true, None, true) = (listed, known, self.following()) {
                    let first = part("consequence");
                    if let Some(Http::Field(slot, name)) = first.as_http() {
                        let (slot, name) = (*slot, name.clone());
                        self.learned("sure", slot, &name);
                        let item = if slot == Slot::Body {
                            unknown_schema()
                        } else {
                            json!({"type": "string"})
                        };
                        let first = Val::shaped(json!({"type": "array", "items": item}));
                        return Val::one_of(vec![first, part("alternative")]);
                    }
                }
                match known {
                    Some(true) => part("consequence"),
                    Some(false) => part("alternative"),
                    None => {
                        let first = part("consequence");
                        let second = part("alternative");
                        if self.following() && (self.refuses(&first) || self.refuses(&second)) {
                            if let Some(condition) = nd.field("condition") {
                                self.guarded(&condition, scope, Vec::new());
                            }
                        }
                        Val::one_of(vec![first, second])
                    }
                }
            }
            "spread_element" => match nd.kids().first() {
                Some(inner) => self.eval(inner, scope),
                None => Val::Nothing,
            },
            _ => Val::opaque(Some(nd)),
        }
    }

    fn template(&self, nd: &Nd, scope: &Rc<Scope>) -> Val {
        let text = nd.text();
        let mut out = String::new();
        let mut known = true;
        // Pieces between the substitutions are taken from the source itself:
        // the grammars differ in how they name them.
        let mut rest = text
            .strip_prefix(BACKTICK)
            .and_then(|t| t.strip_suffix(BACKTICK))
            .unwrap_or(text);
        for kid in nd.kids() {
            if !kid.is("template_substitution") {
                continue;
            }
            let written = kid.text();
            let Some(at) = rest.find(written) else {
                known = false;
                break;
            };
            out.push_str(&plain_escapes(&rest[..at]));
            rest = &rest[at + written.len()..];
            let val = match kid.kids().first() {
                Some(inner) => self.eval(inner, scope),
                None => Val::Nothing,
            };
            match val.display() {
                Some(part) if out.len() <= MOST_TEXT => out.push_str(&part),
                _ => known = false,
            }
        }
        if !known {
            return Val::typed(Ty::Schema(Rc::new(json!({"type": "string"}))), Some(nd));
        }
        out.push_str(&plain_escapes(rest));
        Val::str(out)
    }

    fn object(&self, nd: &Nd, scope: &Rc<Scope>) -> Val {
        let made = Val::map(Vec::new());
        let Val::Map(map) = &made else { return made };
        *map.place.borrow_mut() = Some((nd.f.rel.clone(), nd.line()));
        for item in nd.kids() {
            match item.kind() {
                "pair" => {
                    let (Some(key), Some(value)) = (item.field("key"), item.field("value")) else {
                        continue;
                    };
                    let name = self.property_name(&key, scope);
                    let mut val = self.eval(&value, scope);
                    if let Val::Func(func) = &val {
                        if func.name.is_empty() {
                            val = self.function(&func.nd, &func.scope, &name);
                        }
                    }
                    map.set(&name, val);
                }
                "shorthand_property_identifier" => {
                    let val = self.eval(&item, scope);
                    map.set(item.text(), val);
                }
                "method_definition" => {
                    let name = item
                        .field("name")
                        .map(|n| self.property_name(&n, scope))
                        .unwrap_or_default();
                    let func = self.function(&item, scope, &name);
                    if item.has_token("get") {
                        let val = self.call_method(&func, "call", vec![made.clone()], None);
                        map.set(&name, val);
                    } else {
                        map.set(&name, func);
                    }
                }
                "spread_element" => {
                    let val = match item.kids().first() {
                        Some(inner) => self.eval(inner, scope),
                        None => Val::Nothing,
                    };
                    self.merge(&made, &val);
                }
                _ => {}
            }
        }
        made
    }

    /// Copy the entries of one value into an object.
    fn merge(&self, into: &Val, from: &Val) {
        let Val::Map(map) = into else {
            match into {
                Val::OneOf(all) => {
                    for one in all.iter() {
                        self.merge(one, from);
                    }
                }
                _ => {
                    if let Some(what) = from.as_http() {
                        self.whole_part(what);
                    }
                }
            }
            return;
        };
        self.keep(into);
        match from {
            Val::Map(other) => {
                let items = other.items.borrow().clone();
                for (key, val) in items {
                    map.set(&key, val);
                }
                if other.open.get() {
                    map.open.set(true);
                }
            }
            Val::Inst(inst) => {
                let items = inst.props.borrow().clone();
                for (key, val) in items {
                    map.set(&key, val);
                }
            }
            Val::Module(id) => {
                for (key, val) in self.module_map(*id) {
                    map.set(&key, val);
                }
            }
            Val::OneOf(all) => {
                // Entries that only some of them have are not always there.
                let mut some: Vec<(String, Vec<Val>)> = Vec::new();
                for one in all.iter() {
                    let part = Val::map(Vec::new());
                    self.merge(&part, one);
                    if matches!(&part, Val::Map(p) if p.open.get()) {
                        map.open.set(true);
                    }
                    for (key, val) in part.entries() {
                        match some.iter_mut().find(|(k, _)| *k == key) {
                            Some((_, vals)) => vals.push(val),
                            None => some.push((key, vec![val])),
                        }
                    }
                }
                for (key, mut vals) in some {
                    if vals.len() < all.len() {
                        vals.push(map.get(&key).unwrap_or(Val::Nothing));
                    }
                    map.set(&key, Val::one_of(vals));
                }
            }
            Val::Nothing | Val::Null | Val::Bool(_) => {}
            other => {
                if let Some(what) = other.as_http() {
                    if *what == Http::Params {
                        for name in self.path_names() {
                            map.set(&name, self.field(Slot::Path, &name));
                        }
                        return;
                    }
                    self.whole_part(what);
                    if *what == Http::Body && self.merge_declared(map) {
                        return;
                    }
                }
                if let Some(ty) = other.as_sym().and_then(|s| s.ty.clone()) {
                    let fields = self.type_fields(&ty);
                    if !fields.is_empty() {
                        for (key, ty, _) in fields {
                            map.set(&key, Val::typed(ty, None));
                        }
                        return;
                    }
                }
                map.open.set(true);
            }
        }
    }

    /// Notes that reflect-metadata keeps on classes and their methods.
    fn kept_note(&self, name: &str, args: &[Val]) -> Option<Val> {
        let define = name == "defineMetadata";
        let skip = usize::from(define);
        let key = args.first()?;
        let member = args.get(2 + skip).filter(|m| !m.is_nothing());
        let slot = format!(
            "%note:{}:{}",
            member.map(entry_key).unwrap_or_default(),
            entry_key(key)
        );
        let on = args.get(1 + skip)?;
        if define {
            let val = args.get(1)?.clone();
            match on {
                Val::Class(class) => put(&mut class.statics.borrow_mut(), &slot, val),
                Val::Inst(inst) => put(&mut inst.class.statics.borrow_mut(), &slot, val),
                Val::Func(func) => put(&mut func.props.borrow_mut(), &slot, val),
                _ => return None,
            }
            return Some(Val::Nothing);
        }
        let found = match on {
            Val::Class(class) => class.find_fixed(&slot),
            Val::Inst(inst) => inst.class.find_fixed(&slot),
            Val::Func(func) => func.prop(&slot),
            _ => return None,
        };
        Some(if name.starts_with("has") {
            Val::Bool(found.is_some())
        } else {
            found.unwrap_or(Val::Nothing)
        })
    }

    /// The fields of a body that is declared are known.
    fn merge_declared(&self, into: &Rc<MapVal>) -> bool {
        let declared = self
            .records
            .borrow()
            .last()
            .and_then(|r| r.bodies.first().map(|b| b.schema.clone()));
        let Some(schema) = declared.map(|s| self.settled(&s)) else {
            return false;
        };
        let Some(fields) = schema.get("properties").and_then(Value::as_object) else {
            return false;
        };
        let needed: Vec<&str> = schema
            .get("required")
            .and_then(Value::as_array)
            .map(|r| r.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default();
        for (name, field) in fields {
            let mut vals = vec![Val::shaped(field.clone())];
            if !needed.contains(&name.as_str()) {
                vals.push(into.get(name).unwrap_or(Val::Nothing));
            }
            into.set(name, Val::one_of(vals));
        }
        true
    }

    fn construct_val(&self, made: &Val, args: Vec<Val>, nd: &Nd) -> Val {
        if self.container_module(made, &args) {
            return Val::opaque(Some(nd));
        }
        match made {
            Val::Class(class) => self.instance(class, args, Some(nd)),
            Val::Func(func) => {
                // A constructor function with methods on its prototype.
                let this = Val::map(vec![(super::errors::MADE.to_owned(), Val::Bool(true))]);
                if let Some(proto) = func.prop("prototype") {
                    self.merge(&this, &proto);
                }
                let given = self.call_func(func, args, Some(this.clone()), Some(nd));
                match given {
                    Val::Nothing => this,
                    other if other.is_opaque() => this,
                    other => other,
                }
            }
            Val::Sym(_) => match made.ext_name() {
                Some(("%global", name)) => self.new_global(&name, args, nd),
                _ => self.library_call(made, args, Some(nd)),
            },
            Val::OneOf(_) => self.call_val(made, args, Some(nd)),
            _ => {
                self.outside(&args);
                Val::opaque(Some(nd))
            }
        }
    }

    fn new_global(&self, name: &str, args: Vec<Val>, nd: &Nd) -> Val {
        match name {
            "Proxy" => {
                let trap = args.get(1).and_then(|h| h.entry("get"));
                match trap {
                    Some(trap) if trap.is_callable() && !self.following() => Val::map(vec![
                        ("%target".to_owned(), args[0].clone()),
                        ("%proxy".to_owned(), trap),
                    ]),
                    _ => args.first().cloned().unwrap_or(Val::Nothing),
                }
            }
            "Map" | "WeakMap" => {
                let mut items = Vec::new();
                if let Some(first) = args.first() {
                    for pair in first.items() {
                        let pair = pair.items();
                        if let (Some(key), Some(val)) = (pair.first(), pair.get(1)) {
                            items.push((entry_key(key), val.clone()));
                        }
                    }
                }
                Val::map(items)
            }
            "Set" | "Array" => match args.first() {
                Some(Val::List(items)) => Val::list(items.borrow().clone()),
                Some(Val::Num(_)) | None => Val::list(Vec::new()),
                Some(_) => Val::list(args),
            },
            "Promise" => {
                // The value given to resolve is what waiting for it gives.
                let Some(run) = args.first() else {
                    return Val::opaque(Some(nd));
                };
                let slot = Val::map(Vec::new());
                let done = Val::member(slot.clone(), "%resolve", None);
                self.call_val(run, vec![done, Val::ext("%global", &["%reject"])], Some(nd));
                slot.entry("value").unwrap_or_else(|| Val::opaque(Some(nd)))
            }
            "Date" => Val::shaped(json!({"type": "string", "format": "date-time"})),
            "Response" => self.web_reply(&args, None),
            "Error" | "TypeError" | "RangeError" => Val::map(vec![
                ("%error".to_owned(), Val::str(name)),
                ("name".to_owned(), Val::str(name)),
                (
                    "message".to_owned(),
                    args.first().cloned().unwrap_or_else(|| Val::str("")),
                ),
                ("stack".to_owned(), Val::shaped(json!({"type": "string"}))),
            ]),
            "URL" => match args.first() {
                Some(first) if matches!(first.as_http(), Some(Http::Url | Http::Path)) => {
                    Val::http(Http::Url)
                }
                Some(first) => match (first.as_str(), args.get(1).and_then(Val::as_str)) {
                    (Some(path), Some(base)) => {
                        // new URL('./routes', import.meta.url) names a file.
                        let joined = clean_path(&format!("{}/{path}", dir_of(&base)));
                        let full = Val::str(format!("/{}", joined.unwrap_or_default()));
                        Val::map(vec![
                            ("pathname".to_owned(), full.clone()),
                            ("href".to_owned(), full),
                        ])
                    }
                    _ => Val::opaque(Some(nd)),
                },
                None => Val::opaque(Some(nd)),
            },
            "URLSearchParams" => match args.first().and_then(Val::as_http) {
                Some(Http::Url | Http::Query) => Val::http(Http::Query),
                _ => Val::opaque(Some(nd)),
            },
            _ => {
                self.outside(&args);
                Val::opaque(Some(nd))
            }
        }
    }

    fn unary(&self, nd: &Nd, scope: &Rc<Scope>) -> Val {
        let val = match nd.field("argument") {
            Some(arg) => self.eval(&arg, scope),
            None => Val::Nothing,
        };
        let op = nd
            .field("operator")
            .map(|o| o.text().to_owned())
            .unwrap_or_default();
        match op.as_str() {
            "!" => match val.truthy() {
                Some(b) => Val::Bool(!b),
                None => Js::boolean(),
            },
            "-" => match val {
                Val::Num(n) => Val::Num(-n),
                _ => Val::shaped(json!({"type": "number"})),
            },
            "+" => match &val {
                Val::Num(_) => val,
                Val::Str(s) => number(s),
                other => {
                    if let Some(Http::Field(slot, name)) = other.as_http().cloned() {
                        self.note(|r| r.refine(slot, &name, json!({"type": "number"})));
                    }
                    Val::shaped(json!({"type": "number"}))
                }
            },
            "typeof" => match &val {
                Val::Str(_) => Val::str("string"),
                Val::Num(_) | Val::Int(_) => Val::str("number"),
                Val::Bool(_) => Val::str("boolean"),
                Val::Func(_) | Val::Class(_) => Val::str("function"),
                Val::Nothing => Val::str("undefined"),
                Val::Map(_) | Val::List(_) | Val::Null | Val::Inst(_) => Val::str("object"),
                _ if self.following() => Val::shaped(json!({"type": "string"})),
                _ => Val::opaque(Some(nd)),
            },
            "void" => Val::Nothing,
            _ => val,
        }
    }

    fn binary(&self, nd: &Nd, scope: &Rc<Scope>) -> Val {
        let (Some(left_nd), Some(right_nd)) = (nd.field("left"), nd.field("right")) else {
            return Val::opaque(Some(nd));
        };
        let op = nd
            .field("operator")
            .map(|o| o.text().to_owned())
            .unwrap_or_default();
        let left = self.eval(&left_nd, scope);
        match op.as_str() {
            "&&" => match left.truthy() {
                Some(false) => left,
                Some(true) => self.eval(&right_nd, scope),
                None => {
                    self.unsure.set(self.unsure.get() + 1);
                    let right = self.eval(&right_nd, scope);
                    self.unsure.set(self.unsure.get() - 1);
                    right
                }
            },
            "||" | "??" => {
                let decided = if op == "??" {
                    match &left {
                        Val::Sym(_) | Val::OneOf(_) => None,
                        other => Some(!other.is_nothing()),
                    }
                } else {
                    left.truthy()
                };
                match decided {
                    Some(true) => left,
                    Some(false) => self.eval(&right_nd, scope),
                    None => {
                        let right = self.eval(&right_nd, scope);
                        self.either(left, right)
                    }
                }
            }
            "+" => {
                let right = self.eval(&right_nd, scope);
                add(&left, &right, nd)
            }
            "===" | "==" | "!==" | "!=" => {
                let right = self.eval(&right_nd, scope);
                self.learn_type(&left_nd, &right, scope);
                self.learn_type(&right_nd, &left, scope);
                self.learn_login(nd, &left, &right);
                for (path, other, code) in [(&left, &right, &right_nd), (&right, &left, &left_nd)] {
                    if Js::is_path(path) {
                        self.path_asked(other, code.text(), &nd.f.rel, nd.line());
                    }
                }
                let equal = self.compare(&left, &right);
                match equal {
                    Some(b) => Val::Bool(b == op.starts_with('=')),
                    None => Js::boolean(),
                }
            }
            "<" | ">" | "<=" | ">=" => {
                let right = self.eval(&right_nd, scope);
                match (left.as_int(), right.as_int()) {
                    (Some(a), Some(b)) => Val::Bool(match op.as_str() {
                        "<" => a < b,
                        ">" => a > b,
                        "<=" => a <= b,
                        _ => a >= b,
                    }),
                    _ => Js::boolean(),
                }
            }
            "in" | "instanceof" => {
                let right = self.eval(&right_nd, scope);
                let a_file = right.ext_name().is_some_and(|(pkg, name)| {
                    matches!(name.as_str(), "File" | "Blob")
                        && (pkg == "%global" || pkg.ends_with("buffer"))
                });
                if let (true, Some(Http::Field(slot, name))) = (a_file, left.as_http().cloned()) {
                    self.refine_unknown(slot, &name, json!({"type": "string", "format": "binary"}));
                }
                if let (Some(is), true) = (self.instance_of(&left, &right), op == "instanceof") {
                    return Val::Bool(is);
                }
                match (&right, left.as_str()) {
                    (Val::Map(map), Some(key)) if op == "in" && !map.open.get() => {
                        Val::Bool(map.get(&key).is_some())
                    }
                    _ => Js::boolean(),
                }
            }
            "-" | "*" | "/" | "%" => {
                let right = self.eval(&right_nd, scope);
                match (left.as_int(), right.as_int(), op.as_str()) {
                    (Some(a), Some(b), "-") => Val::Num((a - b) as f64),
                    (Some(a), Some(b), "*") => Val::Num(a as f64 * b as f64),
                    (Some(a), Some(b), "%") if b != 0 => Val::Num((a % b) as f64),
                    _ => Val::shaped(json!({"type": "number"})),
                }
            }
            _ => {
                self.eval(&right_nd, scope);
                Val::shaped(json!({"type": "number"}))
            }
        }
    }

    /// The first of two when it is set, otherwise the second.
    fn either(&self, left: Val, right: Val) -> Val {
        if let Some(Http::Field(slot, name)) = left.as_http().cloned() {
            self.field_default(slot, &name, &right);
            return left;
        }
        // req.body || {} is still the body.
        if left.as_http().is_some() {
            return left;
        }
        if self.following() {
            // map.get(key) ?? null
            if let (Val::OneOf(all), Val::Null) = (&left, &right) {
                let mut all = all.to_vec();
                all.retain(|v| !matches!(v, Val::Nothing));
                all.push(Val::Null);
                return Val::one_of(all);
            }
            let typed = left.as_sym().is_some_and(|s| s.ty.is_some());
            if typed || right.is_nothing() {
                return left;
            }
            if left.is_opaque() || left.as_sym().is_some() {
                // The type of the fallback is the type of the whole.
                return match crate::langs::script::record::scalar_schema(&right) {
                    Some(schema) if !right.is_nothing() => Val::shaped(schema),
                    _ => right,
                };
            }
            return Val::one_of(vec![left, right]);
        }
        if right.is_nothing() || right.is_opaque() {
            return left;
        }
        if left.as_sym().is_some() {
            self.default_taken(&left, &right);
            return right;
        }
        Val::one_of(vec![left, right])
    }

    /// handlers[req.method]: the keys are the methods that are answered.
    fn by_method(&self, table: &Val) -> Option<Val> {
        let Val::Map(map) = table else { return None };
        let rows: Vec<(String, Val)> = map
            .items
            .borrow()
            .iter()
            .filter(|(key, _)| super::routers::verb(key).is_some_and(|v| v != "ANY"))
            .map(|(key, val)| (key.to_uppercase(), val.clone()))
            .collect();
        if rows.is_empty() || !self.following() {
            return None;
        }
        self.note(|r| {
            for (key, _) in &rows {
                push_new(&mut r.methods, key.clone());
            }
        });
        Some(match self.method_now() {
            Some(now) => rows
                .into_iter()
                .find(|(key, _)| *key == now)
                .map_or(Val::Nothing, |(_, val)| val),
            None => Val::one_of(rows.into_iter().map(|(_, val)| val).collect()),
        })
    }

    pub fn compare(&self, left: &Val, right: &Val) -> Option<bool> {
        for (a, b) in [(left, right), (right, left)] {
            if let (Some(Http::CookieName), Some(name)) = (a.as_http(), b.as_str()) {
                self.field(Slot::Cookie, &name);
                return None;
            }
            if !matches!(a.as_http(), Some(Http::Method)) {
                continue;
            }
            if let Some(name) = b.as_str() {
                self.note(|r| push_new(&mut r.methods, name.to_uppercase()));
                if let Some(now) = self.method_now() {
                    return Some(now == name.to_uppercase());
                }
            }
            return None;
        }
        for (a, b) in [(left, right), (right, left)] {
            if let (Some(Http::Path), Some(text)) = (a.as_http(), b.as_str()) {
                return self.path_is(&text);
            }
            if matches!(a.as_http(), Some(Http::Path)) && b.as_sym().is_some() {
                // A path from the settings is not one of those listed here.
                return self.path_is_foreign();
            }
        }
        if let (Some(a), Some(b)) = (left.display(), right.display()) {
            return Some(a == b);
        }
        match (left, right) {
            (Val::Sym(_) | Val::OneOf(_), _) | (_, Val::Sym(_) | Val::OneOf(_)) => None,
            (a, b) if a.is_nothing() || b.is_nothing() => Some(a.is_nothing() && b.is_nothing()),
            (a, b) => Some(a.address() != 0 && a.address() == b.address()),
        }
    }

    /// typeof x === 'string' tells what the code takes x for.
    fn learn_type(&self, side: &Nd, word: &Val, scope: &Rc<Scope>) {
        if !self.following() || !side.is("unary_expression") {
            return;
        }
        if side.field("operator").is_none_or(|o| o.text() != "typeof") {
            return;
        }
        let (Some(arg), Some(word)) = (side.field("argument"), word.as_str()) else {
            return;
        };
        let schema = match word.as_str() {
            "string" | "number" | "boolean" => json!({"type": word}),
            _ => return,
        };
        if let Some(Http::Field(slot, name)) = self.eval(&arg, scope).as_http().cloned() {
            self.refine_unknown(slot, &name, schema);
        }
    }

    /// if (!name) return ... : what comes after it has a name.
    pub fn turned_away(&self, condition: &Nd, scope: &Rc<Scope>) {
        if self.too_deep(Some(condition)) {
            return;
        }
        let sides = || Some((condition.field("left")?, condition.field("right")?));
        let checked = match condition.kind() {
            "parenthesized_expression" => {
                for kid in condition.kids() {
                    self.turned_away(&kid, scope);
                }
                None
            }
            "unary_expression" if condition.text().starts_with('!') => condition.field("argument"),
            "binary_expression" => {
                let Some((left, right)) = sides() else { return };
                let op = condition.field("operator");
                match op.as_ref().map_or("", |o| o.text()) {
                    "||" => {
                        self.turned_away(&left, scope);
                        self.turned_away(&right, scope);
                        None
                    }
                    "===" | "==" => {
                        matches!(right.text(), "undefined" | "null" | "''" | "\"\"").then_some(left)
                    }
                    "!==" | "!=" if left.is("unary_expression") => left.field("argument"),
                    _ => None,
                }
            }
            _ => None,
        };
        let checked = checked.filter(|c| matches!(c.kind(), "identifier" | "member_expression"));
        if let Some(name) = checked.as_ref().filter(|c| c.is("identifier")) {
            if let Val::OneOf(all) = self.eval(name, scope) {
                let mut left = all.to_vec();
                left.retain(|v| !matches!(v, Val::Nothing | Val::Null));
                if left.len() < all.len() && !left.is_empty() {
                    self.assign(name, Val::one_of(left), scope);
                }
            }
        }
        if let Some(Http::Field(slot, name)) =
            checked.and_then(|c| self.eval(&c, scope).as_http().cloned())
        {
            self.learned("sure", slot, &name);
        }
    }

    /// Whoever does not pass this condition is told to log in: what it looks
    /// at is the login.
    pub fn guarded(&self, condition: &Nd, scope: &Rc<Scope>, reads: Vec<(Slot, String)>) {
        let mut found = reads;
        self.looked_at(condition, scope, &mut found, 0);
        for (slot, name) in found {
            if name.eq_ignore_ascii_case("authorization") {
                continue;
            }
            let scheme = match slot {
                Slot::Header => Scheme::Header(name),
                Slot::Cookie => Scheme::Cookie(name),
                _ => continue,
            };
            self.note(|r| {
                if !r.guards.contains(&scheme) {
                    r.guards.push(scheme);
                }
            });
        }
    }

    /// The headers and cookies an expression is about.
    fn looked_at(&self, nd: &Nd, scope: &Rc<Scope>, out: &mut Vec<(Slot, String)>, depth: u32) {
        if depth > 8 {
            return;
        }
        if matches!(
            nd.kind(),
            "identifier" | "member_expression" | "subscript_expression"
        ) {
            if let Some(Http::Field(slot, name)) = self.eval(nd, scope).as_http() {
                out.push((*slot, name.clone()));
            }
            return;
        }
        if matches!(
            nd.kind(),
            "arrow_function" | "function_expression" | "string"
        ) {
            return;
        }
        if nd.is("call_expression") {
            // jar.get('sid') is about its arguments and jar, not about get.
            let object = super::interp::callee_of(nd).and_then(|f| f.field("object"));
            for part in [object, nd.field("arguments")].into_iter().flatten() {
                self.looked_at(&part, scope, out, depth + 1);
            }
            return;
        }
        for kid in nd.kids() {
            self.looked_at(&kid, scope, out, depth + 1);
        }
    }

    /// The type of something the client sends, when nothing said it before.
    pub fn refine_unknown(&self, slot: Slot, name: &str, schema: Value) {
        self.note(|r| {
            let open = r
                .reads
                .iter()
                .any(|x| x.slot == slot && x.name == name && is_unknown_schema(&x.schema));
            let file = schema.get("format") == Some(&json!("binary"));
            if open || file {
                r.refine(slot, name, schema);
            }
        });
    }

    /// header === 'Bearer ' + token
    fn learn_login(&self, nd: &Nd, left: &Val, right: &Val) {
        let header = |v: &Val| {
            matches!(v.as_http(), Some(Http::Field(Slot::Header, name))
                if name.eq_ignore_ascii_case("authorization"))
        };
        let other = match (header(left), header(right)) {
            (true, false) => right,
            (false, true) => left,
            _ => return,
        };
        let mut text = other.as_str().unwrap_or_default();
        text.push_str(nd.text());
        if let Some(at) = other.as_sym().and_then(|s| s.at.as_ref()) {
            text.push_str(at.text());
        }
        self.learn_scheme(&text);
    }

    /// The word in front of what an authorization header carries.
    pub fn learn_scheme(&self, text: &str) {
        let low = text.to_lowercase();
        if low.contains("bearer") {
            self.note(|r| r.scheme(Scheme::Bearer));
        } else if low.contains("basic") {
            self.note(|r| r.scheme(Scheme::Basic));
        }
    }

    /// What methods of texts, lists and dates give, whatever they are called on.
    pub fn sure_method(
        &self,
        owner: &Val,
        name: &str,
        args: &[Val],
        at: Option<&Nd>,
    ) -> Option<Val> {
        let schema = owner
            .as_sym()
            .and_then(|s| s.ty.as_ref())
            .map(|ty| self.settled(&self.type_schema(ty)));
        let kind = schema
            .as_ref()
            .and_then(|s| s.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("");
        let text = || Val::shaped(json!({"type": "string"}));
        Some(match name {
            "trim" | "trimStart" | "trimEnd" | "toLowerCase" | "toUpperCase" | "padStart"
            | "padEnd" | "toFixed" | "toLocaleLowerCase" | "toLocaleUpperCase" | "charAt"
            | "toLocaleString" | "toLocaleDateString" | "toPrecision" => text(),
            "toISOString" => Val::shaped(json!({"type": "string", "format": "date-time"})),
            "replace" | "replaceAll" | "slice" | "substring" | "substr" | "repeat"
            | "normalize" | "concat"
                if kind == "string" =>
            {
                text()
            }
            "toString" if matches!(kind, "string" | "number" | "integer") => text(),
            "split" if kind == "string" || args.first().and_then(Val::as_str).is_some() => {
                Val::shaped(json!({"type": "array", "items": {"type": "string"}}))
            }
            "startsWith" | "endsWith" | "includes" | "some" | "every" => {
                self.outside(args);
                Js::boolean()
            }
            "getTime" | "valueOf" if kind == "string" => Js::whole_number(),
            // What a function gives for each of them is known, though they are not.
            "map" => {
                let run = args.first().filter(|a| a.is_callable())?;
                let item = self.element_of(owner);
                Val::list(vec![self.call_val(run, vec![item, Js::whole_number()], at)])
            }
            "filter" if args.first().is_some_and(Val::is_callable) => {
                let run = args.first()?;
                let item = self.element_of(owner);
                self.call_val(run, vec![item, Js::whole_number()], at);
                match kind {
                    "array" => owner.clone(),
                    _ => Val::shaped(json!({"type": "array", "items": unknown_schema()})),
                }
            }
            _ => return None,
        })
    }

    // ----- Built-in methods -----

    pub fn builtin_method(&self, owner: &Val, name: &str, args: Vec<Val>, at: Option<&Nd>) -> Val {
        match owner {
            Val::Str(text) => self.text_method(text, name, &args, at),
            Val::List(_) => self.list_method(owner, name, args, at),
            Val::Map(map) if map.get("%reply").is_some() => {
                self.reply_method(owner, name, args, at)
            }
            Val::Map(map) => match name {
                // The address of a route of Remix 3.
                "href" if map.get("%pattern").is_some() => {
                    match map.get("%pattern").and_then(|p| p.as_str()) {
                        Some(path) if !path.contains([':', '*', '(']) => Val::str(path),
                        _ => Val::shaped(json!({"type": "string"})),
                    }
                }
                "delete" => {
                    self.keep(owner);
                    Js::boolean()
                }
                "has" if self.following() => Js::boolean(),
                "hasOwnProperty" | "has" => match args.first() {
                    Some(key) if !map.open.get() => Val::Bool(map.get(&entry_key(key)).is_some()),
                    _ => Js::boolean(),
                },
                "get" => match args.first() {
                    Some(key) if map.get(COOKIES).is_some() && key.as_str().is_some() => {
                        self.field(Slot::Cookie, &key.as_str().unwrap_or_default())
                    }
                    Some(key) => match map.get(&entry_key(key)) {
                        Some(val) => val,
                        // What it holds then was put there by other requests.
                        None if self.following() => {
                            let mut all: Vec<Val> =
                                map.items.borrow().iter().map(|(_, v)| v.clone()).collect();
                            if all.is_empty() {
                                return Val::opaque(at);
                            }
                            all.push(Val::Nothing);
                            Val::one_of(all)
                        }
                        None => Val::Nothing,
                    },
                    None => Val::Nothing,
                },
                "set" => {
                    self.keep(owner);
                    if let (Some(key), Some(val)) = (args.first(), args.get(1)) {
                        map.set(&cookie_key(key), val.clone());
                    }
                    owner.clone()
                }
                "%resolve" => {
                    map.set("value", args.into_iter().next().unwrap_or(Val::Nothing));
                    Val::Nothing
                }
                "keys" if self.following() => {
                    // The keys of a Map keep their own type.
                    let numbers = map
                        .items
                        .borrow()
                        .iter()
                        .any(|(k, _)| k == SAMPLE || k.parse::<f64>().is_ok());
                    if numbers {
                        Val::list(vec![Val::opaque(None)])
                    } else {
                        object_parts(owner, name)
                    }
                }
                "keys" | "values" | "entries" => object_parts(owner, name),
                "forEach" => {
                    let items = map.items.borrow().clone();
                    if let Some(run) = args.first() {
                        for (key, val) in items {
                            self.call_val(run, vec![val, Val::str(key)], at);
                        }
                    }
                    Val::Nothing
                }
                "toString" => Val::str(""),
                _ => {
                    self.outside(&args);
                    Val::opaque(at)
                }
            },
            Val::Regex(rule) => self.try_pattern(rule, name, args.first(), at),
            Val::Num(_) | Val::Int(_) | Val::Bool(_) => match name {
                "toFixed" => Val::shaped(json!({"type": "string"})),
                "toString" => owner.display().map_or(Val::opaque(at), Val::str),
                _ => Val::opaque(at),
            },
            _ => {
                self.outside(&args);
                Val::opaque(at)
            }
        }
    }

    /// /^a/.test(text)
    fn try_pattern(&self, rule: &str, name: &str, on: Option<&Val>, at: Option<&Nd>) -> Val {
        let known = match on {
            Some(Val::Str(text)) if name == "exec" => {
                return match Pattern::read(rule, &self.flags_of(rule))
                    .and_then(|p| p.places(text, 1))
                {
                    Some(all) => all.into_iter().next().map_or(Val::Null, match_value),
                    None => Val::opaque(at),
                };
            }
            Some(Val::Str(text)) => Pattern::read(rule, &self.flags_of(rule))
                .and_then(|p| Some(!p.places(text, 1)?.is_empty())),
            Some(other) => match other.as_http() {
                Some(Http::Path) => self.path_fits(rule, at),
                Some(Http::Field(Slot::Header, key)) if key.eq_ignore_ascii_case("cookie") => {
                    self.cookie_in(rule);
                    None
                }
                Some(Http::CookiePair) => {
                    self.cookie_in(rule);
                    None
                }
                Some(Http::Field(Slot::Header, key))
                    if key.eq_ignore_ascii_case("authorization") =>
                {
                    self.learn_scheme(rule);
                    None
                }
                Some(Http::Field(slot, key)) => {
                    let (slot, key) = (*slot, key.clone());
                    self.refine_unknown(slot, &key, json!({"type": "string"}));
                    None
                }
                _ => None,
            },
            None => None,
        };
        match (name, known) {
            ("test", Some(b)) => Val::Bool(b),
            (_, Some(false)) => Val::Null,
            ("test", None) => Js::boolean(),
            // Either nothing, or the texts of the groups
            ("exec", _) if self.following() => Val::one_of(vec![Val::Null, groups_of(rule)]),
            _ => Val::opaque(at),
        }
    }

    /// The letters after a regular expression; kept beside it.
    fn keep_flags(&self, pattern: &str, flags: &str) {
        let key = format!("flags:{pattern}");
        if !flags.is_empty() || self.shared.borrow().contains_key(&key) {
            self.shared.borrow_mut().insert(key, Val::str(flags));
        }
    }

    pub(super) fn flags_of(&self, pattern: &str) -> String {
        let kept = self
            .shared
            .borrow()
            .get(&format!("flags:{pattern}"))
            .and_then(Val::as_str);
        kept.unwrap_or_default()
    }

    fn text_method(&self, text: &str, name: &str, args: &[Val], at: Option<&Nd>) -> Val {
        let first = args.first().and_then(Val::as_str);
        let second = args.get(1).and_then(Val::as_str);
        match (name, first) {
            ("toString" | "valueOf" | "normalize", _) => Val::str(text),
            ("toLowerCase" | "toLocaleLowerCase", _) => Val::str(text.to_lowercase()),
            ("toUpperCase" | "toLocaleUpperCase", _) => Val::str(text.to_uppercase()),
            ("trim", _) => Val::str(text.trim()),
            ("trimStart", _) => Val::str(text.trim_start()),
            ("trimEnd", _) => Val::str(text.trim_end()),
            ("split", Some(by)) => Val::list(if by.is_empty() {
                text.chars().map(|c| Val::str(c.to_string())).collect()
            } else {
                text.split(by.as_str()).map(Val::str).collect()
            }),
            ("startsWith", Some(part)) => Val::Bool(text.starts_with(&part)),
            ("endsWith", Some(part)) => Val::Bool(text.ends_with(&part)),
            ("includes", Some(part)) => Val::Bool(text.contains(&part)),
            ("indexOf", Some(part)) => Val::Num(
                text.find(&part)
                    .map_or(-1.0, |i| text[..i].chars().count() as f64),
            ),
            ("concat", _) => {
                let mut out = text.to_owned();
                for arg in args {
                    match arg.display() {
                        Some(part) if out.len() <= MOST_TEXT => out.push_str(&part),
                        _ => return Val::opaque(at),
                    }
                }
                Val::str(out)
            }
            ("replace", Some(from)) if args.get(1).is_some_and(Val::is_callable) => {
                match text.contains(&from) {
                    true => match args
                        .get(1)
                        .and_then(|run| self.call_val(run, vec![Val::str(&from)], at).display())
                    {
                        Some(to) => Val::str(text.replacen(&from, &to, 1)),
                        None => Val::opaque(at),
                    },
                    false => Val::str(text),
                }
            }
            ("replace", Some(from)) => match second {
                Some(to) => Val::str(text.replacen(&from, &to, 1)),
                None => Val::opaque(at),
            },
            ("replaceAll", Some(from)) => match second {
                Some(to) if fits(text.len() / from.len().max(1) + 1, to.len()) => {
                    Val::str(text.replace(&from, &to))
                }
                _ => Val::opaque(at),
            },
            ("match" | "search", None) => match args.first() {
                Some(Val::Regex(rule)) if name == "match" => {
                    let flags = self.flags_of(rule);
                    let places = Pattern::read(rule, &flags)
                        .and_then(|p| p.places(text, if flags.contains('g') { 1_000 } else { 1 }));
                    match places {
                        Some(all) if all.is_empty() => Val::Null,
                        Some(all) if flags.contains('g') => {
                            Val::list(all.into_iter().map(|m| Val::str(m.whole)).collect())
                        }
                        Some(all) => all.into_iter().next().map_or(Val::Null, match_value),
                        None => Val::opaque(at),
                    }
                }
                _ => Val::opaque(at),
            },
            ("replace" | "replaceAll", None) => {
                let Some(Val::Regex(rule)) = args.first() else {
                    return Val::opaque(at);
                };
                let flags = self.flags_of(rule);
                let most = if flags.contains('g') { 1_000 } else { 1 };
                let made = Pattern::read(rule, &flags).and_then(|p| {
                    p.replaced(text, most, |one| match (&second, args.get(1)) {
                        (Some(to), _) => Some(pattern::filled(to, one)),
                        (None, Some(run)) if run.is_callable() => {
                            let mut given = vec![Val::str(&one.whole)];
                            given.extend(
                                one.groups
                                    .iter()
                                    .map(|g| g.as_ref().map_or(Val::Nothing, Val::str)),
                            );
                            self.call_val(run, given, at).display()
                        }
                        _ => None,
                    })
                });
                made.map_or(Val::opaque(at), Val::str)
            }
            ("split", None) if matches!(args.first(), Some(Val::Regex(_))) => {
                let Some(Val::Regex(rule)) = args.first() else {
                    return Val::opaque(at);
                };
                let places =
                    Pattern::read(rule, &self.flags_of(rule)).and_then(|p| p.places(text, 1_000));
                match places {
                    Some(all) if all.iter().all(|m| m.end > m.start) => {
                        let chars: Vec<char> = text.chars().collect();
                        let mut out = Vec::new();
                        let mut from = 0;
                        for one in all {
                            out.push(Val::str(chars[from..one.start].iter().collect::<String>()));
                            from = one.end;
                        }
                        out.push(Val::str(chars[from..].iter().collect::<String>()));
                        Val::list(out)
                    }
                    _ => Val::opaque(at),
                }
            }
            ("slice" | "substring" | "substr", _) => {
                let count = text.chars().count() as i64;
                let place = |i: i64| {
                    let i = if i < 0 { count + i } else { i };
                    i.clamp(0, count) as usize
                };
                let start = args.first().and_then(Val::as_int).unwrap_or(0);
                let end = args.get(1).and_then(Val::as_int);
                let from = place(start);
                let to = match (name, end) {
                    (_, None) => count as usize,
                    ("substr", Some(len)) => place(from as i64 + len.max(0)),
                    (_, Some(end)) => place(end),
                };
                Val::str(
                    text.chars()
                        .skip(from)
                        .take(to.saturating_sub(from))
                        .collect::<String>(),
                )
            }
            _ => Val::opaque(at),
        }
    }

    fn list_method(&self, owner: &Val, name: &str, args: Vec<Val>, at: Option<&Nd>) -> Val {
        let Val::List(cell) = owner else {
            return Val::opaque(at);
        };
        let items = cell.borrow().clone();
        let run = args.first().cloned();
        let call = |i: usize, item: &Val| match &run {
            Some(f) => self.call_val(f, vec![item.clone(), Val::Num(i as f64), owner.clone()], at),
            None => Val::Nothing,
        };
        if items.is_empty() && self.following() {
            // Other requests fill it, so what is done with its items counts.
            match name {
                "some" | "every" => {
                    call(0, &Val::opaque(None));
                    return Js::boolean();
                }
                "filter" => {
                    call(0, &Val::opaque(None));
                    return owner.clone();
                }
                "map" => return Val::list(vec![call(0, &Val::opaque(None))]),
                "flatMap" => return Val::list(self.spread(&call(0, &Val::opaque(None)))),
                "fill" => return Val::list(vec![args.first().cloned().unwrap_or(Val::Nothing)]),
                "keys" => return Val::list(vec![Js::whole_number()]),
                "forEach" => {
                    self.maybe_run(|| {
                        call(0, &Val::opaque(None));
                    });
                    return Val::Nothing;
                }
                "includes" | "has" => return Js::boolean(),
                "indexOf" => return Js::whole_number(),
                "pop" | "shift" | "at" => return Val::opaque(at),
                "join" => return Val::shaped(json!({"type": "string"})),
                _ => {}
            }
        }
        match name {
            "forEach" => {
                for (i, item) in items.iter().enumerate() {
                    call(i, item);
                }
                Val::Nothing
            }
            "map" => Val::list(items.iter().enumerate().map(|(i, v)| call(i, v)).collect()),
            "flatMap" => Val::list(
                items
                    .iter()
                    .enumerate()
                    .flat_map(|(i, v)| self.spread(&call(i, v)))
                    .collect(),
            ),
            "filter" => Val::list(
                items
                    .iter()
                    .enumerate()
                    .filter(|(i, v)| match &run {
                        // filter(Boolean) drops what is empty.
                        Some(f) if f.ext_name().is_some() => v.truthy() != Some(false),
                        _ => call(*i, v).truthy() != Some(false),
                    })
                    .map(|(_, v)| v.clone())
                    .collect(),
            ),
            "find" | "findLast" => {
                let mut maybe = Vec::new();
                for (i, item) in items.iter().enumerate() {
                    match call(i, item).truthy() {
                        Some(true) => return item.clone(),
                        Some(false) => {}
                        None if self.following() => maybe.push(item.clone()),
                        None => return item.clone(),
                    }
                }
                if !self.following() {
                    return Val::Nothing;
                }
                if items.is_empty() {
                    // It is filled while the program runs.
                    if let Some(f) = &run {
                        self.call_val(f, vec![Val::opaque(None)], at);
                    }
                    return Val::opaque(at);
                }
                if maybe.is_empty() {
                    maybe = items.clone();
                }
                maybe.push(Val::Nothing);
                Val::one_of(maybe)
            }
            "some" | "every" => {
                for (i, item) in items.iter().enumerate() {
                    match call(i, item).truthy() {
                        Some(b) if b == (name == "some") => return Val::Bool(b),
                        Some(_) => {}
                        None => return Js::boolean(),
                    }
                }
                Val::Bool(name == "every")
            }
            "reduce" => {
                let mut rest = items.iter();
                let mut sum = match args.get(1) {
                    Some(start) => start.clone(),
                    None => rest.next().cloned().unwrap_or(Val::Nothing),
                };
                for item in rest {
                    if let Some(f) = &run {
                        sum = self.call_val(f, vec![sum, item.clone()], at);
                    }
                }
                sum
            }
            "push" => {
                self.keep(owner);
                if cell.borrow().len() + args.len() > 10 * MOST_ITEMS {
                    if let Some(nd) = at {
                        self.look(nd, crate::langs::script::TOO_LONG);
                    }
                    return Val::opaque(at);
                }
                cell.borrow_mut().extend(args);
                Val::Num(cell.borrow().len() as f64)
            }
            "unshift" | "add" => {
                self.keep(owner);
                if name == "add" {
                    cell.borrow_mut().extend(args);
                } else {
                    let mut all = args;
                    all.extend(items);
                    *cell.borrow_mut() = all;
                }
                owner.clone()
            }
            "pop" => {
                self.keep(owner);
                let last = cell.borrow_mut().pop();
                last.unwrap_or(Val::Nothing)
            }
            "shift" => {
                if items.is_empty() {
                    return Val::Nothing;
                }
                self.keep(owner);
                cell.borrow_mut().remove(0)
            }
            "at" => {
                let i = args.first().and_then(Val::as_int).unwrap_or(0);
                let i = if i < 0 { i + items.len() as i64 } else { i };
                usize::try_from(i)
                    .ok()
                    .and_then(|i| items.get(i).cloned())
                    .unwrap_or(Val::Nothing)
            }
            "concat" => {
                let mut all = items;
                for arg in args {
                    all.extend(arg.items());
                }
                Val::joined_list(all)
            }
            "slice" => {
                let len = items.len() as i64;
                let place = |i: i64| (if i < 0 { i + len } else { i }).clamp(0, len) as usize;
                let from = place(args.first().and_then(Val::as_int).unwrap_or(0));
                let to = place(args.get(1).and_then(Val::as_int).unwrap_or(len));
                Val::list(
                    items
                        .into_iter()
                        .skip(from)
                        .take(to.saturating_sub(from))
                        .collect(),
                )
            }
            "reverse" | "toReversed" => Val::list(items.into_iter().rev().collect()),
            "sort" | "toSorted" => owner.clone(),
            "flat" => Val::joined_list(
                items
                    .iter()
                    .flat_map(|v| self.spread(v))
                    .take(MOST_ITEMS + 1)
                    .collect(),
            ),
            "fill" => {
                let with = args.first().cloned().unwrap_or(Val::Nothing);
                Val::list(vec![with; items.len().max(1)])
            }
            "keys" if self.following() => Val::list(vec![Js::whole_number()]),
            "entries" => Val::list(
                items
                    .into_iter()
                    .enumerate()
                    .map(|(i, v)| Val::list(vec![Val::Num(i as f64), v]))
                    .collect(),
            ),
            // Iterators are lists here already.
            "values" | "toArray" => owner.clone(),
            "take" | "drop" if self.following() => owner.clone(),
            "with" | "toSpliced" if self.following() => owner.clone(),
            "join" if self.following() && items.iter().any(|i| i.display().is_none()) => {
                Val::shaped(json!({"type": "string"}))
            }
            "join" => {
                let by = args
                    .first()
                    .map_or(Some(",".to_owned()), Val::as_str)
                    .unwrap_or_default();
                let parts: Option<Vec<String>> = items.iter().map(Val::display).collect();
                parts
                    .filter(|p| fits(p.len(), by.len()) && fits(1, p.iter().map(String::len).sum()))
                    .map_or(Val::opaque(at), |p| Val::str(p.join(&by)))
            }
            "includes" | "has" if args.first().and_then(Val::as_http) == Some(&Http::Path) => {
                let all: Vec<Option<bool>> = items
                    .iter()
                    .filter_map(Val::as_str)
                    .map(|text| self.path_is(&text))
                    .collect();
                if all.contains(&Some(true)) {
                    Val::Bool(true)
                } else if all.iter().all(|a| *a == Some(false)) {
                    Val::Bool(false)
                } else {
                    Js::boolean()
                }
            }
            "includes" | "has" | "indexOf"
                if args.first().and_then(Val::as_http) == Some(&Http::Method) =>
            {
                let all: Vec<Option<bool>> = items
                    .iter()
                    .filter(|v| v.as_str().is_some())
                    .map(|text| self.compare(&args[0], text))
                    .collect();
                let known = if all.contains(&Some(true)) {
                    Some(true)
                } else {
                    all.iter().all(|a| *a == Some(false)).then_some(false)
                };
                match known {
                    Some(there) if name == "indexOf" => Val::Num(if there { 0.0 } else { -1.0 }),
                    Some(there) => Val::Bool(there),
                    None if name == "indexOf" => Js::whole_number(),
                    None => Js::boolean(),
                }
            }
            "includes" | "has" | "indexOf" | "findIndex" => {
                if name == "findIndex" {
                    for (i, item) in items.iter().enumerate() {
                        call(i, item);
                    }
                    return Js::whole_number();
                }
                let wanted = args.first().and_then(Val::display);
                let all: Option<Vec<String>> = items.iter().map(Val::display).collect();
                match (wanted, all) {
                    (Some(wanted), Some(all)) if name == "indexOf" => Val::Num(
                        all.iter()
                            .position(|v| *v == wanted)
                            .map_or(-1.0, |i| i as f64),
                    ),
                    (Some(wanted), Some(all)) => Val::Bool(all.contains(&wanted)),
                    _ => Js::boolean(),
                }
            }
            _ => {
                self.outside(&args);
                Val::opaque(at)
            }
        }
    }

    /// Functions of the language and of Node that matter for routes.
    /// None when it is not one of them.
    pub fn global_call(&self, pkg: &str, name: &str, args: &[Val], at: Option<&Nd>) -> Option<Val> {
        let first = args.first();
        let text = first.and_then(Val::as_str);
        Some(match (pkg, name) {
            ("%global", "Object.keys" | "Object.values" | "Object.entries") => {
                let what = name.rsplit('.').next().unwrap_or("keys");
                match first {
                    Some(Val::Module(id)) => object_parts(&Val::map(self.module_map(*id)), what),
                    Some(map @ Val::Map(m)) if !m.open.get() => object_parts(map, what),
                    Some(list @ Val::List(_)) if what == "values" => list.clone(),
                    // What it holds besides is not known, but it is a list.
                    Some(map @ Val::Map(_)) if self.following() => object_parts(map, what),
                    Some(other) => {
                        if let Some(part) = other.as_http() {
                            self.whole_part(part);
                        }
                        match what {
                            "keys" => {
                                Val::shaped(json!({"type": "array", "items": {"type": "string"}}))
                            }
                            _ if self.following() => {
                                Val::shaped(json!({"type": "array", "items": unknown_schema()}))
                            }
                            _ => Val::opaque(at),
                        }
                    }
                    None => Val::opaque(at),
                }
            }
            ("%global", "Object.groupBy") if self.following() => {
                let groups = first.map(|f| self.element_of(f)).unwrap_or(Val::Nothing);
                Val::map(vec![(SAMPLE.to_owned(), Val::list(vec![groups]))])
            }
            ("%global", "Object.assign") => {
                let into = first?.clone();
                for other in &args[1..] {
                    match &into {
                        Val::Map(_) => self.merge(&into, other),
                        _ => {
                            for (key, val) in other.entries() {
                                self.set(&into, &key, val, at);
                            }
                        }
                    }
                }
                into
            }
            ("%global", "Object.freeze" | "Object.seal" | "structuredClone") => first?.clone(),
            ("%global", "Object.fromEntries") => {
                let mut items = Vec::new();
                for pair in first?.items() {
                    let pair = pair.items();
                    if let (Some(key), Some(val)) = (pair.first(), pair.get(1)) {
                        if matches!(key.as_http(), Some(Http::CookieName)) {
                            return Some(Val::http(Http::Cookies));
                        }
                        items.push((entry_key(key), val.clone()));
                    }
                }
                Val::map(items)
            }
            ("%global", "Object.getOwnPropertyNames") => match first {
                Some(Val::Class(class)) => Val::list(
                    class
                        .methods
                        .borrow()
                        .iter()
                        .map(|(n, _)| Val::str(n))
                        .collect(),
                ),
                Some(map) => object_parts(map, "keys"),
                None => Val::opaque(at),
            },
            ("%global", "%decorator.addInitializer") => {
                if let Some(func) = first {
                    self.on_new_instance(func.clone());
                }
                Val::Nothing
            }
            (
                "%global",
                "Reflect.defineMetadata"
                | "Reflect.getMetadata"
                | "Reflect.getOwnMetadata"
                | "Reflect.hasMetadata"
                | "Reflect.hasOwnMetadata",
            ) => self.kept_note(name.trim_start_matches("Reflect."), args)?,
            ("%global", "Object.getPrototypeOf" | "Reflect.getPrototypeOf") => match first {
                Some(Val::Inst(inst)) => Val::Class(Rc::clone(&inst.class)),
                _ => Val::opaque(at),
            },
            ("%global", "Array.isArray") => match first {
                Some(Val::List(_)) => Val::Bool(true),
                Some(val @ (Val::Sym(_) | Val::OneOf(_))) => {
                    if let Some(Http::Field(slot, name)) = val.as_http().cloned() {
                        let list = json!({"type": "array", "items": unknown_schema()});
                        self.refine_unknown(slot, &name, list);
                    }
                    Js::boolean()
                }
                _ => Val::Bool(false),
            },
            ("%global", "Array.from") => {
                let list = match first? {
                    Val::Map(_) | Val::Sym(_) if self.following() => {
                        let one = match first?.entry("length") {
                            Some(_) => Val::Nothing,
                            None => self.element_of(first?),
                        };
                        Val::list(vec![one])
                    }
                    other => Val::list(other.items()),
                };
                match args.get(1) {
                    Some(run) => self.call_method(&list, "map", vec![run.clone()], at),
                    None => list,
                }
            }
            ("%global", "Array.of") => Val::list(args.to_vec()),
            ("%global", "Promise.all" | "Promise.allSettled" | "Promise.resolve") => {
                first.cloned().unwrap_or(Val::Nothing)
            }
            ("%global", "Promise.reject" | "%reject") => {
                if self.following() {
                    if let Some(val) = first {
                        self.thrown(val);
                    }
                }
                Val::Nothing
            }
            ("%global", "Array") => match args {
                [] | [Val::Num(_)] => Val::list(Vec::new()),
                _ => Val::list(args.to_vec()),
            },
            ("%global", "JSON.parse") => match text {
                Some(text) => match super::project::parse_loose_json(&text) {
                    Some(value) => super::interp::from_json(&value),
                    None => Val::opaque(at),
                },
                None => match first.and_then(Val::as_http) {
                    // JSON.parse(event.body) is the body.
                    Some(Http::Body) => Val::http(Http::Body),
                    // JSON.parse(await request.text()), or of the pieces read.
                    _ if self.following() && self.text_is_json(first) => Val::http(Http::Body),
                    _ => Val::opaque(at),
                },
            },
            ("%global", "JSON.stringify") => match first {
                // What is written out as JSON keeps its shape.
                Some(val) => Val::call(
                    Val::ext("%global", &["JSON", "stringify"]),
                    vec![val.clone()],
                    Vec::new(),
                    at,
                ),
                None => Val::opaque(at),
            },
            ("%global", "RegExp") => match first {
                Some(Val::Str(text) | Val::Regex(text)) => {
                    if let Some(flags) = args.get(1).and_then(Val::as_str) {
                        self.keep_flags(text, &flags);
                    }
                    Val::Regex(Rc::clone(text))
                }
                _ => Val::opaque(at),
            },
            ("%global", "String") => match first {
                Some(val) => match val.display() {
                    Some(text) => Val::str(text),
                    None => {
                        let whole = !matches!(
                            val.as_http(),
                            Some(Http::Field(Slot::Body | Slot::Form | Slot::Query, _))
                        );
                        if val.as_http().is_some() && whole {
                            val.clone()
                        } else {
                            Val::shaped(json!({"type": "string"}))
                        }
                    }
                },
                None => Val::str(""),
            },
            (
                "%global",
                "Number" | "parseInt" | "parseFloat" | "Number.parseInt" | "Number.parseFloat",
            ) => {
                let whole = name.ends_with("parseInt");
                let kind = if whole { "integer" } else { "number" };
                match first {
                    Some(Val::Num(n)) => Val::Num(*n),
                    Some(Val::Str(s)) => number(s),
                    Some(other) => {
                        if let Some(Http::Field(slot, name)) = other.as_http().cloned() {
                            self.converted(slot, &name);
                            self.note(|r| r.refine(slot, &name, json!({"type": kind})));
                        }
                        Val::shaped(json!({"type": kind}))
                    }
                    None => Val::Num(0.0),
                }
            }
            ("%global", "Number.isInteger" | "Number.isSafeInteger" | "Number.isFinite") => {
                if let Some(Http::Field(slot, field)) = first.and_then(Val::as_http).cloned() {
                    let kind = if name.ends_with("Finite") {
                        "number"
                    } else {
                        "integer"
                    };
                    self.refine_unknown(slot, &field, json!({"type": kind}));
                }
                Js::boolean()
            }
            ("%global", "isNaN" | "isFinite" | "Number.isNaN") => Js::boolean(),
            ("%global", "Boolean") => match first.and_then(Val::truthy) {
                Some(b) => Val::Bool(b),
                None => Js::boolean(),
            },
            ("%global", "encodeURIComponent" | "decodeURIComponent") => first?.clone(),
            ("%global", "Symbol.for") => Val::str(text.unwrap_or_default()),
            // import.meta.glob('./routes/*.ts', { eager: true })
            ("%global", "import.meta.glob") => {
                let nd = at?;
                let near = |p: &str| match p.strip_prefix('/') {
                    Some(rest) => Some(rest.to_owned()),
                    None => clean_path(&format!("{}/{p}", dir_of(&nd.f.rel))),
                };
                let eager = args
                    .get(1)
                    .and_then(|o| o.entry("eager"))
                    .and_then(|e| e.truthy())
                    == Some(true);
                let patterns = match first? {
                    list @ Val::List(_) => list.items().iter().filter_map(Val::as_str).collect(),
                    one => vec![one.as_str()?],
                };
                let mut out = Vec::new();
                for pattern in patterns.iter().filter(|p| !p.starts_with('!')) {
                    for file in self.project.sources.matching(&near(pattern)?)? {
                        let module = self
                            .load(&file)
                            .map_or(Val::opaque(at), |m| Val::Module(m.id));
                        let val = if eager { module } else { Val::opaque(at) };
                        out.push((format!("/{file}"), val));
                    }
                }
                Val::map(out)
            }
            ("%global", "process.cwd") => Val::str(format!(
                "/{}",
                at.and_then(|n| self.project.package_of(&n.f.rel))
                    .map(|(dir, _)| dir.clone())
                    .unwrap_or_default()
            )),
            ("%global", "Date.now") => Val::shaped(json!({"type": "number"})),
            ("%global", n) if n.starts_with("Math.") => Val::shaped(json!({"type": "number"})),
            ("%global", "require.resolve") => Val::str(text?),
            ("url", "fileURLToPath") => match first {
                Some(Val::Map(map)) => map.get("pathname").unwrap_or(Val::opaque(at)),
                Some(other) => other.clone(),
                None => Val::opaque(at),
            },
            ("url", "pathToFileURL") => {
                let path = first?.clone();
                Val::map(vec![
                    ("href".to_owned(), path.clone()),
                    ("pathname".to_owned(), path),
                ])
            }
            ("path" | "path/posix" | "upath", _) => self.path_call(name, args, at),
            ("glob" | "fast-glob" | "globby" | "tinyglobby" | "picoglob", _) => {
                self.files_by_pattern(args, at)?
            }
            ("fs" | "fs/promises" | "fs-extra" | "graceful-fs", _) => {
                let name = name.trim_start_matches("promises.");
                self.file_call(name, args, at)?
            }
            _ => return None,
        })
    }

    fn path_call(&self, name: &str, args: &[Val], at: Option<&Nd>) -> Val {
        let name = name.trim_start_matches("posix.");
        if name == "sep" {
            return Val::str("/");
        }
        let parts: Option<Vec<String>> = args.iter().map(Val::as_str).collect();
        let Some(parts) = parts else {
            return Val::typed(Ty::Schema(Rc::new(json!({"type": "string"}))), at);
        };
        let first = parts.first().cloned().unwrap_or_default();
        match name {
            "join" | "resolve" | "normalize" => {
                let mut out = String::new();
                for part in &parts {
                    if name == "resolve" && part.starts_with('/') {
                        out.clear();
                    }
                    if !out.is_empty() && !out.ends_with('/') {
                        out.push('/');
                    }
                    out.push_str(part);
                }
                let rooted = out.starts_with('/') || name == "resolve";
                match clean_path(&out) {
                    Some(clean) if rooted => Val::str(format!("/{clean}")),
                    Some(clean) => Val::str(clean),
                    None => Val::str("/"),
                }
            }
            "dirname" => {
                let dir = dir_of(&first);
                Val::str(if dir.is_empty() && first.starts_with('/') {
                    "/"
                } else {
                    dir
                })
            }
            "basename" => {
                let base = first.rsplit('/').next().unwrap_or(&first).to_owned();
                let base = match parts.get(1) {
                    Some(end) => base.strip_suffix(end.as_str()).unwrap_or(&base).to_owned(),
                    None => base,
                };
                Val::str(base)
            }
            "extname" => {
                let base = first.rsplit('/').next().unwrap_or(&first);
                Val::str(match base.rfind('.') {
                    Some(i) if i > 0 => &base[i..],
                    _ => "",
                })
            }
            "relative" => {
                let tidy = |text: &str| match clean_path(text) {
                    Some(path) if text.starts_with('/') => format!("/{path}"),
                    _ => text.to_owned(),
                };
                let to = tidy(&parts.get(1).cloned().unwrap_or_default());
                let from = tidy(&first);
                let from = from.trim_end_matches('/');
                if to == from {
                    return Val::str("");
                }
                match to.strip_prefix(&format!("{from}/")) {
                    Some(rest) => Val::str(rest),
                    None => Val::opaque(at),
                }
            }
            "parse" => {
                let base = first.rsplit('/').next().unwrap_or(&first).to_owned();
                let (stem, ext) = match base.rfind('.') {
                    Some(i) if i > 0 => (base[..i].to_owned(), base[i..].to_owned()),
                    _ => (base.clone(), String::new()),
                };
                Val::map(vec![
                    ("dir".to_owned(), Val::str(dir_of(&first))),
                    ("base".to_owned(), Val::str(base)),
                    ("name".to_owned(), Val::str(stem)),
                    ("ext".to_owned(), Val::str(ext)),
                ])
            }
            _ => Val::opaque(at),
        }
    }

    /// glob.sync('./routes/**/*.js', { cwd }) and the packages like it.
    fn files_by_pattern(&self, args: &[Val], at: Option<&Nd>) -> Option<Val> {
        let options = args.iter().find(|a| matches!(a, Val::Map(_)));
        let set = |key: &str| options.and_then(|o| o.entry(key));
        let own = at
            .and_then(|nd| self.project.package_of(&nd.f.rel))
            .map(|(dir, _)| dir.clone())
            .unwrap_or_default();
        let (base, given) = match set("cwd").and_then(|c| c.as_str()) {
            Some(cwd) => (clean_path(&cwd)?, true),
            None => (own, false),
        };
        let mut files: Vec<String> = Vec::new();
        let patterns: Vec<String> = args
            .first()?
            .items()
            .iter()
            .filter_map(Val::as_str)
            .collect();
        let patterns = if patterns.is_empty() {
            vec![args.first()?.as_str()?]
        } else {
            patterns
        };
        let place = |pattern: &str| {
            if pattern.starts_with('/') {
                clean_path(pattern)
            } else {
                clean_path(&format!("{base}/{pattern}"))
            }
        };
        for pattern in &patterns {
            if let Some(without) = pattern.strip_prefix('!') {
                let out = self.project.sources.matching(&place(without)?)?;
                files.retain(|f| !out.contains(f));
                continue;
            }
            // Names come back as they were asked for, from the folder given.
            let rooted = pattern.starts_with('/')
                || set("absolute").is_some_and(|a| a.truthy() == Some(true))
                || !given && !base.is_empty();
            for found in self.project.sources.matching(&place(pattern)?)? {
                let short = found.strip_prefix(&format!("{base}/")).unwrap_or(&found);
                let name = if rooted {
                    format!("/{found}")
                } else if pattern.starts_with("./") {
                    format!("./{short}")
                } else {
                    short.to_owned()
                };
                if !files.contains(&name) {
                    files.push(name);
                }
            }
        }
        let list = Val::list(files.iter().map(Val::str).collect());
        if let Some(run) = args.iter().rev().find(|a| a.is_callable()) {
            self.call_val(run, vec![Val::Null, list.clone()], at);
        }
        Some(list)
    }

    /// Listing a folder is how many projects find their route files.
    fn file_call(&self, name: &str, args: &[Val], at: Option<&Nd>) -> Option<Val> {
        let path = args.first().and_then(|a| match a {
            Val::Map(map) => map.get("pathname").and_then(|p| p.as_str()),
            other => other.as_str(),
        });
        let rel = path.and_then(|p| clean_path(&p));
        match name {
            "readdirSync" | "readdir" => {
                let rel = rel?;
                if !self.project.sources.is_dir(&rel) && !rel.is_empty() {
                    return None;
                }
                let with_types = args
                    .get(1)
                    .and_then(|o| o.entry("withFileTypes"))
                    .and_then(|v| v.as_bool())
                    == Some(true);
                let deep = args
                    .get(1)
                    .and_then(|o| o.entry("recursive"))
                    .and_then(|v| v.as_bool())
                    == Some(true);
                let names = if deep {
                    let start = format!("{rel}/");
                    self.project
                        .sources
                        .paths
                        .iter()
                        .filter_map(|p| p.strip_prefix(&start).map(str::to_owned))
                        .collect()
                } else {
                    self.project.sources.names_in(&rel)
                };
                let list = Val::list(
                    names
                        .iter()
                        .map(|n| {
                            if with_types {
                                self.dir_entry(&rel, n)
                            } else {
                                Val::str(n)
                            }
                        })
                        .collect(),
                );
                // The form with a callback gives the names to it.
                if name == "readdir" {
                    if let Some(run) = args.iter().rev().find(|a| a.is_callable()) {
                        self.call_val(run, vec![Val::Null, list.clone()], at);
                    }
                }
                Some(list)
            }
            "globSync" | "glob" => self.files_by_pattern(args, at),
            "existsSync" => {
                let rel = rel?;
                Some(Val::Bool(
                    self.project.sources.contains(&rel) || self.project.sources.is_dir(&rel),
                ))
            }
            "statSync" | "lstatSync" => {
                let rel = rel?;
                Some(self.dir_entry(dir_of(&rel), rel.rsplit('/').next().unwrap_or(&rel)))
            }
            "readFileSync" => {
                let rel = rel?;
                self.project.sources.text(&rel).map(Val::str)
            }
            _ => None,
        }
    }

    fn dir_entry(&self, dir: &str, name: &str) -> Val {
        let full = clean_path(&format!("{dir}/{name}")).unwrap_or_default();
        let is_dir = self.project.sources.is_dir(&full);
        let answer = |b: bool| {
            Val::call(
                Val::ext("%global", &["%answer"]),
                vec![Val::Bool(b)],
                Vec::new(),
                None,
            )
        };
        Val::map(vec![
            ("name".to_owned(), Val::str(name)),
            ("isDirectory".to_owned(), answer(is_dir)),
            ("isFile".to_owned(), answer(!is_dir)),
        ])
    }

    /// Resolve a path that names a folder or file of the repository.
    pub fn place(&self, val: &Val, from: &str) -> Option<String> {
        let text = match val {
            Val::Map(map) => map.get("pathname")?.as_str()?,
            other => other.as_str()?,
        };
        if let Some(rooted) = text.strip_prefix('/') {
            return clean_path(rooted);
        }
        let near = clean_path(&format!("{}/{text}", dir_of(from)));
        if let Some(near) = near {
            if self.project.sources.is_dir(&near) || self.project.file(&near).is_some() {
                return Some(near);
            }
        }
        let base = self
            .project
            .package_of(from)
            .map(|(dir, _)| dir.clone())
            .unwrap_or_default();
        clean_path(&format!("{base}/{text}"))
    }
}

/// Join two values with +.
fn add(left: &Val, right: &Val, nd: &Nd) -> Val {
    match (left, right) {
        (Val::Num(a), Val::Num(b)) => Val::Num(a + b),
        _ if is_number(left) && is_number(right) => Val::shaped(json!({"type": "number"})),
        _ => match (left.display(), right.display()) {
            (Some(a), Some(b)) => Val::str(format!("{a}{b}")),
            _ => {
                let kind = if matches!(left, Val::Str(_)) || matches!(right, Val::Str(_)) {
                    Some(json!({"type": "string"}))
                } else {
                    None
                };
                match kind {
                    Some(kind) => Val::typed(Ty::Schema(Rc::new(kind)), Some(nd)),
                    None => Val::opaque(Some(nd)),
                }
            }
        },
    }
}

fn is_number(val: &Val) -> bool {
    match val {
        Val::Num(_) | Val::Int(_) => true,
        other => match other.as_sym().and_then(|s| s.ty.as_ref()) {
            Some(Ty::Schema(schema)) => matches!(
                schema.get("type").and_then(Value::as_str),
                Some("number" | "integer")
            ),
            _ => false,
        },
    }
}

fn number(text: &str) -> Val {
    let plain = text.replace('_', "");
    if let Some(hex) = plain.strip_prefix("0x") {
        return i64::from_str_radix(hex, 16).map_or(Val::Num(0.0), |i| Val::Num(i as f64));
    }
    plain
        .trim_end_matches('n')
        .parse::<f64>()
        .map_or_else(|_| Val::shaped(json!({"type": "number"})), Val::Num)
}

/// Set in an object that holds the cookies by their names.
pub(super) const COOKIES: &str = "%cookies";

/// The key for an entry: all names of cookies are one.
pub(super) fn cookie_key(val: &Val) -> String {
    if matches!(val.as_http(), Some(Http::CookieName)) {
        return COOKIES.to_owned();
    }
    entry_key(val)
}

/// The key a value has in a Map or a table.
pub(super) fn entry_key(val: &Val) -> String {
    val.display().unwrap_or_else(|| match val.ext_name() {
        Some((_, name)) => name,
        None => format!("%{}", val.address()),
    })
}

/// The key of an entry that stands for all a program puts into an object.
pub(super) const SAMPLE: &str = "%any";

fn object_parts(map: &Val, what: &str) -> Val {
    let entries = map.entries();
    Val::list(
        entries
            .into_iter()
            .map(|(key, val)| match what {
                "keys" if key == SAMPLE => Val::shaped(json!({"type": "string"})),
                "keys" => Val::str(key),
                "values" => val,
                _ => Val::list(vec![Val::str(key), val]),
            })
            .collect(),
    )
}

/// The text of a string literal.
fn unescape(nd: &Nd) -> String {
    let text = nd.text();
    if !text.contains('\\') {
        return ast::string_value(nd).unwrap_or_else(|| key_text(text));
    }
    let inner = if text.len() >= 2 {
        &text[1..text.len() - 1]
    } else {
        text
    };
    plain_escapes(inner)
}

fn plain_escapes(text: &str) -> String {
    if !text.contains('\\') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('0') => out.push('\0'),
            Some('\n') | None => {}
            Some(other) => out.push(other),
        }
    }
    out
}

/// What match() and exec() give: the text, the groups and their names.
fn match_value(one: Match) -> Val {
    let group = |g: &Option<String>| g.as_ref().map_or(Val::Nothing, Val::str);
    let mut out = vec![
        ("0".to_owned(), Val::str(&one.whole)),
        ("index".to_owned(), Val::Num(one.start as f64)),
    ];
    for (i, text) in one.groups.iter().enumerate() {
        out.push(((i + 1).to_string(), group(text)));
    }
    let named = one
        .names
        .iter()
        .map(|(name, i)| (name.clone(), group(&one.groups[*i])))
        .collect();
    out.push(("groups".to_owned(), Val::map(named)));
    Val::map(out)
}

/// The result of a regular expression that fits a text nobody knows.
fn groups_of(rule: &str) -> Val {
    let text = || Val::shaped(json!({"type": "string"}));
    let mut out = vec![("0".to_owned(), text())];
    let mut named = Vec::new();
    let mut at = 0;
    while let Some(next) = rule[at..].find('(').map(|i| at + i) {
        let escaped = rule[..next]
            .chars()
            .rev()
            .take_while(|c| *c == '\\')
            .count()
            % 2
            == 1;
        let inner = &rule[next + 1..];
        let name = inner
            .strip_prefix("?<")
            .filter(|n| !n.starts_with(['=', '!']))
            .and_then(|n| n.split_once('>'))
            .map(|(n, _)| n);
        if !escaped && (name.is_some() || !inner.starts_with('?')) {
            out.push((out.len().to_string(), text()));
            named.extend(name.map(|n| (n.to_owned(), text())));
        }
        at = next + 1;
    }
    out.push(("index".to_owned(), Js::whole_number()));
    out.push(("groups".to_owned(), Val::map(named)));
    Val::map(out)
}

/// What a value was written as, for a remark.
pub(super) fn written(val: &Val) -> String {
    if let Some(text) = val.display() {
        return text;
    }
    if let Some(sym) = val.as_sym() {
        if let Some(at) = &sym.at {
            return short(at.text());
        }
        if let SymKind::Env(name) = &sym.kind {
            return format!("process.env.{name}");
        }
    }
    let words = val.words();
    if words.is_empty() {
        "a value that is not known".to_owned()
    } else {
        short(&words)
    }
}
