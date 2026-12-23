//! Python expressions, and the functions of its own library.

use std::rc::Rc;

use serde_json::json;

use super::around::{PART, READER};
use super::interp::{open_map, Flow, Given, Py};
use super::project::Target;
use crate::ast::Nd;
use crate::langs::script::clean_path;
use crate::langs::script::record::string_schema;
use crate::langs::script::value::{
    fits, put, Class, Func, Http, Scope, Slot, Sym, SymKind, Ty, Val, MOST_ITEMS, MOST_TEXT,
};
use crate::model::{is_unknown_schema, unknown_schema, Scheme};

impl Py {
    pub fn eval(&self, nd: &Nd, scope: &Rc<Scope>) -> Val {
        if self.too_deep(Some(nd)) {
            return Val::opaque(Some(nd));
        }
        match nd.kind() {
            "identifier" => self
                .name_in(nd.text(), scope)
                .map_or_else(|| Val::opaque(Some(nd)), |val| self.stored(val)),
            "string" => self.string(nd, scope),
            "concatenated_string" => {
                let mut out = String::new();
                for part in nd.kids() {
                    match self.eval(&part, scope).as_str() {
                        Some(text) => out.push_str(&text),
                        None => return Val::opaque(Some(nd)),
                    }
                }
                Val::str(out)
            }
            "integer" => number(nd.text()),
            "float" => nd
                .text()
                .replace('_', "")
                .parse::<f64>()
                .map_or_else(|_| Val::opaque(Some(nd)), Val::Num),
            "true" => Val::Bool(true),
            "false" => Val::Bool(false),
            "none" => Val::Null,
            "ellipsis" => Val::ext("builtins", &["..."]),
            "list" | "tuple" | "set" | "expression_list" => {
                let mut items = Vec::new();
                for item in nd.kids() {
                    if item.is("list_splat") {
                        if let Some(inner) = item.kids().first() {
                            let val = self.eval(inner, scope);
                            match self.known_items(&val) {
                                Some(more) => items.extend(more),
                                None => items.push(self.element_of(&val)),
                            }
                        }
                        continue;
                    }
                    items.push(self.eval(&item, scope));
                }
                if items.len() > MOST_ITEMS && nd.kids().len() < MOST_ITEMS {
                    self.look(nd, crate::langs::script::TOO_LONG);
                    return Val::opaque(Some(nd));
                }
                let made = if matches!(nd.kind(), "tuple" | "expression_list") {
                    Val::tuple(items)
                } else {
                    Val::list(items)
                };
                if nd.is("tuple") && !self.following() {
                    self.keep_line(&made, nd);
                }
                made
            }
            "dictionary" => self.dictionary(nd, scope),
            "attribute" => {
                let Some(object) = nd.field("object") else {
                    return Val::opaque(Some(nd));
                };
                let owner = self.eval(&object, scope);
                self.stored(self.get(&owner, &nd.field_text("attribute"), Some(nd)))
            }
            "subscript" => {
                let Some(object) = nd.field("value") else {
                    return Val::opaque(Some(nd));
                };
                let owner = self.eval(&object, scope);
                let keys = nd.fields("subscript");
                if let [only] = keys.as_slice() {
                    if only.is("slice") {
                        return if self.following() {
                            owner
                        } else {
                            self.part_of(&owner, only, scope)
                        };
                    }
                    // A tuple in brackets is several keys.
                    if only.is("tuple") && !matches!(owner, Val::Map(_)) {
                        let inner = only.kids().iter().map(|k| self.eval(k, scope)).collect();
                        return self.item(&owner, inner, nd);
                    }
                }
                let keys = keys.iter().map(|k| self.eval(k, scope)).collect();
                self.item(&owner, keys, nd)
            }
            "generic_type" => {
                let kids = nd.kids();
                let Some(base) = kids.first() else {
                    return Val::opaque(Some(nd));
                };
                let owner = self.eval(base, scope);
                let keys = nd
                    .kid("type_parameter")
                    .map(|p| p.kids().iter().map(|k| self.eval(k, scope)).collect())
                    .unwrap_or_default();
                self.item(&owner, keys, nd)
            }
            "union_type" => {
                let kids = nd.kids().iter().map(|k| self.eval(k, scope)).collect();
                union_of(kids)
            }
            "member_type" => {
                let kids = nd.kids();
                match kids.as_slice() {
                    [object, name] => {
                        let owner = self.eval(object, scope);
                        self.get(&owner, name.text(), Some(nd))
                    }
                    _ => Val::opaque(Some(nd)),
                }
            }
            "call" => self.call(nd, scope),
            "assignment" => {
                let right = match nd.field("right") {
                    Some(right) => self.eval(&right, scope),
                    // Only a declaration: the class body reads its type.
                    None => return Val::Nothing,
                };
                let right = match (nd.field("type"), right.is_opaque()) {
                    (Some(ty), true) => {
                        let declared = self.eval(&ty, scope);
                        self.value_of_type(&declared, scope)
                    }
                    _ => right,
                };
                if let Some(left) = nd.field("left") {
                    self.assign(&left, right.clone(), scope);
                }
                if let (Some(ty), false) = (nd.field("type"), self.following()) {
                    self.declare_store(&right, &self.eval(&ty, scope), scope);
                }
                right
            }
            "augmented_assignment" => {
                let (Some(left), Some(right)) = (nd.field("left"), nd.field("right")) else {
                    return Val::Nothing;
                };
                let old = self.eval(&left, scope);
                let more = self.eval(&right, scope);
                let val = match (&old, nd.field_text("operator").as_str()) {
                    // Lists grow in place.
                    (Val::List(items), "+=") => {
                        self.touch(&old, None, Some(&self.element_of(&more)));
                        match self.known_items(&more) {
                            Some(more) => items.borrow_mut().extend(more),
                            None => items.borrow_mut().push(self.element_of(&more)),
                        }
                        return old.clone();
                    }
                    (Val::Router(router), _) => {
                        self.router_grow(router, &more, nd);
                        return old.clone();
                    }
                    (Val::Map(map), "|=") => {
                        for (key, val) in more.entries() {
                            map.set(&key, val);
                        }
                        return old.clone();
                    }
                    (_, operator) => self.operate(&old, operator.trim_end_matches('='), &more, nd),
                };
                self.assign(&left, val.clone(), scope);
                val
            }
            "binary_operator" => {
                let (Some(left), Some(right)) = (nd.field("left"), nd.field("right")) else {
                    return Val::opaque(Some(nd));
                };
                let left = self.eval(&left, scope);
                let right = self.eval(&right, scope);
                self.operate(&left, &nd.field_text("operator"), &right, nd)
            }
            "boolean_operator" => self.either(nd, scope),
            "not_operator" => {
                let inner = nd.field("argument").map(|a| self.truth(&a, scope));
                match inner.flatten() {
                    Some(known) => Val::Bool(!known),
                    None => boolean(),
                }
            }
            "comparison_operator" => self.compare(nd, scope),
            "unary_operator" => {
                let val = nd
                    .field("argument")
                    .map_or(Val::Nothing, |a| self.eval(&a, scope));
                match (&val, nd.field_text("operator").as_str()) {
                    (Val::Int(i), "-") => Val::Int(-i),
                    (Val::Num(n), "-") => Val::Num(-n),
                    _ => val,
                }
            }
            "conditional_expression" => {
                let kids = nd.kids();
                let [yes, test, no] = kids.as_slice() else {
                    return Val::opaque(Some(nd));
                };
                match self.truth(test, scope) {
                    Some(true) => self.eval(yes, scope),
                    Some(false) => self.eval(no, scope),
                    None => {
                        let mut both = Vec::new();
                        self.maybe(|| {
                            both.push(self.eval(yes, scope));
                            both.push(self.eval(no, scope));
                            Flow::Next
                        });
                        Val::one_of(both)
                    }
                }
            }
            "lambda" => Val::Func(Rc::new(Func {
                name: String::new(),
                nd: nd.clone(),
                scope: Rc::clone(scope),
                this: None,
                owner: None,
                module: scope.module,
                decorators: Vec::new(),
                props: std::cell::RefCell::new(Vec::new()),
            })),
            "named_expression" => {
                let val = nd
                    .field("value")
                    .map_or(Val::Nothing, |v| self.eval(&v, scope));
                if let Some(name) = nd.field("name") {
                    self.assign(&name, val.clone(), scope);
                }
                val
            }
            "yield" => {
                let val = nd
                    .kids()
                    .first()
                    .map_or(Val::Nothing, |v| self.eval(v, scope));
                // yield from more()
                let whole = nd
                    .text()
                    .strip_prefix("yield")
                    .is_some_and(|t| t.trim_start().starts_with("from "));
                match self
                    .known_items(&val)
                    .filter(|_| whole && !self.following())
                {
                    Some(items) => items.into_iter().for_each(|one| self.give(one)),
                    None => self.give(val),
                }
                Val::opaque(Some(nd))
            }
            "list_comprehension" | "set_comprehension" | "generator_expression" => {
                let mut out = Vec::new();
                if let Some(body) = nd.field("body") {
                    self.comprehend(nd, scope, &mut |inner| {
                        out.push(self.eval(&body, inner));
                    });
                }
                Val::list(out)
            }
            "dictionary_comprehension" => {
                let mut items: Vec<(String, Val)> = Vec::new();
                let mut open = false;
                if let Some(body) = nd.field("body") {
                    self.comprehend(nd, scope, &mut |inner| {
                        let key = body.field("key").map(|k| self.eval(&k, inner));
                        let val = body.field("value").map(|v| self.eval(&v, inner));
                        if let (Some(key), Some(val)) = (key, val) {
                            open |= key.display().is_none();
                            put(&mut items, &key_text(&key), val);
                        }
                    });
                }
                if open {
                    // Keys that are data: any key, one kind of value.
                    let vals = items.into_iter().map(|(_, v)| v).collect();
                    let schema = self.schema_of(&Val::one_of(vals));
                    return Val::shaped(json!({"type": "object", "additionalProperties": schema}));
                }
                Val::map(items)
            }
            "await" | "parenthesized_expression" | "type" | "as_pattern" | "list_splat" => nd
                .kids()
                .first()
                .map_or(Val::Nothing, |inner| self.eval(inner, scope)),
            _ => Val::opaque(Some(nd)),
        }
    }

    fn comprehend(&self, nd: &Nd, scope: &Rc<Scope>, body: &mut dyn FnMut(&Rc<Scope>)) {
        let clauses: Vec<Nd> = nd
            .kids()
            .into_iter()
            .filter(|k| matches!(k.kind(), "for_in_clause" | "if_clause"))
            .collect();
        let inner = Scope::new(Some(Rc::clone(scope)), scope.module);
        self.clause(&clauses, &inner, body);
    }

    fn clause(&self, clauses: &[Nd], scope: &Rc<Scope>, body: &mut dyn FnMut(&Rc<Scope>)) {
        let Some((first, rest)) = clauses.split_first() else {
            body(scope);
            return;
        };
        if first.is("if_clause") {
            let test = first.kids().first().map(|t| self.truth(t, scope));
            if test.flatten() != Some(false) {
                self.clause(rest, scope, body);
            }
            return;
        }
        let (Some(left), Some(right)) = (first.field("left"), first.field("right")) else {
            return;
        };
        let over = self.eval(&right, scope);
        match self.known_items(&over) {
            Some(items) => {
                let most = if self.following() { 8 } else { 2_000 };
                for item in items.into_iter().take(most) {
                    if !self.step() {
                        break;
                    }
                    self.assign(&left, item, scope);
                    self.clause(rest, scope, body);
                }
            }
            None => {
                let item = self.element_of(&over);
                self.assign(&left, item, scope);
                self.maybe(|| {
                    self.clause(rest, scope, body);
                    Flow::Next
                });
            }
        }
    }

    // ----- Literals -----

    fn string(&self, nd: &Nd, scope: &Rc<Scope>) -> Val {
        let kids = nd.kids();
        let start = kids
            .iter()
            .find(|k| k.is("string_start"))
            .map(|s| s.text().to_lowercase())
            .unwrap_or_default();
        let raw = start.contains('r');
        let mut out = String::new();
        for part in &kids {
            match part.kind() {
                "string_content" if raw => out.push_str(part.text()),
                "string_content" => {
                    let text = unescape(part.text());
                    if start.contains('f') {
                        out.push_str(&text.replace("{{", "{").replace("}}", "}"));
                    } else {
                        out.push_str(&text);
                    }
                }
                "interpolation" => {
                    let val = part
                        .field("expression")
                        .map_or(Val::Nothing, |e| self.eval(&e, scope));
                    match val.display() {
                        Some(text) if out.len() <= MOST_TEXT => out.push_str(&text),
                        _ if self.following() => return Val::shaped(string_schema()),
                        _ => return Val::opaque(Some(nd)),
                    }
                }
                _ => {}
            }
        }
        Val::str(out)
    }

    fn dictionary(&self, nd: &Nd, scope: &Rc<Scope>) -> Val {
        let made = Val::map(Vec::new());
        let Val::Map(map) = &made else { return made };
        *map.place.borrow_mut() = Some((nd.f.rel.clone(), nd.line()));
        for item in nd.kids() {
            if item.is("pair") {
                let key = item.field("key").map(|k| self.eval(&k, scope));
                let val = item
                    .field("value")
                    .map_or(Val::Nothing, |v| self.eval(&v, scope));
                match key {
                    Some(key) if key.display().is_some() || key.origin().is_some() => {
                        map.set(&key_text(&key), val);
                    }
                    // Also (200, "text/csv")
                    Some(key @ (Val::Class(_) | Val::List(_))) => map.set(&key_text(&key), val),
                    _ => map.open.set(true),
                }
            } else if item.is("dictionary_splat") {
                let Some(inner) = item.kids().first().cloned() else {
                    continue;
                };
                let more = self.eval(&inner, scope);
                match &more {
                    Val::Map(other) => {
                        for (key, val) in more.entries() {
                            map.set(&key, val);
                        }
                        if other.open.get() {
                            map.open.set(true);
                        }
                    }
                    other => {
                        if let Some(what) = other.as_http() {
                            self.whole_part(what);
                        }
                        let fields = self.fields_of(other);
                        if fields.is_empty() {
                            map.open.set(true);
                        }
                        for (key, val) in fields {
                            map.set(&key, val);
                        }
                    }
                }
            }
        }
        made
    }

    // ----- Operators -----

    fn operate(&self, left: &Val, operator: &str, right: &Val, nd: &Nd) -> Val {
        match (operator, left, right) {
            ("+", Val::Str(a), Val::Str(b)) => return Val::str(format!("{a}{b}")),
            ("+", Val::List(a), Val::List(b)) => {
                let mut all = a.borrow().clone();
                all.extend(b.borrow().iter().cloned());
                return Val::joined_list(all);
            }
            // Only a text can be added to a text.
            ("+", Val::Str(_), Val::Sym(_)) | ("+", Val::Sym(_), Val::Str(_))
                if self.following() =>
            {
                return Val::shaped(string_schema());
            }
            // However often it is repeated, the items stay the same.
            ("*", Val::List(_), _) => return left.clone(),
            ("*", _, Val::List(_)) => return right.clone(),
            ("+" | "-" | "*", Val::Int(a), Val::Int(b)) => {
                let done = match operator {
                    "+" => a.checked_add(*b),
                    "-" => a.checked_sub(*b),
                    _ => a.checked_mul(*b),
                };
                return done.map_or_else(|| Val::opaque(Some(nd)), Val::Int);
            }
            ("%", Val::Str(text), _) => {
                let args = match right {
                    Val::List(_) => right.items(),
                    other => vec![other.clone()],
                };
                if let Some(done) = percent(text, &args) {
                    return Val::str(done);
                }
                return Val::shaped(string_schema());
            }
            // Paths of files.
            ("/", Val::Str(a), Val::Str(b)) => {
                return Val::str(format!("{}/{b}", a.trim_end_matches('/')))
            }
            ("|", Val::Map(_), Val::Map(_)) => {
                let made = Val::map(left.entries());
                if let Val::Map(map) = &made {
                    for (key, val) in right.entries() {
                        map.set(&key, val);
                    }
                }
                return made;
            }
            ("|", _, _) => {
                let is_type = |v: &Val| {
                    matches!(v, Val::Class(_) | Val::Null | Val::Str(_))
                        || v.origin().is_some()
                        || v.as_call().is_some()
                };
                // Q objects and permissions are joined with | too.
                let query = left
                    .origin()
                    .is_some_and(|(p, _)| p == "django" || p == "rest_framework");
                if is_type(left) && is_type(right) && !query {
                    return union_of(vec![left.clone(), right.clone()]);
                }
                return Val::call(
                    Val::ext("%operator", &["or"]),
                    vec![left.clone(), right.clone()],
                    Vec::new(),
                    Some(nd),
                );
            }
            ("&", _, _) => {
                return Val::call(
                    Val::ext("%operator", &["and"]),
                    vec![left.clone(), right.clone()],
                    Vec::new(),
                    Some(nd),
                )
            }
            _ => {}
        }
        if operator == "+" {
            if let Some(list) = self.with_unread(left, right, nd) {
                return list;
            }
        }
        if let (Val::Router(router), "+") = (left, operator) {
            self.router_grow(router, right, nd);
            return left.clone();
        }
        if !self.following() {
            return Val::opaque(Some(nd));
        }
        // Numbers stay numbers and texts stay texts.
        let kind = |v: &Val| -> Option<String> {
            Some(self.schema_of(v).get("type")?.as_str()?.to_owned())
        };
        match (kind(left), operator, kind(right)) {
            (Some(a), "+" | "-" | "*" | "//" | "%" | "**", Some(b)) if a == b => {
                Val::shaped(json!({ "type": a }))
            }
            (Some(a), _, Some(b))
                if [&a, &b]
                    .iter()
                    .all(|k| matches!(k.as_str(), "integer" | "number")) =>
            {
                Val::shaped(json!({"type": "number"}))
            }
            _ => Val::opaque(Some(nd)),
        }
    }

    fn either(&self, nd: &Nd, scope: &Rc<Scope>) -> Val {
        let (Some(left), Some(right)) = (nd.field("left"), nd.field("right")) else {
            return Val::opaque(Some(nd));
        };
        let is_or = nd.field_text("operator") == "or";
        let first = self.eval(&left, scope);
        match (first.truthy(), is_or) {
            (Some(true), true) | (Some(false), false) => return first,
            (Some(_), _) => return self.eval(&right, scope),
            _ => {}
        }
        let second = self.eval(&right, scope);
        if is_or {
            // A setting from outside with a value that is used without it.
            if let Some(name) = first.as_sym().and_then(env_name) {
                if let Some(text) = second.as_str() {
                    self.defaults.borrow_mut().push((text, name));
                }
                return second;
            }
            if first.is_opaque() && !self.following() {
                return second;
            }
            if let (Some(Http::Field(slot, name)), Some(_)) = (first.as_http(), second.to_json()) {
                self.field_default(*slot, name, &second);
                return first;
            }
        } else if !self.following() {
            return second;
        }
        Val::one_of(vec![first, second])
    }

    /// request.headers['Authorization'] != f'Bearer {TOKEN}'
    fn login_by_hand(&self, header: &Val, other: &Val, code: &Nd) {
        let Some(Http::Field(Slot::Header, name)) = header.as_http() else {
            return;
        };
        if !name.eq_ignore_ascii_case("authorization") {
            return;
        }
        let text = other
            .as_str()
            .unwrap_or_else(|| code.text().to_owned())
            .to_ascii_lowercase();
        let scheme = if text.contains("bearer ") {
            Scheme::Bearer
        } else if text.contains("basic ") {
            Scheme::Basic
        } else {
            return;
        };
        self.note(|r| r.scheme(scheme));
    }

    fn compare(&self, nd: &Nd, scope: &Rc<Scope>) -> Val {
        let kids = nd.kids();
        let [left, right] = kids.as_slice() else {
            for kid in &kids {
                self.eval(kid, scope);
            }
            return boolean();
        };
        let operator = nd.field_text("operators");
        let a = self.eval(left, scope);
        let b = self.eval(right, scope);
        let negative = matches!(operator.as_str(), "!=" | "not in" | "is not");
        // A parameter of the path is always there.
        if matches!(
            (&b, operator.as_str()),
            (Val::Null, "is" | "is not" | "==" | "!=")
        ) {
            let there = self.shared.borrow().get("local:%there").map(|l| l.items());
            if there.is_some_and(|l| l.iter().any(|v| v.address() == a.address())) {
                return Val::Bool(negative);
            }
        }
        self.login_by_hand(&a, &b, right);
        self.login_by_hand(&b, &a, left);
        for (one, other) in [(&a, &b), (&b, &a)] {
            self.part_named(one, other);
            self.asked_mime(one, other);
        }
        // request.method == 'POST', request.method in ('PUT', 'PATCH')
        let (what, names) = if a.as_http() == Some(&Http::Method) {
            (Some(()), b.items())
        } else if b.as_http() == Some(&Http::Method) {
            (Some(()), a.items())
        } else {
            (None, Vec::new())
        };
        if what.is_some() {
            let names: Vec<String> = names
                .iter()
                .filter_map(Val::as_str)
                .map(|n| n.to_uppercase())
                .collect();
            for name in &names {
                self.note(|r| {
                    if !r.methods.contains(name) {
                        r.methods.push(name.clone());
                    }
                });
            }
            return match self.method_now() {
                Some(now) if !names.is_empty() => Val::Bool(names.contains(&now) != negative),
                _ => boolean(),
            };
        }
        if let (Some(same), "==" | "!=" | "in" | "not in") =
            (self.segment_is(&a, &b), operator.as_str())
        {
            return Val::Bool(same != negative);
        }
        if matches!((&a, &b), (Val::Null, Val::Null))
            && self.shared.borrow().contains_key("local:%bare")
        {
            return Val::Bool(!negative);
        }
        let known = match operator.as_str() {
            "==" | "!=" | "is" | "is not" => match (&a, &b) {
                (Val::Str(_) | Val::Int(_) | Val::Num(_) | Val::Bool(_) | Val::Null, _)
                    if matches!(
                        b,
                        Val::Str(_) | Val::Int(_) | Val::Num(_) | Val::Bool(_) | Val::Null
                    ) =>
                {
                    Some(same(&a, &b))
                }
                (
                    Val::Func(_) | Val::Class(_) | Val::List(_) | Val::Map(_) | Val::Module(_),
                    Val::Null,
                ) => Some(false),
                (Val::Class(x), Val::Class(y)) => Some(Rc::ptr_eq(x, y)),
                _ => None,
            },
            "in" | "not in" => match (&a, &b) {
                (Val::Str(x), Val::Str(y)) => Some(y.contains(x.as_ref())),
                (_, Val::List(items)) if a.display().is_some() => {
                    let items = items.borrow();
                    items
                        .iter()
                        .all(|i| i.display().is_some())
                        .then(|| items.iter().any(|i| same(i, &a)))
                }
                (Val::Str(x), Val::Map(map)) if !map.open.get() => Some(map.get(x).is_some()),
                // What the environment may set is read as if it was not set.
                (_, of)
                    if !self.following() && of.ext_name() == Some(("os", "environ".to_owned())) =>
                {
                    Some(false)
                }
                // 'name' in data only looks; it is not a value yet.
                _ => None,
            },
            _ => match (&a, &b) {
                (Val::Int(x), Val::Int(y)) => Some(match operator.as_str() {
                    "<" => x < y,
                    "<=" => x <= y,
                    ">" => x > y,
                    _ => x >= y,
                }),
                _ => None,
            },
        };
        match known {
            // While a handler is followed values are only examples.
            Some(known) if !self.following() || a.display().is_some() && b.display().is_some() => {
                Val::Bool(known != negative)
            }
            _ => boolean(),
        }
    }

    // ----- Members and items -----

    pub fn get(&self, owner: &Val, name: &str, at: Option<&Nd>) -> Val {
        if self.too_deep(at) {
            return Val::opaque(at);
        }
        match owner {
            Val::Module(id) => {
                let module = self.module_at(*id);
                match name {
                    "__name__" => {
                        let dotted = module
                            .rel
                            .trim_end_matches(".py")
                            .trim_end_matches("/__init__");
                        return Val::str(dotted.replace('/', "."));
                    }
                    "__path__" => {
                        let dir = crate::langs::script::dir_of(&module.rel);
                        return Val::list(vec![Val::str(format!("/{dir}"))]);
                    }
                    _ => {}
                }
                self.module_name(*id, name).unwrap_or_else(|| {
                    if module.scope.get(name).is_some() {
                        Val::opaque(at)
                    } else {
                        Val::ext("%late", &[&id.to_string(), name])
                    }
                })
            }
            Val::Router(router) => self.router_get(router, name, at),
            Val::Inst(inst) => {
                // What a serializer was given is not what it shows afterwards.
                let shown = name == "data" && self.is_serializer(&inst.class);
                if let Some(val) = owner.entry(name).filter(|_| !shown) {
                    return val;
                }
                if name == "__class__" {
                    return Val::Class(Rc::clone(&inst.class));
                }
                if name == "__dict__" {
                    let mut own = inst.props.borrow().clone();
                    own.push(("%self".to_owned(), owner.clone()));
                    return Val::map(own);
                }
                if let Some(func) = inst.class.find_method(name) {
                    let own = super::interp::bound(&func, owner);
                    return if is_property(&func) {
                        self.call_func(&func, Given::default(), Some(owner.clone()), at)
                    } else {
                        own
                    };
                }
                let router = owner.entry("%router").and_then(|r| r.as_router());
                // class Shop(Flask): config: ShopConfig only says what is in it.
                if let Some(router) = &router {
                    if let Some(val) = inst.class.find_fixed(name) {
                        return val;
                    }
                    let own = self.router_get(router, name, at);
                    if own.as_member().is_none() {
                        return own;
                    }
                }
                if let Some(val) = self.setting_held(&inst.class, name, at) {
                    return val;
                }
                if let Some(val) = self.object_get(owner, &inst.class, name) {
                    return val;
                }
                if let Some(val) = inst.class.find_fixed(name) {
                    return val;
                }
                if let Some(router) = router {
                    return self.router_get(&router, name, at);
                }
                Val::member(owner.clone(), name, at)
            }
            Val::Class(class) => {
                if name == "__name__" {
                    return Val::str(&class.name);
                }
                if let Some(func) = class.find_method(name) {
                    let of_class = func
                        .decorators
                        .iter()
                        .any(|(d, _)| d.ext_name() == Some(("builtins", "classmethod".to_owned())));
                    return if of_class {
                        super::interp::bound(&func, owner)
                    } else {
                        Val::Func(func)
                    };
                }
                if self.names_column(class, name) {
                    return Val::member(owner.clone(), name, at);
                }
                if let Some(val) = class.find_fixed(name) {
                    return self.class_item(class, name, val);
                }
                self.class_get(class, name)
                    .unwrap_or_else(|| Val::member(owner.clone(), name, at))
            }
            Val::Func(func) => match name {
                "__name__" => Val::str(&func.name),
                "__wrapped__" => owner.clone(),
                _ => func
                    .prop(name)
                    .unwrap_or_else(|| Val::member(owner.clone(), name, at)),
            },
            Val::Sym(sym) => self.get_sym(owner, sym, name, at),
            Val::OneOf(all) => {
                let found = all
                    .iter()
                    .filter(|v| !v.is_nothing())
                    .map(|v| self.get(v, name, at))
                    .collect();
                Val::one_of(found)
            }
            Val::Map(map) if map.get("%row").is_some() => map
                .get(name)
                .unwrap_or_else(|| Val::member(owner.clone(), name, at)),
            // response.headers["Content-Type"] = ...
            Val::Map(map) if name == "headers" && map.get("%reply").is_some() => {
                map.get(name).unwrap_or_else(|| {
                    let open = super::interp::open_map(Vec::new());
                    map.set(name, open.clone());
                    open
                })
            }
            // app.url_map.converters, app.router_options.converters
            Val::Map(map) if name == "converters" => map
                .get(name)
                .unwrap_or_else(|| Val::member(owner.clone(), name, at)),
            Val::Int(_) | Val::Str(_) if name == "value" => owner.clone(),
            // pkgutil.ModuleInfo(module_finder, name, ispkg)
            Val::List(items) if matches!(name, "name" | "ispkg") && items.borrow().len() == 3 => {
                items
                    .borrow()
                    .get(if name == "name" { 1 } else { 2 })
                    .cloned()
                    .unwrap_or(Val::Nothing)
            }
            Val::Str(text) if self.path_part(text, name).is_some() => {
                self.path_part(text, name).unwrap_or(Val::Nothing)
            }
            // The name of a member, or the parts of a file name.
            Val::Str(_) if matches!(name, "name" | "stem" | "suffix") => {
                Val::shaped(string_schema())
            }
            _ => Val::member(owner.clone(), name, at),
        }
    }

    fn get_sym(&self, owner: &Val, sym: &Sym, name: &str, at: Option<&Nd>) -> Val {
        if !self.set_on.borrow().is_empty() {
            let key = (owner.address(), name.to_owned());
            if let Some((_, val)) = self.set_on.borrow().get(&key) {
                return val.clone();
            }
        }
        match &sym.kind {
            SymKind::Http(what) => return self.http_get(what, name, at),
            SymKind::Ext { pkg, path } => {
                if pkg == "%folder" {
                    let dir = path.join("/");
                    return match self.project.at(&format!("{dir}/{name}")) {
                        Some(found) => self.target_value(&found),
                        None => Val::opaque(at),
                    };
                }
                if pkg == "%late" {
                    return Val::opaque(at);
                }
                if pkg == "os" && name == "sep" {
                    return Val::str("/");
                }
                if matches!(pkg.as_str(), "flask" | "quart")
                    && path.len() == 1
                    && path[0] == "current_app"
                {
                    if let Some(app) = self.own_app() {
                        return self.get(&app, name, at);
                    }
                }
                if pkg == "django" && path.join(".") == "conf.settings" {
                    return self.django_setting(name).unwrap_or_else(|| Val::opaque(at));
                }
                let mut longer: Vec<&str> = path.iter().map(String::as_str).collect();
                longer.push(name);
                let made = Val::ext(pkg, &longer);
                return super::replies::constant(&made).unwrap_or(made);
            }
            _ => {}
        }
        if let Some(Ty::Schema(schema)) = &sym.ty {
            if let Some(inner) = self.property(schema, name) {
                return Val::shaped(inner);
            }
            if let Some(part) = date_part(schema, name) {
                return part;
            }
            // An uploaded file
            if schema.get("format") == Some(&json!("binary"))
                && matches!(name, "filename" | "content_type" | "mimetype" | "name")
            {
                return Val::shaped(string_schema());
            }
            // A member of an enumeration
            if name == "value" && self.settled(schema).get("enum").is_some() {
                return owner.clone();
            }
            if name == "name" && self.settled(schema).get("enum").is_some() {
                return Val::shaped(string_schema());
            }
        }
        Val::member(owner.clone(), name, at)
    }

    /// TABLE[request.method]: the keys are the methods that are answered.
    fn by_method(&self, table: &Val) -> Option<Val> {
        let rows: Vec<(String, Val)> = table
            .entries()
            .into_iter()
            .filter(|(key, _)| super::routers::verb(key).is_some())
            .map(|(key, val)| (key.to_uppercase(), val))
            .collect();
        if rows.is_empty() || !self.following() {
            return None;
        }
        self.note(|r| {
            for (key, _) in &rows {
                if !r.methods.contains(key) {
                    r.methods.push(key.clone());
                }
            }
        });
        Some(match self.method_now() {
            Some(now) => rows
                .into_iter()
                .find(|(key, _)| *key == now)
                .map_or(Val::Null, |(_, val)| val),
            None => Val::one_of(rows.into_iter().map(|(_, val)| val).collect()),
        })
    }

    /// owner[key]
    pub fn item(&self, owner: &Val, mut keys: Vec<Val>, nd: &Nd) -> Val {
        let first = keys.first().cloned().unwrap_or(Val::Nothing);
        if self.segment_in(owner, &first) {
            return Val::Nothing;
        }
        if first.as_http() == Some(&Http::Method) && matches!(owner, Val::Map(_)) {
            if let Some(found) = self.by_method(owner) {
                return found;
            }
        }
        match owner {
            Val::Map(map) => match first.display().or_else(|| {
                (first.origin().is_some() || matches!(first, Val::Class(_)))
                    .then(|| key_text(&first))
            }) {
                Some(key) => map.get(&key).unwrap_or_else(|| Val::opaque(Some(nd))),
                None if map.items.borrow().is_empty() => Val::opaque(Some(nd)),
                None => Val::one_of(owner.entries().into_iter().map(|(_, v)| v).collect()),
            },
            Val::List(items) => match first.as_int() {
                Some(i) => {
                    let items = items.borrow();
                    let i = if i < 0 { items.len() as i64 + i } else { i };
                    usize::try_from(i)
                        .ok()
                        .and_then(|i| items.get(i).cloned())
                        .unwrap_or_else(|| Val::opaque(Some(nd)))
                }
                None => self.element_of(owner),
            },
            Val::Class(_) => generic(owner, keys, nd),
            // api.urls of Django Ninja is (patterns, "ninja", name).
            Val::Router(router)
                if router.framework == "django-ninja" && first.as_int() == Some(0) =>
            {
                owner.clone()
            }
            Val::Str(_) => Val::shaped(string_schema()),
            Val::Inst(inst) => match (owner.entry("%router"), first.as_str()) {
                _ if inst.class.find_method("__getitem__").is_some() => {
                    self.call_method(owner, "__getitem__", Given::of(vec![first]), Some(nd))
                }
                (None, Some(_)) if owner.entry("%items").is_some() => {
                    let items = owner.entry("%items").unwrap_or(Val::Nothing);
                    self.item(&items, vec![first], nd)
                }
                (Some(Val::Router(router)), Some(key)) => {
                    router.prop(&key).unwrap_or_else(|| Val::opaque(Some(nd)))
                }
                _ => Val::opaque(Some(nd)),
            },
            Val::Router(router) => match super::around::place_key(&first) {
                Some(key) => router
                    .prop(&key)
                    .map_or_else(|| Val::opaque(Some(nd)), |val| self.stored(val)),
                None => Val::opaque(Some(nd)),
            },
            Val::Sym(sym) => {
                if let SymKind::Http(what) = &sym.kind {
                    return self.http_item(what, &first, nd);
                }
                if let Some((of, "META")) = owner.as_member() {
                    if let (Some(_), Some(key)) = (of.as_http(), first.as_str()) {
                        return self.meta(&key, nd);
                    }
                }
                if let Some(Ty::Schema(schema)) = &sym.ty {
                    if let Some(inner) = first.as_str().and_then(|k| self.property(schema, &k)) {
                        return Val::shaped(inner);
                    }
                    return self.element_of(owner);
                }
                if let Some((pkg, path)) = owner.ext_name() {
                    if pkg == "os" && path == "environ" {
                        return match first.as_str() {
                            Some(name) => self.outside_value(&name, Some(nd)),
                            None => Val::opaque(Some(nd)),
                        };
                    }
                    if keys.is_empty() {
                        keys.push(Val::Nothing);
                    }
                    return generic(owner, keys, nd);
                }
                if owner.as_member().is_some() && owner.origin().is_some() {
                    return generic(owner, keys, nd);
                }
                Val::opaque(Some(nd))
            }
            _ => Val::opaque(Some(nd)),
        }
    }

    /// request.META['HTTP_X_API_KEY']
    pub fn meta(&self, key: &str, nd: &Nd) -> Val {
        match key.strip_prefix("HTTP_") {
            Some(name) => {
                let words: Vec<String> = name
                    .split('_')
                    .map(|w| {
                        let low = w.to_lowercase();
                        let mut chars = low.chars();
                        chars
                            .next()
                            .map(|c| format!("{}{}", c.to_uppercase(), chars.as_str()))
                            .unwrap_or_default()
                    })
                    .collect();
                self.read_field(Slot::Header, &words.join("-"), false)
            }
            None => Val::opaque(Some(nd)),
        }
    }

    pub fn set_item(&self, owner: &Val, key: &Val, val: Val) {
        match owner {
            Val::Map(map) => {
                let name = key
                    .display()
                    .or_else(|| key.origin().is_some().then(|| key_text(key)));
                self.touch(owner, name.as_deref(), Some(&val));
                match name {
                    Some(name) => map.set(&name, val),
                    None => map.open.set(true),
                }
            }
            Val::Router(router) => {
                if let Some(name) = super::around::place_key(key) {
                    router.set_prop(&name, val);
                }
            }
            Val::Inst(inst) if self.keeps_items(&inst.class) => {
                let known = owner.entry("%items");
                let items = known.clone().unwrap_or_else(|| Val::map(Vec::new()));
                if known.is_none() {
                    inst.props
                        .borrow_mut()
                        .push(("%items".to_owned(), items.clone()));
                }
                self.set_item(&items, key, val);
            }
            Val::Inst(_) => {
                if let (Some(Val::Router(router)), Some(name)) =
                    (owner.entry("%router"), key.as_str())
                {
                    router.set_prop(&name, val);
                }
            }
            Val::Sym(sym) => {
                if let (SymKind::Http(what), Some(name)) = (&sym.kind, key.as_str()) {
                    self.http_set_item(what, &name, val);
                } else if let Some((of, "headers")) = owner.as_member() {
                    // response.headers['Content-Type'] = ...
                    if let (Some(what), Some(name)) = (of.as_http(), key.as_str()) {
                        self.http_set_item(what, &name, val);
                    }
                }
            }
            _ => {}
        }
    }

    pub fn index(&self, val: &Val, i: usize) -> Val {
        match val {
            Val::List(items) => items
                .borrow()
                .get(i)
                .cloned()
                .unwrap_or_else(|| Val::opaque(None)),
            Val::OneOf(all) => Val::one_of(
                all.iter()
                    .filter(|v| matches!(v, Val::List(_)))
                    .map(|v| self.index(v, i))
                    .collect(),
            ),
            Val::Sym(_) => self.element_of(val),
            // A row of single columns
            Val::Map(map) if map.get("%row").is_some() => map
                .items
                .borrow()
                .get(i)
                .map_or_else(|| Val::opaque(None), |(_, v)| v.clone()),
            _ => Val::opaque(None),
        }
    }

    /// The items of something that is walked over, when they are known.
    pub fn known_items(&self, val: &Val) -> Option<Vec<Val>> {
        match val {
            Val::List(items) => Some(items.borrow().clone()),
            Val::Map(map) if !map.open.get() && map.get("%query").is_none() => Some(
                map.items
                    .borrow()
                    .iter()
                    .map(|(k, _)| Val::str(k))
                    .collect(),
            ),
            Val::Sym(_) if !self.following() => self.bottle_routes(val),
            // [*routes, *more]: a table is put in as a whole.
            Val::Router(router) if router.prop("%table").is_some() => Some(vec![val.clone()]),
            // urlpatterns += router.urls
            Val::Router(_) | Val::Inst(_)
                if self.as_router(val).is_some_and(|r| r.framework == "drf") =>
            {
                Some(vec![Val::Router(self.as_router(val)?)])
            }
            Val::Class(class) if self.is_enum(class) => Some(
                self.enum_values(class)
                    .into_iter()
                    .map(|(name, _)| self.class_item(class, &name, Val::Nothing))
                    .collect(),
            ),
            _ => None,
        }
    }

    /// One example of what is inside something.
    pub fn element_of(&self, val: &Val) -> Val {
        match val {
            Val::List(items) => Val::one_of(items.borrow().clone()),
            Val::Map(map) => match map.get("%query") {
                Some(Val::Class(class)) => self.row(&class),
                Some(_) => self.column_row(val),
                _ => Val::opaque(None),
            },
            Val::Sym(sym) => match &sym.ty {
                Some(Ty::Schema(schema)) => {
                    let whole = self.settled(schema);
                    match whole
                        .get("items")
                        .or_else(|| whole.get("additionalProperties"))
                    {
                        Some(inner) if inner.is_object() => Val::shaped(inner.clone()),
                        _ => Val::opaque(None),
                    }
                }
                _ => match sym.kind {
                    SymKind::Http(Http::Body) => {
                        self.note(|r| r.body_whole = true);
                        // A form of Falcon gives its parts one by one.
                        if self.family.get() == "falcon" {
                            return Val::http(Http::Field(Slot::Form, PART.to_owned()));
                        }
                        Val::opaque(None)
                    }
                    SymKind::Http(Http::Field(slot, ref key)) if key == READER => {
                        Val::http(Http::Field(slot, PART.to_owned()))
                    }
                    // for route in router.routes
                    SymKind::Member { ref of, ref name }
                        if name == "routes" && self.as_router(of).is_some() =>
                    {
                        Val::member(val.clone(), super::routers::ONE_ROUTE, None)
                    }
                    _ => Val::opaque(None),
                },
            },
            _ => Val::opaque(None),
        }
    }

    /// What with ... as gives: mostly the thing itself.
    pub fn entered(&self, val: Val) -> Val {
        match &val {
            Val::Inst(inst) => match inst
                .class
                .find_method("__aenter__")
                .or_else(|| inst.class.find_method("__enter__"))
            {
                Some(func) => {
                    let got = self.call_func(&func, Given::default(), Some(val.clone()), None);
                    if got.is_nothing() || got.is_opaque() {
                        val
                    } else {
                        got
                    }
                }
                None => val,
            },
            // with config.route_prefix_context('v1') as config
            Val::Map(_) => val.entry("%config").unwrap_or(val),
            _ => val,
        }
    }

    /// name[:-3], rule[1:] and the like, where both are known.
    fn part_of(&self, owner: &Val, slice: &Nd, scope: &Rc<Scope>) -> Val {
        let text = slice.text();
        let len = match owner {
            Val::Str(whole) => whole.chars().count(),
            Val::List(items) => items.borrow().len(),
            _ => return owner.clone(),
        } as i64;
        let ends: Vec<Option<i64>> = slice
            .kids()
            .iter()
            .map(|k| self.eval(k, scope).as_int())
            .collect();
        let (from, to) = match (
            ends.as_slice(),
            text.trim_start().starts_with(':'),
            text.matches(':').count(),
        ) {
            ([], _, 1) => (Some(0), Some(len)),
            ([to], true, 1) => (Some(0), *to),
            ([from], false, 1) => (*from, Some(len)),
            ([from, to], false, 1) => (*from, *to),
            _ => (None, None),
        };
        let (Some(from), Some(to)) = (from, to) else {
            // The order and the number do not matter for most uses.
            return if matches!(owner, Val::Str(_)) {
                Val::opaque(Some(slice))
            } else {
                owner.clone()
            };
        };
        let place = |i: i64| (if i < 0 { i + len } else { i }).clamp(0, len) as usize;
        let (from, to) = (place(from), place(to));
        let count = to.saturating_sub(from);
        match owner {
            Val::Str(whole) => Val::str(whole.chars().skip(from).take(count).collect::<String>()),
            Val::List(items) => Val::list(
                items
                    .borrow()
                    .iter()
                    .skip(from)
                    .take(count)
                    .cloned()
                    .collect(),
            ),
            _ => owner.clone(),
        }
    }

    // ----- Calls -----

    fn call(&self, nd: &Nd, scope: &Rc<Scope>) -> Val {
        let Some(callee) = nd.field("function") else {
            return Val::opaque(Some(nd));
        };
        let list = nd.field("arguments");
        if callee.is("identifier") && callee.text() == "super" {
            // super() and super(Class, self)
            let this = scope.get("%self").unwrap_or(Val::Nothing);
            let owner = scope.get("%owner").unwrap_or(Val::Nothing);
            return Val::map(vec![
                ("%super".to_owned(), owner),
                ("%this".to_owned(), this),
            ]);
        }
        let given = list
            .as_ref()
            .map(|l| self.arguments(l, scope))
            .unwrap_or_default();
        if let (true, Some(list), [a, b]) = (
            callee.text().ends_with("compare_digest"),
            &list,
            given.args.as_slice(),
        ) {
            self.login_by_hand(a, b, list);
            self.login_by_hand(b, a, list);
        }
        if callee.is("attribute") {
            let Some(object) = callee.field("object") else {
                return Val::opaque(Some(nd));
            };
            if let Some(val) = self.plugin_hook(&callee, &given) {
                return val;
            }
            let owner = self.eval(&object, scope);
            let name = callee.field_text("attribute");
            // app.url_map.add(Rule('/a', endpoint='a'))
            if name == "add"
                && !self.following()
                && object.is("attribute")
                && object.field_text("attribute") == "url_map"
            {
                let app = object.field("object").map(|o| self.eval(&o, scope));
                if let Some(app) = app.and_then(|a| self.as_router(&a)) {
                    self.rule_added(&app, given.args.first(), nd);
                    return Val::Null;
                }
            }
            if self.following() {
                return self.call_method(&owner, &name, given, Some(nd));
            }
            let before = self.count.get();
            let val = self.call_method(&owner, &name, given.clone(), Some(nd));
            if self.count.get() == before {
                let class = match &owner {
                    Val::Inst(inst) => Some(Rc::clone(&inst.class)),
                    Val::Class(class) => Some(Rc::clone(class)),
                    _ => None,
                };
                if class.is_some_and(|c| c.find_method(&name).is_some()) {
                    let key = format!("own:{}:{}", nd.f.rel, nd.line());
                    self.shared.borrow_mut().insert(key, Val::Bool(true));
                }
                self.generic_call(&owner, &name, &given, nd);
            }
            return val;
        }
        let func = self.eval(&callee, scope);
        self.call_val(&func, given, Some(nd))
    }

    /// Methods of super(): those of the bases, or what a library does.
    fn super_call(&self, map: &Val, name: &str, given: Given, at: Option<&Nd>) -> Val {
        let this = map.entry("%this").unwrap_or(Val::Nothing);
        let Some(Val::Class(owner)) = map.entry("%super") else {
            self.outside(&given);
            return Val::opaque(at);
        };
        let line = match &this {
            Val::Inst(inst) => inst.class.line_up(),
            _ => owner.line_up(),
        };
        let after = line
            .iter()
            .position(|c| Rc::ptr_eq(c, &owner))
            .map_or(1, |i| i + 1);
        for class in line.iter().skip(after) {
            if let Some(func) = class.method(name) {
                return self.call_func(&func, given, Some(this), at);
            }
        }
        if name == "__init__" {
            if let Val::Inst(inst) = &this {
                self.construct_base(inst, &owner, given, at);
            }
            return Val::Nothing;
        }
        if name == "__new__" {
            // The class a metaclass is making
            if let Some(made) = self.shared.borrow().get("%making").cloned() {
                return made;
            }
        }
        if let Some(Val::Router(router)) = this.entry("%router").filter(|_| !self.following()) {
            return self.router_call(&router, name, given, at);
        }
        if let Val::Inst(inst) = &this {
            let class = Rc::clone(&inst.class);
            return self.object_method(&this, &class, name, given, at);
        }
        self.outside(&given);
        Val::opaque(at)
    }

    pub fn builtin_method(&self, owner: &Val, name: &str, given: Given, at: Option<&Nd>) -> Val {
        match owner {
            Val::Map(map) => {
                if map.get("%super").is_some() {
                    return self.super_call(owner, name, given, at);
                }
                if let Some(val) = self.match_call(owner, name, &given) {
                    return val;
                }
                if map.get("%query").is_some() {
                    return self.query_call(owner, name, given, at);
                }
                if map.get(super::routers::CONFIG).is_some() {
                    let rel = at.map(|nd| nd.f.rel.as_str());
                    if let Some(val) = self.config_call(map, name, &given, rel) {
                        return val;
                    }
                }
                if let ("load" | "resolve", Some(entry)) = (name, map.get("%entry")) {
                    let found = entry.as_str().and_then(|e| self.pyramid_name(&e, at));
                    return found.unwrap_or_else(|| Val::opaque(at));
                }
                if map.get("%reply").is_some() {
                    return self.reply_call(owner, name);
                }
                if map.get("%parser").is_some() {
                    return self.parser_call(owner, name, given, at);
                }
                if map.get("%errors").is_some() && name == "add" {
                    map.set("%errors", Val::Bool(true));
                    return Val::Null;
                }
                if name == "get_response" && map.get("%row").is_some() {
                    let text = Val::shaped(string_schema());
                    let status = map.get("code").and_then(|c| c.as_int());
                    return super::replies::reply(status, "text/html", Some(text));
                }
                if name == "_asdict" {
                    let fields = owner.entries().into_iter().filter(|(k, _)| k != "%row");
                    return Val::map(fields.collect());
                }
                match name {
                    "update" => self.touch(owner, None, None),
                    "setdefault" => {
                        let key = given.args.first().and_then(Val::display);
                        self.touch(owner, key.as_deref(), given.args.get(1));
                        if let (Some(key), Some(val)) = (key, given.args.get(1)) {
                            if map.get(&key).is_none() {
                                map.set(&key, val.clone());
                            }
                        }
                    }
                    _ => {}
                }
                match name {
                    "get" | "pop" | "setdefault" => {
                        let key = given.args.first();
                        if key.is_some_and(|k| k.as_http() == Some(&Http::Method)) {
                            if let Some(found) = self.by_method(owner) {
                                return found;
                            }
                        }
                        let known = key.is_some_and(|k| {
                            k.display().is_some()
                                || k.origin().is_some()
                                || matches!(k, Val::Class(_) | Val::List(_))
                        });
                        if !known && self.following() {
                            // Any of the rows
                            let rows: Vec<Val> =
                                owner.entries().into_iter().map(|(_, v)| v).collect();
                            return if rows.is_empty() {
                                Val::opaque(at)
                            } else {
                                Val::one_of(rows)
                            };
                        }
                        let found = key.map(key_text).and_then(|k| map.get(&k));
                        let default = given.get(1, "default").filter(|d| {
                            // Without the whole table nobody knows that it is off.
                            !map.open.get()
                                || self.following()
                                || !matches!(d, Val::Null | Val::Bool(false))
                        });
                        found.or(default).unwrap_or(if map.open.get() {
                            Val::opaque(at)
                        } else {
                            Val::Null
                        })
                    }
                    "items" => Val::list(
                        owner
                            .entries()
                            .into_iter()
                            .map(|(k, v)| Val::list(vec![Val::str(k), v]))
                            .collect(),
                    ),
                    "keys" => Val::list(owner.entries().iter().map(|(k, _)| Val::str(k)).collect()),
                    "values" => Val::list(owner.entries().into_iter().map(|(_, v)| v).collect()),
                    "copy" => Val::map(owner.entries()),
                    "update" => {
                        // self.__dict__.update(...) sets attributes.
                        if let Some(object) = map.get("%self") {
                            let more = given
                                .args
                                .iter()
                                .flat_map(Val::entries)
                                .chain(given.named.iter().cloned());
                            for (key, val) in more {
                                self.set(&object, &key, val);
                            }
                        }
                        for arg in &given.args {
                            match arg {
                                Val::Map(other) => {
                                    if other.open.get() {
                                        map.open.set(true);
                                    }
                                    for (key, val) in arg.entries() {
                                        map.set(&key, val);
                                    }
                                }
                                other => {
                                    if let Some(what) = other.as_http() {
                                        self.whole_part(what);
                                    }
                                    map.open.set(true);
                                }
                            }
                        }
                        for (key, val) in given.named {
                            map.set(&key, val);
                        }
                        Val::Null
                    }
                    _ => {
                        self.outside(&given);
                        Val::opaque(at)
                    }
                }
            }
            Val::List(list) => {
                match name {
                    "append" | "add" => self.touch(owner, None, given.args.first()),
                    "insert" => self.touch(owner, None, given.args.get(1)),
                    "extend" | "update" => {
                        let one = given.args.first().map(|a| self.element_of(a));
                        self.touch(owner, None, one.as_ref());
                    }
                    _ => {}
                }
                match (name, given.args.first()) {
                    ("append" | "add", Some(item)) => list.borrow_mut().push(item.clone()),
                    ("insert", Some(_)) => {
                        if let Some(item) = given.args.get(1) {
                            list.borrow_mut().push(item.clone());
                        }
                    }
                    ("extend" | "update", Some(more)) => match self.known_items(more) {
                        // A list added to itself again and again has no end.
                        Some(more) if list.borrow().len() + more.len() > MOST_ITEMS => {
                            if let Some(nd) = at {
                                self.look(nd, crate::langs::script::TOO_LONG);
                            }
                        }
                        Some(more) => list.borrow_mut().extend(more),
                        None => {
                            let whole = at.and_then(|nd| self.with_unread(owner, more, nd));
                            let one = match whole.map(|w| w.items()) {
                                Some(items) => items.last().cloned().unwrap_or(Val::Nothing),
                                None => self.element_of(more),
                            };
                            list.borrow_mut().push(one);
                        }
                    },
                    ("copy", _) => return Val::list(list.borrow().clone()),
                    ("intersection" | "union" | "difference", Some(more)) if !self.following() => {
                        return match self.known_items(more) {
                            Some(more) => super::settings::of_sets(name, &list.borrow(), &more)
                                .unwrap_or_else(|| Val::opaque(at)),
                            None => Val::opaque(at),
                        };
                    }
                    ("pop", _) => return self.element_of(owner),
                    ("index" | "count", _) => return Val::shaped(json!({"type": "integer"})),
                    _ => {}
                }
                Val::Null
            }
            Val::Str(text) => match self.path_method(text, name, &given) {
                Some(done) => done,
                None => self.text_method(text, name, &given, at),
            },
            _ => {
                self.outside(&given);
                Val::opaque(at)
            }
        }
    }

    fn text_method(&self, text: &str, name: &str, given: &Given, at: Option<&Nd>) -> Val {
        let first = given.args.first().and_then(Val::as_str);
        let set: Vec<char> = first.as_deref().unwrap_or(" \t\r\n").chars().collect();
        match name {
            "strip" => Val::str(text.trim_matches(set.as_slice())),
            "lstrip" => Val::str(text.trim_start_matches(set.as_slice())),
            "rstrip" => Val::str(text.trim_end_matches(set.as_slice())),
            "lower" | "casefold" => Val::str(text.to_lowercase()),
            "upper" => Val::str(text.to_uppercase()),
            "title" | "capitalize" => {
                let mut chars = text.chars();
                match chars.next() {
                    Some(c) => Val::str(format!("{}{}", c.to_uppercase(), chars.as_str())),
                    None => Val::str(""),
                }
            }
            "replace" => match (first, given.args.get(1).and_then(Val::as_str)) {
                (Some(a), Some(b)) if fits(text.len() / a.len().max(1) + 1, b.len()) => {
                    Val::str(text.replace(&a, &b))
                }
                _ => Val::opaque(at),
            },
            "removeprefix" => Val::str(
                first
                    .as_deref()
                    .and_then(|p| text.strip_prefix(p))
                    .unwrap_or(text),
            ),
            "removesuffix" => Val::str(
                first
                    .as_deref()
                    .and_then(|p| text.strip_suffix(p))
                    .unwrap_or(text),
            ),
            "startswith" | "endswith" => match first {
                Some(part) if name == "startswith" => Val::Bool(text.starts_with(&part)),
                Some(part) => Val::Bool(text.ends_with(&part)),
                None => boolean(),
            },
            "split" | "rsplit" => {
                let most = given.get(1, "maxsplit").and_then(|m| m.as_int());
                let most = most.and_then(|m| usize::try_from(m).ok());
                let parts: Vec<&str> = match (&first, most) {
                    (Some(sep), None) if !sep.is_empty() => text.split(sep.as_str()).collect(),
                    (Some(sep), Some(most)) if !sep.is_empty() && name == "split" => {
                        text.splitn(most + 1, sep.as_str()).collect()
                    }
                    (Some(sep), Some(most)) if !sep.is_empty() => {
                        let mut parts: Vec<&str> = text.rsplitn(most + 1, sep.as_str()).collect();
                        parts.reverse();
                        parts
                    }
                    _ => text.split_whitespace().collect(),
                };
                Val::list(parts.into_iter().map(Val::str).collect())
            }
            "join" => {
                let items = given.args.first().map(Val::items).unwrap_or_default();
                let texts: Option<Vec<String>> = items.iter().map(Val::as_str).collect();
                match texts {
                    Some(texts)
                        if fits(texts.len(), text.len())
                            && fits(1, texts.iter().map(String::len).sum()) =>
                    {
                        Val::str(texts.join(text))
                    }
                    _ => Val::shaped(string_schema()),
                }
            }
            "format" | "format_map" => {
                let table = Given {
                    args: Vec::new(),
                    named: given.args.first().map(Val::entries).unwrap_or_default(),
                };
                match format_text(text, if name == "format" { given } else { &table }) {
                    Some(done) => Val::str(done),
                    None if self.following() => Val::shaped(string_schema()),
                    None => Val::opaque(at),
                }
            }
            "encode" | "decode" => Val::str(text),
            "isdigit" | "isnumeric" | "isdecimal" => {
                Val::Bool(!text.is_empty() && text.chars().all(char::is_numeric))
            }
            "isalpha" => Val::Bool(!text.is_empty() && text.chars().all(char::is_alphabetic)),
            "isalnum" => Val::Bool(!text.is_empty() && text.chars().all(char::is_alphanumeric)),
            // A path of a file that knows its folder.
            "resolve" | "absolute" => Val::str(text),
            _ => Val::opaque(at),
        }
    }

    /// Methods of a value of which only the type is known.
    pub fn typed_call(&self, owner: &Val, name: &str, given: Given, at: Option<&Nd>) -> Val {
        let Some(Ty::Schema(schema)) = owner.as_sym().and_then(|s| s.ty.clone()) else {
            return Val::opaque(at);
        };

        match name {
            "model_dump" | "dict" | "copy" | "model_copy" | "deepcopy" | "to_dict" | "_asdict" => {
                return owner.clone()
            }
            "json" | "model_dump_json" => {
                return Val::map(vec![("%json".to_owned(), owner.clone())])
            }
            "isoformat" => {
                let whole = self.settled(&schema);
                let format = whole.get("format").cloned().unwrap_or(json!("date-time"));
                return Val::shaped(json!({"type": "string", "format": format}));
            }
            "timestamp" | "total_seconds" => return Val::shaped(json!({"type": "number"})),
            "isoweekday" | "weekday" | "toordinal" => {
                return Val::shaped(json!({"type": "integer"}))
            }
            "date" => return Val::shaped(json!({"type": "string", "format": "date"})),
            "most_common" => {
                let pair = json!({"type": "array", "items": {}});
                return Val::shaped(json!({"type": "array", "items": pair}));
            }
            "get" | "pop" => {
                let key = given.args.first().and_then(Val::as_str);
                if let Some(inner) = key.and_then(|k| self.property(&schema, &k)) {
                    return Val::shaped(inner);
                }
                return self.element_of(owner);
            }
            "items" => {
                let one = self.element_of(owner);
                return Val::list(vec![Val::list(vec![Val::shaped(string_schema()), one])]);
            }
            "values" => return Val::list(vec![self.element_of(owner)]),
            "keys" => return Val::list(vec![Val::shaped(string_schema())]),
            "append" | "add" | "extend" | "update" => return Val::Null,
            _ => {}
        }
        text_result(name).unwrap_or_else(|| {
            self.outside(&given);
            Val::opaque(at)
        })
    }

    /// Call something that is not code of the repository.
    pub fn library_call(&self, callee: &Val, given: Given, at: Option<&Nd>) -> Val {
        match super::types::called(callee) {
            // get("/path")(handler) says the same as the decorator.
            Some((pkg, _)) if pkg == "litestar" => {
                if let (Some(target @ Val::Func(_)), Some(nd)) = (given.args.first(), at) {
                    return super::interp::with_decorator(target, callee, nd.line());
                }
            }
            // credentials = await bearer(request)
            Some((pkg, _))
                if pkg == "fastapi" && callee.as_call().is_some() && self.following() =>
            {
                if let Some(val) = self.security_by_hand(callee) {
                    return val;
                }
            }
            Some((pkg, word)) if pkg == "collections" && word == "namedtuple" => {
                if let Some(made) = named_tuple(callee, &given) {
                    return made;
                }
            }
            _ => {}
        }
        if let Some(val) = self.compiled_call(callee, &given, at) {
            return val;
        }
        if let Some(val) = self
            .env_call(callee, &given, at)
            .or_else(|| self.pyramid_outside(callee, &given, at))
        {
            return val;
        }
        if let Some((pkg, name)) = callee.ext_name() {
            let pkg = pkg.to_owned();
            let done = match pkg.as_str() {
                "%asgi" => {
                    self.asgi_send(&given);
                    return Val::Null;
                }
                "%wsgi" => {
                    self.wsgi_start(&given);
                    return Val::opaque(at);
                }
                "builtins" => return self.builtin(&name, callee, given, at),
                _ => self
                    .standard(&pkg, &name, &given, at)
                    .or_else(|| self.framework_call(&pkg, &name, &given, at)),
            };
            if let Some(val) = done {
                return val;
            }
            if !super::replies::keeps(&pkg, &name) {
                self.outside(&given);
            }
            return Val::call(callee.clone(), given.args, given.named, at);
        }
        if let Some((of, name)) = callee.as_member() {
            if let Some(val) = self.extension_call(of, name, &given, at) {
                return val;
            }
            // int-like and text methods of values that are not known.
            if let Some(val) = self.member_call(of, name, &given, at) {
                return val;
            }
            if of.origin().is_none() {
                if let Some(val) = text_result(name) {
                    return val;
                }
            }
        }
        if callee.origin().is_none() {
            self.outside(&given);
        }
        Val::call(callee.clone(), given.args, given.named, at)
    }

    fn builtin(&self, name: &str, callee: &Val, given: Given, at: Option<&Nd>) -> Val {
        let first = given.args.first().cloned();
        match (name, first) {
            ("int" | "float" | "bool", Some(val)) => {
                let kind = match name {
                    "int" => "integer",
                    "float" => "number",
                    _ => "boolean",
                };
                if let Some(Http::Field(slot, key)) = val.as_http() {
                    // The value itself stays the text it was.
                    let text = *slot != Slot::Body && self.schema_of(&val) == string_schema();
                    self.note(|r| r.refine(*slot, key, json!({ "type": kind })));
                    if !text {
                        return val;
                    }
                    self.shared
                        .borrow_mut()
                        .insert(super::types::text_key(*slot, key), Val::Null);
                    return Val::Sym(Rc::new(Sym {
                        kind: SymKind::Http(Http::Field(*slot, key.clone())),
                        at: None,
                        ty: Some(Ty::Schema(Rc::new(json!({ "type": kind })))),
                    }));
                }
                match (&val, name) {
                    (Val::Str(text), "int") => {
                        text.parse().map_or_else(|_| Val::opaque(at), Val::Int)
                    }
                    (Val::Int(_), "int") | (Val::Num(_), "float") => val,
                    (_, "bool") if val.truthy().is_some() => Val::Bool(val.truthy() == Some(true)),
                    _ => Val::shaped(json!({ "type": kind })),
                }
            }
            ("str" | "repr", Some(val)) => match val.display() {
                Some(text) => Val::str(text),
                None => {
                    if let Some(Http::Field(..)) = val.as_http() {
                        let turned = val.as_sym().is_some_and(|s| s.ty.is_some());
                        return if turned {
                            Val::shaped(string_schema())
                        } else {
                            val
                        };
                    }
                    let format = self.schema_of(&val).get("format").cloned();
                    match format {
                        Some(format) if self.following() => {
                            Val::shaped(json!({"type": "string", "format": format}))
                        }
                        _ if self.following() => Val::shaped(string_schema()),
                        _ => Val::opaque(at),
                    }
                }
            },
            ("str", None) => Val::str(""),
            ("len", Some(val)) => match &val {
                Val::List(items) if !self.following() => Val::Int(items.borrow().len() as i64),
                Val::Str(text) if !self.following() => Val::Int(text.chars().count() as i64),
                _ => Val::shaped(json!({"type": "integer"})),
            },
            ("id" | "hash", _) => Val::shaped(json!({"type": "integer"})),
            ("round", first) => match first {
                // With a number of digits it stays what it was.
                Some(val) if given.args.len() > 1 || !given.named.is_empty() => {
                    let kind = self.schema_of(&val).get("type").cloned();
                    let whole = kind == Some(json!("integer")) && val.as_http().is_none();
                    Val::shaped(json!({"type": if whole { "integer" } else { "number" }}))
                }
                _ => Val::shaped(json!({"type": "integer"})),
            },
            ("sum" | "abs", Some(val)) => {
                let inner = self.schema_of(&self.element_of(&val));
                if is_unknown_schema(&inner) {
                    Val::shaped(json!({"type": "number"}))
                } else {
                    Val::shaped(inner)
                }
            }
            ("min" | "max", Some(val)) => {
                if given.args.len() > 1 {
                    given
                        .args
                        .iter()
                        .find(|a| a.display().is_none())
                        .cloned()
                        .unwrap_or(val)
                } else {
                    self.element_of(&val)
                }
            }
            (
                "list" | "tuple" | "set" | "frozenset" | "sorted" | "reversed" | "iter",
                Some(val),
            ) => match self.known_items(&val) {
                Some(items) if name == "tuple" => Val::tuple(items),
                Some(items) => Val::list(items),
                None => {
                    let one = self.element_of(&val);
                    Val::shaped(json!({"type": "array", "items": self.schema_of(&one)}))
                }
            },
            ("list" | "tuple" | "set", None) => Val::list(Vec::new()),
            ("dict", first) => {
                let mut items = Vec::new();
                let mut open = false;
                match &first {
                    Some(Val::Map(map)) => {
                        items = map.items.borrow().clone();
                        open = map.open.get();
                    }
                    Some(Val::List(pairs)) => {
                        for pair in pairs.borrow().iter() {
                            let pair = pair.items();
                            if let [key, val] = pair.as_slice() {
                                items.push((key_text(key), val.clone()));
                            }
                        }
                    }
                    Some(other) => {
                        if let Some(what @ (Http::Query | Http::Headers | Http::Cookies)) =
                            other.as_http()
                        {
                            self.whole_part(what);
                            return Val::shaped(json!({
                                "type": "object",
                                "additionalProperties": {"type": "string"}
                            }));
                        }
                        if given.named.is_empty() {
                            return other.clone();
                        }
                        open = true;
                    }
                    None => {}
                }
                items.extend(given.named);
                if open {
                    open_map(items)
                } else {
                    Val::map(items)
                }
            }
            ("range", Some(_)) => {
                let ints: Option<Vec<i64>> = given.args.iter().map(Val::as_int).collect();
                match ints.as_deref() {
                    Some([end]) if *end < 2_000 => Val::list((0..*end).map(Val::Int).collect()),
                    Some([start, end]) if end - start < 2_000 => {
                        Val::list((*start..*end).map(Val::Int).collect())
                    }
                    _ => Val::shaped(json!({"type": "array", "items": {"type": "integer"}})),
                }
            }
            ("enumerate", Some(val)) => {
                let items = self
                    .known_items(&val)
                    .unwrap_or_else(|| vec![self.element_of(&val)]);
                Val::list(
                    items
                        .into_iter()
                        .enumerate()
                        .map(|(i, v)| Val::list(vec![Val::Int(i as i64), v]))
                        .collect(),
                )
            }
            ("zip", Some(_)) => {
                let lists: Vec<Vec<Val>> = given
                    .args
                    .iter()
                    .map(|a| {
                        self.known_items(a)
                            .unwrap_or_else(|| vec![self.element_of(a)])
                    })
                    .collect();
                let least = lists.iter().map(Vec::len).min().unwrap_or(0);
                Val::list(
                    (0..least)
                        .map(|i| Val::list(lists.iter().map(|l| l[i].clone()).collect()))
                        .collect(),
                )
            }
            ("map", Some(func)) => {
                let over = given.args.get(1).cloned().unwrap_or(Val::Nothing);
                let items = self
                    .known_items(&over)
                    .unwrap_or_else(|| vec![self.element_of(&over)]);
                Val::list(
                    items
                        .into_iter()
                        .map(|v| self.call_val(&func, Given::of(vec![v]), at))
                        .collect(),
                )
            }
            ("filter", Some(_)) => given.args.get(1).cloned().unwrap_or(Val::Nothing),
            ("next" | "anext", Some(val)) => self.element_of(&val),
            ("getattr", Some(val)) => {
                let Some(key) = given.args.get(1).and_then(Val::as_str) else {
                    return Val::opaque(at);
                };
                let found = self.get(&val, &key, at);
                let missing = found.as_member().is_some()
                    || found.ext_name().is_some_and(|(p, _)| p == "%late");
                match given.args.get(2) {
                    Some(default) if missing => default.clone(),
                    _ => found,
                }
            }
            ("setattr", Some(val)) => {
                if let (Some(key), Some(to)) =
                    (given.args.get(1).and_then(Val::as_str), given.args.get(2))
                {
                    self.set(&val, &key, to.clone());
                }
                Val::Null
            }
            ("isinstance", Some(val))
                if given.args.get(1).is_some_and(|t| {
                    t.ext_name().is_some_and(|(_, n)| {
                        matches!(
                            super::types::last(&n),
                            "UploadFile" | "FileField" | "FileStorage"
                        )
                    })
                }) =>
            {
                if let Some(Http::Field(slot, key)) = val.as_http() {
                    self.file_by_use(*slot, key, "file");
                }
                boolean()
            }
            ("isinstance", Some(val)) if at.is_some_and(is_guard) => {
                // if not isinstance(data["name"], str): the others are turned away
                let kind = given.args.get(1).and_then(checked_kind);
                if let (Some(Http::Field(slot, key)), Some(kind)) = (val.as_http(), kind) {
                    self.note(|r| {
                        let open = r.reads.iter().any(|x| {
                            x.slot == *slot && x.name == *key && is_unknown_schema(&x.schema)
                        });
                        if open {
                            r.refine(*slot, key, kind);
                        }
                    });
                }
                given
                    .args
                    .get(1)
                    .and_then(|ty| kind_is(&val, ty))
                    .map_or_else(boolean, Val::Bool)
            }
            ("isinstance", Some(val)) => given
                .args
                .get(1)
                .and_then(|ty| kind_is(&val, ty))
                .map_or_else(boolean, Val::Bool),
            ("callable", Some(Val::Str(_) | Val::Int(_) | Val::List(_) | Val::Bool(_)))
                if !self.following() =>
            {
                Val::Bool(false)
            }
            ("callable", Some(Val::Func(_) | Val::Class(_))) if !self.following() => {
                Val::Bool(true)
            }
            ("hasattr", Some(val)) if !self.following() => {
                let key = given.args.get(1).and_then(Val::as_str);
                key.and_then(|k| super::settings::has(&val, &k))
                    .map_or_else(boolean, Val::Bool)
            }
            ("isinstance" | "hasattr" | "callable" | "issubclass" | "any" | "all", _) => boolean(),
            ("print", _) => Val::Null,
            ("type", Some(Val::Inst(inst))) => Val::Class(Rc::clone(&inst.class)),
            ("dir", Some(val)) => match self.names_of(&val) {
                Some(names) => Val::list(names.into_iter().map(Val::str).collect()),
                None => val,
            },
            ("vars", Some(Val::Inst(inst))) => {
                let own = Val::Inst(inst);
                self.get(&own, "__dict__", at)
            }
            ("vars", Some(Val::Class(class))) => {
                let mut out = class.statics.borrow().clone();
                out.extend(
                    class
                        .methods
                        .borrow()
                        .iter()
                        .map(|(n, f)| (n.clone(), Val::Func(Rc::clone(f)))),
                );
                Val::map(out)
            }
            ("vars", Some(val)) => self.members_of(&val).map_or(val, Val::map),
            ("globals", None) => {
                let id = at.and_then(|nd| self.scope_at(Some(nd))).map(|s| s.module);
                id.and_then(|id| self.members_of(&Val::Module(id)))
                    .map_or_else(|| Val::opaque(at), Val::map)
            }
            ("__import__", Some(_)) => {
                let found = given.args.first().and_then(Val::as_str).zip(at);
                found
                    .and_then(|(name, nd)| self.by_dotted_name(&name, nd))
                    .unwrap_or_else(|| Val::opaque(at))
            }
            _ => {
                // An exception, or a builtin used as a decorator.
                Val::call(callee.clone(), given.args, given.named, at)
            }
        }
    }

    /// What pkgutil finds in a folder; walk_packages also goes into packages.
    fn modules_in(&self, dir: &str, prefix: &str, deeper: u32, out: &mut Vec<Val>) {
        for name in self.project.sources.names_in(dir) {
            let inner = format!("{dir}/{name}");
            let package = self.project.sources.is_dir(&inner);
            let short = name.trim_end_matches(".py");
            if short.starts_with("__") || !package && short == name || out.len() > 5_000 {
                continue;
            }
            let named = format!("{prefix}{short}");
            out.push(Val::list(vec![
                Val::opaque(None),
                Val::str(&named),
                Val::Bool(package),
            ]));
            if package && deeper > 0 {
                self.modules_in(&inner, &format!("{named}."), deeper - 1, out);
            }
        }
    }

    /// Modules that come with Python.
    fn standard(&self, pkg: &str, name: &str, given: &Given, at: Option<&Nd>) -> Option<Val> {
        let last = name.rsplit('.').next().unwrap_or(name);
        let first = given.args.first();
        let text = |i: usize| given.args.get(i).and_then(Val::as_str);
        if let Some(found) = self.finds_files(pkg, last, given, at) {
            return Some(found);
        }
        if matches!(pkg, "re" | "regex") {
            if let Some(found) = self.pattern_call(last, given, at) {
                return Some(found);
            }
        }
        Some(match (pkg, last) {
            ("os", "getenv") | ("decouple", "config" | "Config") => {
                self.setting(&given.text(0, "key")?, given.get(1, "default"), at)
            }
            ("os", "get") if name == "environ.get" => {
                self.setting(&text(0)?, given.get(1, "default"), at)
            }
            ("pyramid", "asbool") => super::settings::as_bool(first?)?,
            ("pyramid", "aslist") => super::settings::as_list(first?)?,
            ("urllib", "urlparse" | "urlsplit") => super::settings::url_parts(&text(0)?),
            ("os", "exists" | "isfile" | "isdir" | "isabs" | "islink") => boolean(),
            ("os", "getsize" | "getpid" | "cpu_count") => Val::shaped(json!({"type": "integer"})),
            ("os", "getmtime" | "getctime") => Val::shaped(json!({"type": "number"})),
            ("os", "basename") => match text(0) {
                Some(path) => Val::str(path.rsplit('/').next().unwrap_or("")),
                None => Val::shaped(string_schema()),
            },
            ("os", "splitext" | "split") if name.starts_with("path.") && self.following() => {
                Val::list(vec![
                    Val::shaped(string_schema()),
                    Val::shaped(string_schema()),
                ])
            }
            ("os", "getcwd") => Val::shaped(string_schema()),
            (
                "platform" | "socket",
                "node" | "gethostname" | "platform" | "system" | "machine" | "release"
                | "python_version" | "getfqdn",
            )
            | ("werkzeug", "secure_filename")
            | ("time", "strftime" | "ctime")
            | ("html" | "markupsafe", "escape" | "unescape")
            | ("re", "sub" | "escape")
            | ("textwrap", _) => Val::shaped(string_schema()),
            ("re", "findall" | "split") => {
                Val::shaped(json!({"type": "array", "items": {"type": "string"}}))
            }
            (
                "math",
                "ceil" | "floor" | "trunc" | "gcd" | "lcm" | "factorial" | "comb" | "perm"
                | "isqrt",
            )
            | ("time", "time_ns" | "monotonic_ns" | "perf_counter_ns")
            | ("bisect", "bisect" | "bisect_left" | "bisect_right") => {
                Val::shaped(json!({"type": "integer"}))
            }
            ("math", "isclose" | "isnan" | "isinf" | "isfinite") => boolean(),
            ("math" | "statistics", _) if at.is_some_and(|n| n.is("call")) => {
                Val::shaped(json!({"type": "number"}))
            }
            ("itertools", "islice") => {
                let one = self.element_of(first?);
                Val::shaped(json!({"type": "array", "items": self.schema_of(&one)}))
            }
            ("itertools", "chain" | "from_iterable") => {
                let parts = if last == "chain" {
                    given.args.clone()
                } else {
                    self.known_items(first?)?
                };
                let mut out = Vec::new();
                for part in &parts {
                    out.extend(
                        self.known_items(part)
                            .unwrap_or_else(|| vec![self.element_of(part)]),
                    );
                }
                Val::list(out)
            }
            ("os", "join") => {
                let parts: Option<Vec<String>> = given.args.iter().map(Val::as_str).collect();
                match parts {
                    None if self.following() => Val::shaped(string_schema()),
                    parts => Val::str(parts?.join("/")),
                }
            }
            ("os", "dirname") => {
                let path = text(0)?;
                Val::str(path.rsplit_once('/').map_or("", |(dir, _)| dir))
            }
            ("os", "abspath" | "realpath" | "normpath") | ("pathlib", "Path" | "PurePath") => {
                first?.clone()
            }
            ("os", "listdir") => {
                let dir = clean_path(&text(0)?)?;
                Val::list(
                    self.project
                        .sources
                        .names_in(&dir)
                        .iter()
                        .map(Val::str)
                        .collect(),
                )
            }
            ("pkgutil", "iter_modules" | "walk_packages") => {
                let prefix = given.get(1, "prefix").and_then(|p| p.as_str());
                let prefix = prefix.unwrap_or_default();
                let deepest = if last == "walk_packages" { 8 } else { 0 };
                let mut out = Vec::new();
                for dir in given.get(0, "path")?.items() {
                    let dir = clean_path(&dir.as_str()?)?;
                    self.modules_in(&dir, &prefix, deepest, &mut out);
                }
                Val::list(out)
            }
            ("importlib", "import_module") => {
                let nd = at?;
                let mut dotted = text(0)?;
                if let Some(rest) = dotted.strip_prefix("__main__") {
                    let own =
                        nd.f.rel
                            .trim_end_matches(".py")
                            .trim_end_matches("/__init__");
                    dotted = format!("{}{rest}", own.replace('/', "."));
                }
                let mut level = dotted.len() - dotted.trim_start_matches('.').len();
                let package = given.get(1, "package").and_then(|p| p.as_str());
                if let Some(package) = package.filter(|_| level > 0) {
                    // import_module('.views', package='shop.plugins')
                    let mut parts: Vec<&str> = package.split('.').collect();
                    parts.truncate(parts.len().saturating_sub(level - 1));
                    dotted = format!("{}.{}", parts.join("."), dotted.trim_start_matches('.'));
                    level = 0;
                }
                let target = self
                    .project
                    .resolve(dotted.trim_start_matches('.'), level, &nd.f.rel);
                match target {
                    Target::Library(_) => return None,
                    found => self.target_value(&found),
                }
            }
            ("pkg_resources", "iter_entry_points")
            | ("importlib" | "importlib_metadata", "entry_points") => {
                let group = given.name("group").and_then(|g| g.as_str());
                let group = group.or_else(|| text(0))?;
                let named = given.get(1, "name").and_then(|n| n.as_str());
                self.entry_points(&group, named.as_deref())
            }
            // partial(view_config, renderer="json") is called with more later.
            ("functools", "partial")
                if first.is_some_and(|f| f.origin().is_some()) && !given.named.is_empty() =>
            {
                Val::map(vec![
                    ("%partial".to_owned(), first?.clone()),
                    ("%args".to_owned(), Val::list(given.args[1..].to_vec())),
                    ("%named".to_owned(), Val::map(given.named.clone())),
                ])
            }
            ("functools", "partial") => {
                // route = partial(app.route, methods=['PUT'])
                let more = given.args.len() > 1 || !given.named.is_empty();
                if more && !self.following() && matches!(first?, Val::Sym(_)) {
                    return Some(Val::map(vec![
                        ("%partial".to_owned(), first?.clone()),
                        ("%args".to_owned(), Val::list(given.args[1..].to_vec())),
                        ("%named".to_owned(), Val::map(given.named.clone())),
                    ]));
                }
                first?.clone()
            }
            ("copy", "copy" | "deepcopy") | ("dataclasses", "asdict" | "replace") => first?.clone(),
            ("typing", "cast") => {
                // What is known about the value says more than the type.
                if let Some(val) = given
                    .args
                    .get(1)
                    .filter(|v| matches!(v, Val::Map(_) | Val::Inst(_) | Val::Router(_)))
                {
                    return Some(val.clone());
                }
                let scope = self.scope_at(at)?;
                self.value_of_type(first?, &scope)
            }
            // Settings are often kept as JSON.
            ("json" | "ujson" | "simplejson" | "rapidjson", "loads")
                if !self.following() && text(0).is_some() =>
            {
                super::settings::from_json(&text(0)?)
            }
            ("json" | "ujson" | "simplejson" | "rapidjson", "dumps")
                if !self.following() && text(0).is_some() =>
            {
                Val::str(serde_json::Value::from(text(0)?).to_string())
            }
            ("json" | "orjson" | "ujson" | "simplejson" | "rapidjson", "loads" | "load")
            | ("tornado", "json_decode") => match first?.as_http() {
                Some(Http::Url) => Val::opaque(at),
                Some(_) => {
                    self.note(|r| r.body_whole = true);
                    Val::http(Http::Body)
                }
                None if first?.entry("%raw").is_some() => {
                    self.note(|r| r.body_whole = true);
                    Val::http(Http::Body)
                }
                None => match first?.entry("%json") {
                    Some(inner) => inner,
                    None => Val::opaque(at),
                },
            },
            ("json" | "orjson" | "ujson" | "simplejson" | "rapidjson", "dumps")
            | ("tornado", "json_encode") => Val::map(vec![("%json".to_owned(), first?.clone())]),
            ("uuid", "uuid4" | "uuid1" | "uuid5" | "uuid7" | "UUID") => {
                if let Some(Http::Field(slot, key)) = first.and_then(|f| f.as_http()) {
                    let schema = json!({"type": "string", "format": "uuid"});
                    self.note(|r| r.refine(*slot, key, schema));
                    return first.cloned();
                }
                Val::shaped(json!({"type": "string", "format": "uuid"}))
            }
            (
                "datetime",
                "now" | "utcnow" | "today" | "fromtimestamp" | "fromisoformat" | "strptime"
                | "combine",
            )
            | ("django", "now") => {
                let format = if name.starts_with("date.") {
                    "date"
                } else {
                    "date-time"
                };
                let schema = json!({"type": "string", "format": format});
                if let Some(Http::Field(slot, key)) = first.and_then(|f| f.as_http()) {
                    self.note(|r| r.refine(*slot, key, schema.clone()));
                }
                Val::shaped(schema)
            }
            ("time", "time" | "perf_counter" | "monotonic") | ("random", "random" | "uniform") => {
                Val::shaped(json!({"type": "number"}))
            }
            ("random", "randint" | "randrange") => Val::shaped(json!({"type": "integer"})),
            ("random", "choice") => self.element_of(first?),
            ("secrets", _) | ("hashlib", _) | ("base64", _) => {
                if name.contains("compare_digest") {
                    boolean()
                } else {
                    Val::shaped(string_schema())
                }
            }
            ("hmac", "compare_digest") => boolean(),
            ("asyncio", "gather") => Val::list(given.args.clone()),
            ("asyncio", "run" | "create_task" | "wait_for" | "shield" | "ensure_future") => {
                first?.clone()
            }
            ("asyncio", _) => Val::opaque(at),
            ("logging" | "structlog" | "loguru" | "warnings" | "sentry_sdk", _) => {
                Val::ext("logging", &["logger"])
            }
            ("collections", "Counter") => {
                Val::shaped(json!({"type": "object", "additionalProperties": {"type": "integer"}}))
            }
            ("collections", "OrderedDict") if first.is_none() => Val::map(given.named.clone()),
            ("collections", "OrderedDict") => first?.clone(),
            ("collections", "deque") => {
                Val::list(first.and_then(|f| self.known_items(f)).unwrap_or_default())
            }
            ("collections", "defaultdict") => open_map(Vec::new()),
            ("collections" | "typing", "namedtuple" | "NamedTuple" | "TypedDict") => Val::call(
                Val::ext(pkg, &[last]),
                given.args.clone(),
                given.named.clone(),
                at,
            ),
            _ => return None,
        })
    }

    /// A setting that comes from outside, with the default the code gives.
    pub fn setting(&self, name: &str, default: Option<Val>, at: Option<&Nd>) -> Val {
        match default {
            Some(default) if !default.is_nothing() => {
                if let Some(text) = default.as_str() {
                    self.defaults.borrow_mut().push((text, name.to_owned()));
                }
                default
            }
            _ => self.outside_value(name, at),
        }
    }

    /// While an application is put together an object of a data class holds its
    /// settings: the value is the default of the field, and a switch is open.
    fn setting_held(&self, class: &Rc<Class>, name: &str, at: Option<&Nd>) -> Option<Val> {
        use super::types::DataKind;
        if self.following()
            || !matches!(
                self.data_kind(class),
                Some(DataKind::Pydantic | DataKind::Data)
            )
        {
            return None;
        }
        let outside = class
            .outside_bases()
            .iter()
            .any(|(_, base)| base.ends_with("BaseSettings"));
        let fixed = class.find_fixed(name);
        let field = fixed.as_ref().and_then(|val| {
            let (of, args, named) = val.as_call()?;
            let (_, word) = of.ext_name()?;
            matches!(
                word.rsplit('.').next(),
                Some("Field" | "field" | "ib" | "attrib")
            )
            .then(|| {
                let of = |key: &str| named.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
                of("default").or_else(|| args.first().cloned()).or_else(|| {
                    Some(self.call_val(
                        &of("default_factory").or_else(|| of("factory"))?,
                        Given::default(),
                        at,
                    ))
                })
            })
        });
        match field.unwrap_or(fixed) {
            Some(Val::Bool(_) | Val::Null | Val::Nothing) => Some(self.outside_value(name, at)),
            Some(Val::Sym(sym)) if matches!(sym.kind, SymKind::Opaque(_)) => None,
            Some(val) => {
                if let (Some(text), true) = (val.as_str(), outside) {
                    self.defaults.borrow_mut().push((text, name.to_owned()));
                }
                Some(val)
            }
            None if outside && self.annotated(class).iter().any(|(n, ..)| n == name) => {
                let row = self.object_get(&Val::Nothing, class, name);
                Some(
                    row.filter(|v| matches!(v, Val::Inst(_)))
                        .unwrap_or_else(|| self.outside_value(name, at)),
                )
            }
            None => None,
        }
    }

    /// A setting without a default: what an example file of the repository says
    /// about a path, or a value that is not known.
    fn outside_value(&self, name: &str, at: Option<&Nd>) -> Val {
        let or = |nd: &Nd| {
            nd.parent()
                .is_some_and(|p| p.is("boolean_operator") && p.field_text("operator") == "or")
        };
        if !self.following() && !at.is_some_and(or) {
            let near = at.map(|nd| nd.f.rel.clone()).unwrap_or_default();
            if let Some((value, file)) = self.project.sources.example(name, &near) {
                self.defaults
                    .borrow_mut()
                    .push((value.clone(), format!("{name} (set in {file})")));
                return Val::str(value);
            }
        }
        Val::Sym(Rc::new(Sym {
            kind: SymKind::Env(name.to_owned()),
            at: at.cloned(),
            ty: None,
        }))
    }

    pub fn scope_at(&self, at: Option<&Nd>) -> Option<Rc<Scope>> {
        Some(Rc::clone(&self.module(&at?.f.rel)?.scope))
    }

    /// Values of an object by name, for ** and the like.
    pub fn fields_of(&self, val: &Val) -> Vec<(String, Val)> {
        match val {
            Val::Map(map) if map.get("%query").is_none() => map.items.borrow().clone(),
            Val::Sym(_) | Val::Inst(_) => {
                let schema = self.schema_of(val);
                let whole = self.settled(&schema);
                whole
                    .get("properties")
                    .and_then(serde_json::Value::as_object)
                    .map(|props| {
                        props
                            .iter()
                            .map(|(k, v)| (k.clone(), Val::shaped(v.clone())))
                            .collect()
                    })
                    .unwrap_or_default()
            }
            _ => Vec::new(),
        }
    }

    /// Whether a value is an application, or an object built on one.
    pub fn as_router(&self, val: &Val) -> Option<Rc<crate::langs::script::graph::Router>> {
        match val {
            Val::Router(router) => Some(Rc::clone(router)),
            Val::Inst(_) => val.entry("%router")?.as_router(),
            _ => None,
        }
    }

    /// Class of a value that is one, looking through generic arguments.
    pub fn class_of(&self, val: &Val) -> Option<Rc<Class>> {
        self.deeper(None, || self.class_of_in(val))
    }

    fn class_of_in(&self, val: &Val) -> Option<Rc<Class>> {
        match val {
            Val::Class(class) => Some(Rc::clone(class)),
            Val::Inst(inst) => Some(Rc::clone(&inst.class)),
            Val::Sym(_) => {
                let (of, _, _) = val.as_call()?;
                let (inner, name) = of.as_member()?;
                (name == "[]").then(|| self.class_of(inner)).flatten()
            }
            _ => None,
        }
    }

    /// Note that a value of the request was used, for values given on whole.
    pub fn read_field(&self, slot: Slot, name: &str, required: bool) -> Val {
        self.note(|r| {
            let schema = match slot {
                Slot::Body => unknown_schema(),
                _ => string_schema(),
            };
            r.read(slot, name, schema, required);
        });
        Val::http(Http::Field(slot, name.to_owned()))
    }
}

/// X[a, b] of a type.
pub(super) fn generic(owner: &Val, keys: Vec<Val>, nd: &Nd) -> Val {
    Val::call(
        Val::member(owner.clone(), "[]", Some(nd)),
        keys,
        Vec::new(),
        Some(nd),
    )
}

/// A | B
pub(super) fn union_of(types: Vec<Val>) -> Val {
    Val::call(
        Val::member(Val::ext("typing", &["Union"]), "[]", None),
        types,
        Vec::new(),
        None,
    )
}

pub(super) fn boolean() -> Val {
    Val::shaped(json!({"type": "boolean"}))
}

fn env_name(sym: &Sym) -> Option<String> {
    match &sym.kind {
        SymKind::Env(name) => Some(name.clone()),
        _ => None,
    }
}

pub(super) fn is_property(func: &Func) -> bool {
    func.decorators.iter().any(|(d, _)| {
        d.ext_name().is_some_and(|(_, n)| {
            matches!(
                n.rsplit('.').next().unwrap_or(""),
                "property" | "cached_property" | "hybrid_property" | "computed_field"
            )
        }) || d
            .origin()
            .is_some_and(|(_, n)| n.ends_with("computed_field"))
    })
}

/// A tuple of which the fields can be read by name; as JSON it is a list.
fn named_tuple(kind: &Val, given: &Given) -> Option<Val> {
    let (_, args, _) = kind.as_call()?;
    let fields = args.get(1)?;
    let names: Vec<String> = match fields.as_str() {
        Some(text) => text
            .split([',', ' '])
            .filter(|w| !w.is_empty())
            .map(str::to_owned)
            .collect(),
        None => fields.items().iter().filter_map(Val::as_str).collect(),
    };
    let mut items = vec![("%row".to_owned(), Val::Bool(true))];
    for (i, name) in names.into_iter().enumerate() {
        let val = given.get(i, &name).unwrap_or_else(|| Val::opaque(None));
        items.push((name, val));
    }
    Some(Val::map(items))
}

/// now().year and the like.
fn date_part(schema: &serde_json::Value, name: &str) -> Option<Val> {
    let format = schema.get("format")?.as_str()?;
    let whole = match format {
        "date-time" | "date" | "time" => matches!(
            name,
            "year" | "month" | "day" | "hour" | "minute" | "second" | "microsecond"
        ),
        "duration" => matches!(name, "days" | "seconds" | "microseconds"),
        _ => false,
    };
    whole.then(|| Val::shaped(json!({"type": "integer"})))
}

/// Results of text methods on values that are not known.
fn text_result(name: &str) -> Option<Val> {
    Some(match name {
        "strip" | "lower" | "upper" | "title" | "capitalize" | "lstrip" | "rstrip" | "format"
        | "strftime" | "hexdigest" | "hex" | "decode" => Val::shaped(string_schema()),
        "isoformat" => Val::shaped(json!({"type": "string", "format": "date-time"})),
        "split" | "splitlines" => {
            Val::shaped(json!({"type": "array", "items": {"type": "string"}}))
        }
        "startswith" | "endswith" | "isdigit" | "isalnum" => boolean(),
        _ => return None,
    })
}

fn same(a: &Val, b: &Val) -> bool {
    match (a, b) {
        (Val::Null, Val::Null) => true,
        (Val::Null, _) | (_, Val::Null) => false,
        _ => a.display() == b.display(),
    }
}

/// The text a dictionary key is kept under.
pub(super) fn key_text(val: &Val) -> String {
    if let Some(text) = val.display() {
        return text;
    }
    if let Some((_, name)) = val.ext_name() {
        return name;
    }
    match val {
        Val::Class(class) => class.name.clone(),
        Val::List(items) => {
            let parts: Vec<String> = items.borrow().iter().map(key_text).collect();
            format!("({})", parts.join(", "))
        }
        _ => written(val),
    }
}

/// How a value that is not known is written in the code.
pub(super) fn written(val: &Val) -> String {
    match val {
        Val::Sym(sym) => match (&sym.kind, &sym.at) {
            (SymKind::Env(name), _) => name.clone(),
            (_, Some(nd)) => crate::langs::script::value::short(nd.text()),
            (SymKind::Opaque(text), None) => text.clone(),
            (SymKind::Ext { .. }, _) if val.ext_name().is_some_and(|(p, _)| p == "%late") => val
                .ext_name()
                .map(|(_, n)| super::types::last(&n).to_owned())
                .unwrap_or_default(),
            _ => val.words(),
        },
        other => other.display().unwrap_or_else(|| other.words()),
    }
}

fn number(text: &str) -> Val {
    let plain = text.replace('_', "").to_lowercase();
    let parsed = if let Some(hex) = plain.strip_prefix("0x") {
        i64::from_str_radix(hex, 16).ok()
    } else if let Some(octal) = plain.strip_prefix("0o") {
        i64::from_str_radix(octal, 8).ok()
    } else if let Some(binary) = plain.strip_prefix("0b") {
        i64::from_str_radix(binary, 2).ok()
    } else {
        plain.parse().ok()
    };
    parsed.map_or_else(|| Val::opaque(None), Val::Int)
}

fn unescape(text: &str) -> String {
    if !text.contains('\\') {
        return text.to_owned();
    }
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('\n') => {}
            Some(q @ ('\\' | '\'' | '"')) => out.push(q),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

/// '%s/%s' % (a, b)
fn percent(text: &str, args: &[Val]) -> Option<String> {
    let mut out = String::new();
    let mut args = args.iter();
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        match chars.next()? {
            '%' => out.push('%'),
            's' | 'd' | 'i' => out.push_str(&args.next()?.display()?),
            _ => return None,
        }
        if out.len() > MOST_TEXT {
            return None;
        }
    }
    Some(out)
}

/// '{}/{name}'.format(...)
fn format_text(text: &str, given: &Given) -> Option<String> {
    let mut out = String::new();
    let mut rest = text;
    let mut next = 0;
    while let Some(start) = rest.find(['{', '}']) {
        out.push_str(&rest[..start]);
        let tail = &rest[start..];
        if tail.starts_with("{{") || tail.starts_with("}}") {
            out.push_str(&tail[..1]);
            rest = &tail[2..];
            continue;
        }
        let end = tail.find('}')?;
        let name = tail.get(1..end)?.split([':', '!']).next()?;
        let val = if name.is_empty() {
            next += 1;
            given.args.get(next - 1)?.clone()
        } else if let Ok(i) = name.parse::<usize>() {
            given.args.get(i)?.clone()
        } else {
            given.name(name)?
        };
        out.push_str(&val.display()?);
        if out.len() > MOST_TEXT {
            return None;
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    Some(out)
}

/// Whether the outcome of a check only turns requests away: "not isinstance(..)".
fn is_guard(call: &Nd) -> bool {
    let mut at = call.parent();
    while let Some(nd) = at {
        match nd.kind() {
            "parenthesized_expression" => at = nd.parent(),
            "not_operator" | "assert_statement" => return true,
            _ => return false,
        }
    }
    false
}

/// The type a value is checked for with isinstance().
fn checked_kind(ty: &Val) -> Option<serde_json::Value> {
    let one = |v: &Val| {
        let (_, name) = v.ext_name()?;
        Some(match name.as_str() {
            "str" => "string",
            "int" => "integer",
            "float" => "number",
            "bool" => "boolean",
            "dict" => "object",
            "list" => "array",
            _ => return None,
        })
    };
    let kinds: Option<Vec<&str>> = ty.items().iter().map(one).collect();
    match kinds?.as_slice() {
        ["integer", "number"] | ["number", "integer"] => Some(json!({"type": "number"})),
        ["array"] => Some(json!({"type": "array", "items": {}})),
        [only] => Some(json!({ "type": only })),
        _ => None,
    }
}

/// Whether a value is of one of these types, when that is certain.
pub(super) fn kind_is(val: &Val, ty: &Val) -> Option<bool> {
    let types = ty.items();
    if types.is_empty() {
        return None;
    }
    if let Some(router) = val
        .as_router()
        .or_else(|| val.entry("%router")?.as_router())
    {
        let of_library = |t: &Val| -> Option<bool> {
            if let (Val::Class(class), Val::Inst(inst)) = (t, val) {
                return Some(inst.class.line_up().iter().any(|c| Rc::ptr_eq(c, class)));
            }
            let (_, name) = t.ext_name()?;
            let name = super::types::last(&name).to_owned();
            let group = [
                "Blueprint",
                "APIBlueprint",
                "APIRouter",
                "Router",
                "RouteTableDef",
                "BlueprintGroup",
            ];
            if group.contains(&name.as_str()) {
                return Some(!router.is_app);
            }
            super::APPS
                .contains(&name.as_str())
                .then_some(router.is_app)
        };
        let all: Option<Vec<bool>> = types.iter().map(of_library).collect();
        return all.map(|a| a.contains(&true));
    }
    // A decorator for functions and for classes: isinstance(view, type)
    if types
        .iter()
        .all(|t| t.ext_name() == Some(("builtins", "type".to_owned())))
    {
        match val {
            Val::Class(_) => return Some(true),
            Val::Func(_) => return Some(false),
            _ => {}
        }
    }
    // Functions, classes and modules next to the routers of a module.
    if matches!(
        val,
        Val::Func(_) | Val::Class(_) | Val::Module(_) | Val::Null | Val::Str(_) | Val::Int(_)
    ) || val.ext_name().is_some() && val.as_call().is_none()
    {
        let router = |t: &Val| {
            t.ext_name().is_some_and(|(_, n)| {
                let name = super::types::last(&n).to_owned();
                name.contains("Router")
                    || name.contains("Blueprint")
                    || super::APPS.contains(&name.as_str())
            })
        };
        if types.iter().all(router) {
            return Some(false);
        }
    }
    if let Val::Inst(inst) = val {
        let mut sure = true;
        for one in &types {
            match one {
                Val::Class(class) if inst.class.line_up().iter().any(|c| Rc::ptr_eq(c, class)) => {
                    return Some(true)
                }
                Val::Class(_) => {}
                other => sure &= other.ext_name().is_some_and(|(p, _)| p == "builtins"),
            }
        }
        return (sure && inst.class.outside_bases().is_empty()).then_some(false);
    }
    let names: Vec<String> = types
        .iter()
        .filter_map(|t| Some(super::types::last(&t.ext_name()?.1).to_owned()))
        .collect();
    if names.len() != types.len() {
        return None;
    }
    let has = |all: &[&str]| names.iter().any(|n| all.contains(&n.as_str()));
    match val {
        Val::Map(_) if val.entry("%reply").is_some() => {
            Some(names.iter().any(|n| n.ends_with("Response")))
        }
        // An entry of a table that is no longer a tuple.
        Val::Map(_)
            if (val.entry("%rule").is_some() || val.entry("%entry").is_some())
                && names
                    .iter()
                    .all(|n| matches!(n.as_str(), "tuple" | "list" | "str" | "dict" | "set")) =>
        {
            Some(false)
        }
        Val::Map(map) if map.items.borrow().iter().any(|(k, _)| k.starts_with('%')) => None,
        Val::Map(_) => Some(has(&["dict", "Mapping", "MutableMapping"])),
        Val::List(items) if items.is_tuple() => Some(has(&["tuple", "Sequence", "Iterable"])),
        Val::List(items) => {
            // (body, status) and (body, status, headers)
            let items = items.borrow();
            let answer =
                matches!(items.len(), 2 | 3) && super::replies::status_of(&items[1]).is_some();
            if has(&["Sequence", "Iterable"]) || has(&["list"]) && has(&["tuple"]) {
                Some(true)
            } else {
                Some(has(&[if answer { "tuple" } else { "list" }]))
            }
        }
        Val::Str(_) => Some(has(&["str"])),
        _ => None,
    }
}
