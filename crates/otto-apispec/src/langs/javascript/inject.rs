//! Containers that make the objects of a program: inversify, tsyringe, typedi
//! and awilix. A class that is asked for is made with what its constructor
//! names, so that the routes it registers are found.

use std::rc::Rc;

use super::eval::entry_key;
use super::interp::{names_in, Js, ParamDecl};
use crate::ast::Nd;
use crate::langs::script::value::{Class, Val};

/// Packages with a container.
const CONTAINERS: &[&str] = &[
    "inversify",
    "tsyringe",
    "typedi",
    "awilix",
    "@n8n/di",
    "injection-js",
    "typescript-ioc",
    "tsyringe-neo",
];

/// asClass(Shop).singleton() of awilix: what is made, and how.
fn awilix_entry(val: &Val) -> Option<(String, Val)> {
    let mut at = val.clone();
    for _ in 0..6 {
        let (callee, args, _) = at.as_call()?;
        if let Some((pkg, name)) = callee.ext_name() {
            let word = name.rsplit('.').next().unwrap_or("").to_owned();
            return (pkg == "awilix")
                .then(|| args.first().cloned())?
                .map(|made| (word, made));
        }
        let inner = callee.as_member()?.0.clone();
        at = inner;
    }
    None
}

impl Js {
    pub(super) fn bind_value(&self, key: &Val, how: &str, val: Val) {
        let entry = Val::map(vec![
            ("how".to_owned(), Val::str(how)),
            ("val".to_owned(), val),
        ]);
        self.shared
            .borrow_mut()
            .insert(format!("bound:{}", entry_key(key)), entry);
    }

    /// What a container gives for a key.
    fn in_container(&self, key: &str) -> Option<Val> {
        let entry = self.shared.borrow().get(&format!("bound:{key}")).cloned()?;
        let val = entry.entry("val")?;
        let made = match entry.entry("how")?.as_str()?.as_str() {
            "class" => match &val {
                Val::Class(class) => self.injected(class),
                _ => return None,
            },
            "function" => {
                let known = entry.entry("made");
                if let Some(known) = known {
                    return Some(known);
                }
                // While it is made nobody can ask for it again.
                if let Val::Map(map) = &entry {
                    map.set("made", Val::opaque(None));
                }
                let args = match &val {
                    Val::Func(func) => self
                        .params_of(&func.nd)
                        .iter()
                        .map(|p| self.wanted(p, None))
                        .collect(),
                    _ => Vec::new(),
                };
                let made = self.settled_call(&val, args);
                if let Val::Map(map) = &entry {
                    map.set("made", made.clone());
                }
                return Some(made);
            }
            "same" => return self.in_container(&entry_key(&val)).or(Some(val)),
            _ => val,
        };
        Some(made)
    }

    pub(super) fn settled_call(&self, func: &Val, args: Vec<Val>) -> Val {
        // Making it must not count as part of a handler.
        let records = self.records.replace(Vec::new());
        let made = self.call_val(func, args, None);
        self.records.replace(records);
        made
    }

    /// The names of an object that a parameter stands for, with their values.
    fn by_names(&self, param: &ParamDecl, body: Option<&Nd>) -> Option<Val> {
        let names = if param.pattern.is("object_pattern") {
            names_in(&param.pattern)
        } else {
            let own = param.pattern.text();
            let used = body?.all("member_expression");
            let mut names: Vec<String> = Vec::new();
            for one in used.iter().filter(|m| m.field_text("object") == own) {
                let name = one.field_text("property");
                if !names.contains(&name) {
                    names.push(name);
                }
            }
            names
        };
        let mut found = Vec::new();
        for name in names {
            if let Some(val) = self.in_container(&name) {
                found.push((name, val));
            }
        }
        if found.is_empty() {
            return None;
        }
        let map = Val::map(found);
        if let Val::Map(inner) = &map {
            inner.open.set(true);
        }
        Some(map)
    }

    /// The value for one parameter of something a container makes.
    fn wanted(&self, param: &ParamDecl, class: Option<&Rc<Class>>) -> Val {
        if let Some(class) = class {
            for (mark, _) in self.decorators(&param.decorators, &class.scope) {
                let named = mark.as_call().and_then(|(of, args, _)| {
                    let (_, word) = of.ext_name()?;
                    let word = word.rsplit('.').next()?.to_ascii_lowercase();
                    (word == "inject").then(|| args.first().cloned())?
                });
                let Some(mut key) = named else { continue };
                if let Val::Func(_) = &key {
                    key = self.settled_call(&key, Vec::new());
                }
                if let Some(val) = self.given_for(&key) {
                    return val;
                }
            }
            if param
                .ty
                .as_ref()
                .is_some_and(|ty| self.names_service(ty.text(), class))
            {
                return super::nest_config::service();
            }
            if let Some(ty) = &param.ty {
                let ty = self.type_here(ty, &class.scope);
                if let Some(inner) = self.class_of(&ty) {
                    let known = self.in_container(&entry_key(&Val::Class(Rc::clone(&inner))));
                    return known.unwrap_or_else(|| self.injected(&inner));
                }
                return Val::typed(ty, param.ty.as_ref());
            }
        }
        let body = param.pattern.parent().and_then(|list| {
            let mut up = Some(list);
            while let Some(nd) = up {
                if let Some(body) = nd.field("body") {
                    return Some(body);
                }
                up = nd.parent();
            }
            None
        });
        self.by_names(param, body.as_ref())
            .or_else(|| self.in_container(param.pattern.text()))
            .unwrap_or_else(|| Val::opaque(None))
    }

    /// The one object of a class, made with what its constructor asks for.
    pub(super) fn injected(&self, class: &Rc<Class>) -> Val {
        let key = format!("single:{}", Val::Class(Rc::clone(class)).address());
        if let Some(known) = self.shared.borrow().get(&key).cloned() {
            return known;
        }
        // Two classes may ask for each other.
        self.shared
            .borrow_mut()
            .insert(key.clone(), Val::opaque(None));
        let ctor = class.find_method("constructor");
        let args = match &ctor {
            Some(ctor) => self
                .params_of(&ctor.nd)
                .iter()
                .map(|p| self.wanted(p, Some(class)))
                .collect(),
            None => Vec::new(),
        };
        let records = self.records.replace(Vec::new());
        let made = self.instance(class, args, None);
        self.records.replace(records);
        self.shared.borrow_mut().insert(key, made.clone());
        made
    }

    /// container.get(key)
    pub(super) fn given_for(&self, key: &Val) -> Option<Val> {
        if let Some(val) = self.in_container(&entry_key(key)) {
            return Some(val);
        }
        match key {
            Val::Class(class) => Some(self.injected(class)),
            _ => None,
        }
    }

    /// new ContainerModule((bind) => { ... }): bind is a parameter, or part of it.
    pub(super) fn container_module(&self, made: &Val, args: &[Val]) -> bool {
        let is_module = made.ext_name().is_some_and(|(pkg, name)| {
            pkg == "inversify"
                && matches!(name.as_str(), "ContainerModule" | "AsyncContainerModule")
        });
        let Some(Val::Func(func)) = args.first().filter(|_| is_module && !self.following()) else {
            return false;
        };
        self.call_func(func, vec![Val::ext("inversify", &["%module"])], None, None);
        true
    }

    /// container.cradle.shop
    pub(super) fn cradle(&self, owner: &Val, name: &str) -> Option<Val> {
        let (_, word) = owner.as_member()?;
        (word == "cradle").then(|| self.in_container(name))?
    }

    /// Calls on a container: what it is told, and what it is asked for.
    pub(super) fn container_call(&self, of: &Val, name: &str, args: &[Val]) -> Option<Val> {
        let package = of.origin().map(|(pkg, _)| pkg).unwrap_or("");
        let is_container = CONTAINERS.contains(&package);
        let first = args.first();
        // container.bind(KEY).to(Shop)
        let bound_to = of.as_call().and_then(|(callee, keys, _)| {
            let named = callee.as_member().map(|(_, n)| n.to_owned());
            let plain = callee.as_sym().is_some() && callee.as_member().is_none();
            (plain || matches!(named.as_deref(), Some("bind" | "rebind")))
                .then(|| keys.first().cloned())?
        });
        if let Some(key) = bound_to {
            match (name, first) {
                ("to", Some(class @ Val::Class(_))) => {
                    self.bind_value(&key, "class", class.clone())
                }
                ("toSelf", None) => self.bind_value(&key, "class", key.clone()),
                ("toConstantValue", Some(val)) => self.bind_value(&key, "value", val.clone()),
                ("toDynamicValue", Some(make)) => self.bind_value(&key, "function", make.clone()),
                ("toService", Some(other)) => self.bind_value(&key, "same", other.clone()),
                _ => return None,
            }
            return Some(Val::opaque(None));
        }
        match name {
            "get" | "resolve" | "getInstance" | "getAsync" | "make"
                if is_container || matches!(first, Some(Val::Class(_))) =>
            {
                self.given_for(first?)
            }
            "register" | "registerSingleton" | "registerInstance" | "registerType"
                if is_container =>
            {
                if let Some(Val::Map(map)) = first {
                    let rows = map.items.borrow().clone();
                    for (key, val) in rows {
                        let (how, made) = match awilix_entry(&val) {
                            Some((word, made)) if word == "asClass" => ("class", made),
                            Some((word, made)) if word == "asFunction" => ("function", made),
                            Some((_, made)) => ("value", made),
                            None => continue,
                        };
                        self.bind_value(&Val::str(&key), how, made);
                    }
                    return Some(of.clone());
                }
                let key = first?;
                let val = args.get(1).cloned().unwrap_or_else(|| key.clone());
                let used = |word: &str| val.entry(word).filter(|v| !v.is_nothing());
                if let Some((word, made)) = awilix_entry(&val) {
                    let how = match word.as_str() {
                        "asClass" => "class",
                        "asFunction" => "function",
                        _ => "value",
                    };
                    self.bind_value(key, how, made);
                } else if let Val::Class(_) = &val {
                    self.bind_value(key, "class", val);
                } else if let Some(class) = used("useClass") {
                    self.bind_value(key, "class", class);
                } else if let Some(make) = used("useFactory") {
                    self.bind_value(key, "function", make);
                } else if let Some(other) = used("useToken") {
                    self.bind_value(key, "same", other);
                } else {
                    self.bind_value(key, "value", used("useValue").unwrap_or(val));
                }
                Some(of.clone())
            }
            "set" if is_container => {
                let rows = match first? {
                    Val::List(list) => list.borrow().clone(),
                    one if one.entry("id").is_some() => vec![one.clone()],
                    key => {
                        self.bind_value(key, "value", args.get(1)?.clone());
                        return Some(of.clone());
                    }
                };
                for row in rows {
                    let Some(key) = row.entry("id") else { continue };
                    if let Some(val) = row.entry("value") {
                        self.bind_value(&key, "value", val);
                    } else if let Some(class) = row.entry("type") {
                        self.bind_value(&key, "class", class);
                    }
                }
                Some(of.clone())
            }
            _ => None,
        }
    }
}
