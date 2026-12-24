//! Lists and maps a program fills while it sets up its routes. Inside a handler they
//! are only examples, so nothing here runs then.

use std::rc::Rc;

use super::eval::{Args, CallIn, Frame, Host, Val, Vm};
use super::ir::*;
use super::schema::{is_list, is_map, unwrap};

/// Most items a list or map keeps.
const MOST: usize = 400;

/// The calls that give the value of a key and make it where there is none.
const MAKING: &[&str] = &["computeIfAbsent", "getOrPut", "GetOrAdd"];

/// The items of a list that is known, or of one that starts empty.
fn items(val: &Val) -> Option<Vec<Val>> {
    match val {
        Val::List(list) => Some(list.clone()),
        Val::Typed(t) if is_list(unwrap(t).simple()) => Some(Vec::new()),
        Val::Sym(s) if s.is_call && s.args.is_empty() && is_list(&s.name) => Some(Vec::new()),
        _ => None,
    }
}

fn entries(val: &Val) -> Option<Vec<(String, Val)>> {
    match val {
        Val::Map(map) => Some(map.clone()),
        Val::Typed(t) if is_map(unwrap(t).simple()) => Some(Vec::new()),
        Val::Sym(s) if s.is_call && s.args.is_empty() && is_map(&s.name) => Some(Vec::new()),
        _ => None,
    }
}

fn put(map: &mut Vec<(String, Val)>, key: String, val: Val) {
    match map.iter_mut().find(|(k, _)| *k == key) {
        Some((_, v)) => *v = val,
        None => map.push((key, val)),
    }
}

/// The entries of a map as pairs.
pub(crate) fn pairs_of(map: &[(String, Val)]) -> Vec<Val> {
    let pair = |(k, v): &(String, Val)| Val::List(vec![Val::str(k), v.clone()]);
    map.iter().map(pair).collect()
}

/// A property of a map or of one of its entries.
pub(crate) fn property(val: &Val, name: &str) -> Option<Val> {
    match val {
        Val::Map(map) => Some(match name {
            "values" | "Values" => Val::List(map.iter().map(|(_, v)| v.clone()).collect()),
            "keys" | "Keys" => Val::List(map.iter().map(|(k, _)| Val::str(k)).collect()),
            "entries" => Val::List(pairs_of(map)),
            "size" | "Count" => Val::Int(i64::try_from(map.len()).ok()?),
            _ => return None,
        }),
        Val::List(list) => match (name, list.as_slice()) {
            ("key" | "Key" | "getKey" | "first" | "Item1", [k, _]) => Some(k.clone()),
            ("value" | "Value" | "getValue" | "second" | "Item2", [_, v]) => Some(v.clone()),
            ("size" | "Count" | "Length" | "length", _) => {
                Some(Val::Int(i64::try_from(list.len()).ok()?))
            }
            _ => None,
        },
        _ => None,
    }
}

/// A call on a map whose entries are known.
pub(crate) fn map_call(
    vm: &Vm<'_>,
    host: &mut dyn Host,
    map: &[(String, Val)],
    c: &CallIn<'_>,
) -> Option<Val> {
    let find = |key: &str| map.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone());
    let list = |name: &str| property(&Val::Map(map.to_vec()), name);
    match c.name {
        "get" | "getValue" | "getOrDefault" | "GetValueOrDefault" => {
            let key = vm.said(host, c.arg(0)?)?;
            find(&key).or_else(|| c.arg(1).cloned())
        }
        "containsKey" | "ContainsKey" => {
            let key = vm.said(host, c.arg(0)?)?;
            Some(Val::Bool(find(&key).is_some()))
        }
        "isEmpty" => Some(Val::Bool(map.is_empty())),
        "isNotEmpty" => Some(Val::Bool(!map.is_empty())),
        "values" => list("values"),
        "keySet" | "keys" => list("keys"),
        "entrySet" | "entries" | "toList" | "asSequence" | "ToList" => {
            Some(Val::List(pairs_of(map)))
        }
        "forEach" | "ForEach" | "onEach" => {
            let action = c.last().filter(|v| v.is_fn())?;
            for (key, val) in map {
                let args: Args = match takes(action) {
                    2 => vec![(None, Val::str(key)), (None, val.clone())],
                    _ => vec![(None, Val::List(vec![Val::str(key), val.clone()]))],
                };
                vm.invoke(host, action, args);
            }
            Some(Val::Null)
        }
        _ => None,
    }
}

/// `new Dictionary<string, X> { ["/x"] = y }`, whose entries come as pairs.
pub(super) fn filled(vm: &Vm<'_>, host: &mut dyn Host, ty: &Type, items: &[Val]) -> Option<Val> {
    if vm.shallow.get() || items.is_empty() || !is_map(ty.simple()) {
        return None;
    }
    let mut out = Vec::new();
    for item in items {
        let Val::List(pair) = item else { return None };
        let [key, val] = pair.as_slice() else {
            return None;
        };
        put(&mut out, vm.said(host, key)?, val.clone());
    }
    Some(Val::Map(out))
}

/// `context.getBeansOfType(Part.class)`: an object of every class of a type.
pub(crate) fn beans(vm: &Vm<'_>, host: &mut dyn Host, c: &CallIn<'_>) -> Option<Val> {
    if let Some(all) = provided(vm, host, c) {
        return Some(all);
    }
    let known = matches!(
        c.name,
        "getBeansOfType" | "getBeanProvider" | "getBean" | "getAllInstances"
    );
    if !known || vm.shallow.get() {
        return None;
    }
    let ty = c.given_type()?;
    vm.prog.class(&ty.name)?;
    let all = vm.instance(host, &ty);
    if c.name == "getBean" {
        return Some(all);
    }
    let all = all.each();
    // Spring gives them by their names.
    let spring = c.name == "getBeansOfType" && vm.prog.uses(&["org.springframework"]);
    Some(match spring {
        true => {
            let named = all.into_iter().enumerate();
            Val::Map(named.map(|(i, v)| (format!("bean{i}"), v)).collect())
        }
        false => Val::List(all),
    })
}

/// `parts.orderedStream()` of an `ObjectProvider<Part>`, and the same of the
/// `Instance<Part>` of CDI: an object of every class of the type.
fn provided(vm: &Vm<'_>, host: &mut dyn Host, c: &CallIn<'_>) -> Option<Val> {
    let Some(Val::Typed(ty)) = c.recv else {
        return None;
    };
    if !matches!(ty.simple(), "ObjectProvider" | "Instance") || vm.shallow.get() {
        return None;
    }
    let item = ty.args.first()?;
    vm.prog.class(&item.name)?;
    let all = vm.instance(host, item);
    match c.name {
        "orderedStream" | "stream" | "iterator" => Some(Val::List(all.each())),
        "forEach" => {
            let action = c.last().filter(|v| v.is_fn())?;
            for one in all.each() {
                vm.invoke(host, action, vec![(None, one)]);
            }
            Some(Val::Null)
        }
        "getObject" | "getIfAvailable" | "getIfUnique" | "get" => Some(all),
        _ => None,
    }
}

/// How many parameters code has.
fn takes(val: &Val) -> usize {
    match val {
        Val::Fn(f) => f.params().len(),
        _ => 1,
    }
}

impl Vm<'_> {
    /// A value as text, the way it is put into a longer one.
    pub(crate) fn said(&self, host: &mut dyn Host, val: &Val) -> Option<String> {
        match val {
            Val::Str(s) => Some(s.clone()),
            Val::Int(n) => Some(n.to_string()),
            Val::Obj(o) => {
                let mut names = ["toString", "ToString"].iter();
                let own = names.find_map(|n| self.prog.find_method(&o.ty, n, 0));
                match own.filter(|_| !self.shallow.get()) {
                    Some((m, at)) => {
                        let text = self.call_method(host, &m, val, &at, Vec::new(), &[]);
                        text.as_str().map(str::to_owned)
                    }
                    None => val.word(),
                }
            }
            _ => None,
        }
    }

    /// `routes.add(x)`, `byPath.put("/x", y)`: what `target` holds afterwards is
    /// kept, and the result of the call given.
    pub(super) fn grown(
        &self,
        host: &mut dyn Host,
        frame: &Frame,
        (target, on): (&Expr, &Val),
        call: (&str, &Args),
        line: u32,
    ) -> Option<Val> {
        let (name, args) = call;
        if self.shallow.get() || args.is_empty() {
            return None;
        }
        let last = &args.last()?.1;
        if let Some(mut list) = items(on) {
            match name {
                "add" | "Add" | "addLast" | "offer" | "push" | "Push" | "Enqueue" => {
                    list.push(last.clone());
                }
                "addAll" | "AddRange" => list.extend(items(last)?),
                _ => return None,
            }
            if list.len() > MOST {
                return None;
            }
            self.store(host, frame, target, Val::List(list), line);
            return Some(Val::Bool(true));
        }
        let mut map = match entries(on) {
            Some(map) => map,
            // `byPath.get(unknown).add(router)`: nobody knows where it ends up.
            None => {
                let adds = matches!(name, "add" | "Add" | "addAll" | "AddRange");
                if adds && matches!(on, Val::Unknown | Val::Typed(_)) {
                    host.lost(last);
                }
                return None;
            }
        };
        let making = MAKING.contains(&name);
        let putting = matches!(name, "put" | "set" | "Add" | "TryAdd" | "putIfAbsent");
        if args.len() != 2 || !(making || putting) || map.len() >= MOST {
            return None;
        }
        let Some(key) = self.said(host, &args[0].1) else {
            host.lost(last);
            // What is added to a list under an unknown key is lost as well.
            return making.then_some(Val::Unknown);
        };
        let known = map.iter().find(|(k, _)| *k == key).map(|(_, v)| v.clone());
        if let Some(known) = known.filter(|_| making || name == "putIfAbsent") {
            return Some(known);
        }
        let val = match making && last.is_fn() {
            true => self.invoke(host, last, vec![(None, args[0].1.clone())]),
            false => last.clone(),
        };
        put(&mut map, key, val.clone());
        self.store(host, frame, target, Val::Map(map), line);
        Some(if making { val } else { Val::Null })
    }

    /// Write to a part of a map, or to a field without an object. False when it is
    /// neither.
    pub(super) fn kept(
        &self,
        host: &mut dyn Host,
        frame: &Frame,
        target: &Expr,
        val: &Val,
        line: u32,
    ) -> bool {
        if self.shallow.get() {
            return false;
        }
        let (of, key) = match &*target.ex {
            Ex::Name(name) => {
                let mut around = frame.scope.class.clone();
                while let Some(class) = around {
                    if self.has_static(&class, name) {
                        let key = format!("{}::{name}", class.fq);
                        self.statics.borrow_mut().insert(key, val.clone());
                        return true;
                    }
                    let outer = class.outer.as_ref();
                    around = outer.and_then(|o| self.prog.class(o)).cloned();
                }
                let Some((unit, _)) = self.prog.top_value(name, &frame.scope) else {
                    return false;
                };
                let key = format!("{}#{name}", unit.file);
                self.statics.borrow_mut().insert(key, val.clone());
                return true;
            }
            Ex::Index(of, at) if at.len() == 1 => (of, &at[0]),
            // `byPath.computeIfAbsent(path, p -> new ArrayList<>()).add(x)`
            Ex::Call(c) if MAKING.contains(&c.name.as_str()) && !c.args.is_empty() => {
                let Some(of) = &c.recv else { return false };
                (of, &c.args[0].value)
            }
            _ => return false,
        };
        let on = self.eval(host, frame, of);
        let Some(mut map) = entries(&on) else {
            return false;
        };
        let key = self.eval(host, frame, key);
        let Some(key) = self.said(host, &key) else {
            return false;
        };
        put(&mut map, key, val.clone());
        self.store(host, frame, of, Val::Map(map), line);
        true
    }

    fn has_static(&self, class: &Rc<Class>, name: &str) -> bool {
        class
            .field(name)
            .is_some_and(|f| f.is("static") || (class.kind == Kind::Object && !f.is("const")))
    }

    /// The key of a field named with its class: `Registry.routes`.
    pub(super) fn keep_static(&self, on: &Val, name: &str, val: &Val) -> bool {
        let Val::Type(ty) = on else { return false };
        let Some(class) = self.prog.class(&ty.name).filter(|_| !self.shallow.get()) else {
            return false;
        };
        let ours = self.has_static(class, name);
        if ours {
            let key = format!("{}::{name}", class.fq);
            self.statics.borrow_mut().insert(key, val.clone());
        }
        ours
    }
}
