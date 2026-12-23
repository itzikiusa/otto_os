//! What F# does differently while code runs: functions take their arguments one
//! after the other, are joined with `>>`, and lists are handed to functions
//! instead of having methods.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use super::eval::{Args, CallIn, Closure, Code, Frame, Host, Obj, Sym, Val, Vm};
use super::ir::*;
use super::program::Scope;

fn plain(list: Vec<Val>) -> Args {
    list.into_iter().map(|v| (None, v)).collect()
}

/// A lambda whose body is one expression, with values it can name.
fn lambda(scope: &Scope, params: Vec<Param>, body: Expr, held: Vec<(String, Val)>) -> Val {
    let frame = Frame::new(scope.clone(), Vec::new());
    for (name, val) in held {
        frame.env.put(&name, val);
    }
    let line = body.line;
    Val::Fn(Rc::new(Closure {
        code: Code::Lambda(Rc::new(Lambda {
            params,
            body: vec![Stmt::Expr(Expr::new(line, Ex::Ret(Some(body))))],
            line,
            annos: Vec::new(),
        })),
        frame,
    }))
}

fn invoked(line: u32, target: &str, args: Vec<Expr>) -> Expr {
    let args = args
        .into_iter()
        .map(|value| Arg { name: None, value })
        .collect();
    Expr::new(
        line,
        Ex::Invoke(Expr::new(line, Ex::Name(target.to_owned())), args),
    )
}

/// `f >> g`
pub(super) fn composed(scope: &Scope, f: Val, g: Val, line: u32) -> Val {
    let given = Expr::new(line, Ex::Name("$0".to_owned()));
    let body = invoked(line, "$g", vec![invoked(line, "$f", vec![given])]);
    let param = Param {
        name: "$0".to_owned(),
        ..Param::default()
    };
    let held = vec![("$f".to_owned(), f), ("$g".to_owned(), g)];
    lambda(scope, vec![param], body, held)
}

/// A function that already has its first arguments.
fn partly(c: &Rc<Closure>, args: Args) -> Val {
    let line = c.line();
    let mut held = vec![("$f".to_owned(), Val::Fn(Rc::clone(c)))];
    let mut params = Vec::new();
    let mut names = Vec::new();
    let mut given = args.into_iter();
    for (i, param) in c.params().iter().enumerate() {
        let next = given.next();
        // What is still open keeps its name, which may name a path parameter.
        let name = if next.is_some() || param.name == "_" {
            format!("${i}")
        } else {
            param.name.clone()
        };
        names.push(Expr::new(line, Ex::Name(name.clone())));
        match next {
            Some((_, val)) => held.push((name, val)),
            None => params.push(Param {
                name,
                ..param.clone()
            }),
        }
    }
    lambda(&c.frame.scope, params, invoked(line, "$f", names), held)
}

impl Vm<'_> {
    /// Hand arguments to a function, which may want fewer or more of them.
    pub fn give(&self, host: &mut dyn Host, frame: &Frame, target: &Val, mut args: Args) -> Val {
        match target {
            Val::Fn(c) => {
                let count = c.params().len();
                if args.is_empty() && count > 0 {
                    args.push((None, Val::Null));
                }
                if count == 0 || args.len() == count {
                    return self.invoke(host, target, args);
                }
                if args.len() > count {
                    let rest = args.split_off(count);
                    let got = self.invoke(host, target, args);
                    return self.give(host, frame, &got, rest);
                }
                partly(c, args)
            }
            Val::Any(list) => Val::any(
                list.iter()
                    .map(|v| self.give(host, frame, v, args.clone()))
                    .collect(),
            ),
            Val::Host(..) => {
                let call = CallIn {
                    recv: Some(target),
                    name: "invoke",
                    types: &[],
                    args: &args,
                    line: 0,
                };
                host.call(self, frame, &call).unwrap_or(Val::Unknown)
            }
            Val::Sym(s) => {
                let all: Args = s.args.iter().cloned().chain(args).collect();
                let call = CallIn {
                    recv: s.recv.as_ref(),
                    name: &s.name,
                    types: &s.types,
                    args: &all,
                    line: s.line,
                };
                host.call(self, frame, &call)
                    .or_else(|| self.library(host, frame, &call))
                    .unwrap_or_else(|| {
                        Val::Sym(Rc::new(Sym {
                            name: s.name.clone(),
                            recv: s.recv.clone(),
                            args: all.clone(),
                            types: s.types.clone(),
                            is_call: true,
                            line: s.line,
                        }))
                    })
            }
            // A function of which only the type is known.
            Val::Typed(t) if t.name == "fn" => {
                t.args.last().cloned().map_or(Val::Unknown, Val::Typed)
            }
            _ => self.invoke(host, target, args),
        }
    }

    /// A call of a function of the program or of a value that holds one. They
    /// hide the functions of libraries with the same name.
    pub(super) fn own_call(
        &self,
        host: &mut dyn Host,
        frame: &Frame,
        c: &CallIn<'_>,
    ) -> Option<Val> {
        let target = match c.recv {
            None => match frame.env.get(c.name) {
                Some(Val::Unknown | Val::Null) => return Some(Val::Unknown),
                Some(v) => v,
                None => self.named(host, frame, c.name),
            },
            Some(on @ Val::Type(t)) => {
                let class = self.prog.class(&t.name)?;
                if !class.file.ends_with(".fs") {
                    return None;
                }
                self.member(host, on, c.name, c.line)
            }
            Some(_) => return None,
        };
        match &target {
            Val::Fn(f) => {
                let func = f
                    .func()
                    .filter(|m| !c.types.is_empty() && m.params.len() == c.args.len());
                if let (Some(func), Some(on @ Val::Type(at))) = (func, f.frame.this.last()) {
                    return Some(self.call_method(host, func, on, at, c.args.clone(), c.types));
                }
            }
            Val::Any(list) if list.iter().any(Val::is_fn) => {}
            Val::Host(..) => {}
            Val::Typed(t) if t.name == "fn" => {}
            // Another name for something of a library.
            Val::Sym(s) if s.is_call || s.recv.is_some() || s.name != c.name => {}
            _ => return None,
        }
        Some(self.give(host, frame, &target, c.args.clone()))
    }

    /// The record a literal with these fields makes.
    pub(super) fn record_of(&self, frame: &Frame, fields: &[(String, Val)]) -> Option<Val> {
        let fits = |c: &Rc<Class>| {
            let own: Vec<&Field> = c.fields.iter().filter(|f| !f.is("static")).collect();
            c.kind == Kind::Record
                && own.len() == fields.len()
                && fields.iter().all(|(n, _)| own.iter().any(|f| f.name == *n))
        };
        let own = &frame.scope.unit;
        let near = own.classes.iter().find(|c| fits(c));
        let class = near.or_else(|| {
            let others = self.prog.units.iter().filter(|u| u.is_fsharp());
            others.flat_map(|u| u.classes.iter()).find(|c| fits(c))
        })?;
        let mut ty = Type::plain(&class.fq);
        for generic in &class.generics {
            let from = class.fields.iter().find(|f| {
                f.ty.as_ref().is_some_and(|t| {
                    t.name == *generic || t.args.iter().any(|a| a.name == *generic)
                })
            });
            let val = from.and_then(|f| fields.iter().find(|(n, _)| *n == f.name));
            let known = val.and_then(|(_, v)| self.type_of(v)).unwrap_or_default();
            let direct = from.is_some_and(|f| f.ty.as_ref().is_some_and(|t| t.name == *generic));
            ty.args.push(if direct {
                known
            } else {
                known.args.first().cloned().unwrap_or_default()
            });
        }
        let fields: HashMap<String, Val> = fields.iter().cloned().collect();
        Some(Val::Obj(Rc::new(Obj {
            class: Rc::clone(class),
            ty,
            fields: RefCell::new(fields),
        })))
    }

    /// Functions of F#'s own library.
    pub(super) fn library(
        &self,
        host: &mut dyn Host,
        frame: &Frame,
        c: &CallIn<'_>,
    ) -> Option<Val> {
        let owner = match c.recv {
            None => "",
            Some(Val::Sym(s)) if !s.is_call && s.recv.is_none() => s.name.as_str(),
            Some(_) => return None,
        };
        let last = c.last();
        match owner {
            "" => free(c),
            "List" | "Seq" | "Array" => self.list_call(host, frame, c),
            "Option" | "ValueOption" | "Result" => match (c.name, c.args.len()) {
                ("map" | "bind", 2) => {
                    Some(self.give(host, frame, c.arg(0)?, plain(vec![last?.clone()])))
                }
                ("iter", 2) => {
                    self.give(host, frame, c.arg(0)?, plain(vec![last?.clone()]));
                    Some(Val::Null)
                }
                ("defaultValue", 2) => Some(match last? {
                    Val::Unknown | Val::Null => c.arg(0)?.clone(),
                    v => v.clone(),
                }),
                ("defaultWith" | "mapError", 2) => last.cloned(),
                ("get" | "ofObj" | "toObj" | "ofNullable", 1) => last.cloned(),
                _ => None,
            },
            "Async" | "Task" => match c.name {
                "AwaitTask" | "RunSynchronously" | "StartAsTask" | "FromResult" | "Ignore"
                | "singleton" => c.arg(0).cloned(),
                "map" | "bind" if c.args.len() == 2 => {
                    Some(self.give(host, frame, c.arg(0)?, plain(vec![last?.clone()])))
                }
                _ => None,
            },
            "String" if c.name == "concat" => {
                let Val::List(list) = c.arg(1)? else {
                    return Some(Val::Typed(Type::plain("String")));
                };
                let words: Option<Vec<&str>> = list.iter().map(Val::as_str).collect();
                Some(match (words, c.str(0)) {
                    (Some(words), Some(between)) => Val::Str(words.join(between)),
                    _ => Val::Typed(Type::plain("String")),
                })
            }
            _ => None,
        }
    }

    fn list_call(&self, host: &mut dyn Host, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
        let last = c.last()?;
        match (c.name, c.args.len()) {
            ("map" | "collect" | "choose" | "mapi" | "iter", 2) => {
                let known = matches!(last, Val::List(_));
                let mut out = Vec::new();
                for (i, item) in self.loop_items(host, last, None).into_iter().enumerate() {
                    let mut args = vec![item];
                    if c.name == "mapi" {
                        args.insert(0, i64::try_from(i).map_or(Val::Unknown, Val::Int));
                    }
                    let got = self.give(host, frame, c.arg(0)?, plain(args));
                    match got {
                        Val::List(list) if c.name == "collect" => out.extend(list),
                        Val::Null if c.name == "choose" => {}
                        other => out.push(other),
                    }
                }
                Some(match c.name {
                    "iter" => Val::Null,
                    _ if known => Val::List(out),
                    // What each item becomes, for a list of unknown length.
                    _ => out
                        .first()
                        .and_then(|v| self.type_of(v))
                        .map_or(Val::Unknown, |t| Val::Typed(Type::array(t))),
                })
            }
            ("append", 2) => match (c.arg(0)?, last) {
                (Val::List(a), Val::List(b)) => Some(Val::List([a.clone(), b.clone()].concat())),
                _ => None,
            },
            ("concat", 1) => match last {
                Val::List(lists) => Some(Val::List(lists.iter().flat_map(Val::items).collect())),
                _ => None,
            },
            (
                "ofList" | "toList" | "ofSeq" | "toSeq" | "ofArray" | "toArray" | "rev"
                | "distinct" | "sort" | "cache",
                1,
            )
            | (
                "filter" | "sortBy" | "sortByDescending" | "truncate" | "take" | "skip"
                | "distinctBy",
                2,
            ) => Some(last.clone()),
            ("singleton", 1) => Some(Val::List(vec![last.clone()])),
            ("head" | "tryHead" | "last" | "tryLast", 1) | ("find" | "tryFind" | "item", 2) => {
                self.loop_items(host, last, None).into_iter().next()
            }
            _ => None,
        }
    }
}

fn free(c: &CallIn<'_>) -> Option<Val> {
    let pair = |i: usize| match c.arg(0) {
        Some(Val::List(list)) => list.get(i).cloned(),
        _ => None,
    };
    Some(match c.name {
        "sprintf" => {
            let known = c.str(0).and_then(|format| formatted(format, &c.args[1..]));
            known.map_or_else(|| Val::Typed(Type::plain("String")), Val::Str)
        }
        "string" => match c.arg(0)? {
            v @ Val::Str(_) => v.clone(),
            Val::Int(n) => Val::Str(n.to_string()),
            _ => Val::Typed(Type::plain("String")),
        },
        "fst" => pair(0)?,
        "snd" => pair(1)?,
        "not" => Val::Typed(Type::plain("bool")),
        "printfn" | "printf" | "eprintfn" => Val::Null,
        _ => return None,
    })
}

/// `sprintf "/%s/%i"` with its values, when all are known.
fn formatted(format: &str, args: &[(Option<String>, Val)]) -> Option<String> {
    let mut out = String::new();
    let mut chars = format.chars();
    let mut args = args.iter();
    while let Some(c) = chars.next() {
        if c != '%' {
            out.push(c);
            continue;
        }
        // Flags and a width stand before the kind.
        let kind = chars.find(|c| !c.is_ascii_digit() && !"+-. ".contains(*c))?;
        if kind == '%' {
            out.push('%');
            continue;
        }
        match &args.next()?.1 {
            Val::Str(s) => out.push_str(s),
            Val::Int(n) => out.push_str(&n.to_string()),
            _ => return None,
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_need_every_value() {
        let args = plain(vec![Val::str("a"), Val::Int(3)]);
        assert_eq!(formatted("/%s/%i%%", &args).as_deref(), Some("/a/3%"));
        assert_eq!(formatted("/%s", &plain(vec![Val::Unknown])), None);
    }
}
