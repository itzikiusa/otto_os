//! Paths that middleware answers by itself, without a route anywhere:
//! if (path === '/health') return new Response('ok').

use super::interp::Js;
use super::ops::{kind_of, Direct};
use super::paths::Form;
use crate::langs::script::value::{Http, Val};
use crate::model::Op;

/// Middleware of an application, and what it belongs to.
pub(super) struct Gate {
    pub framework: &'static str,
    pub label: &'static str,
    /// The function, or one with the arguments it is called with.
    pub hook: Val,
    /// What runs before it.
    pub before: Vec<Val>,
    /// What stands before the paths it is asked with.
    pub base: String,
}

/// A path the middleware asks for.
struct Asked {
    /// None when it is only known at run time.
    path: Option<String>,
    code: String,
    file: String,
    line: u32,
}

const KEY: &str = "local:%probe";

impl Js {
    /// A path is compared with something; remember it while looking for them.
    pub fn path_asked(&self, other: &Val, code: &str, file: &str, line: u32) {
        if !self.shared.borrow().contains_key(KEY) {
            return;
        }
        let texts: Vec<Val> = match other {
            Val::OneOf(all) => all.to_vec(),
            Val::Nothing | Val::Null | Val::Bool(_) => return,
            one => vec![one.clone()],
        };
        for text in texts {
            let entry = Val::map(vec![
                (
                    "path".to_owned(),
                    text.as_str().map_or(Val::Nothing, Val::str),
                ),
                ("code".to_owned(), Val::str(code)),
                ("file".to_owned(), Val::str(file)),
                ("line".to_owned(), Val::Num(f64::from(line))),
            ]);
            let shared = self.shared.borrow();
            if let Some(Val::List(list)) = shared.get(KEY) {
                list.borrow_mut().push(entry);
            }
        }
    }

    /// Run middleware for one path and method. True when it answers.
    fn answers(
        &self,
        gate: &Gate,
        path: Option<&str>,
        method: Option<&str>,
    ) -> (bool, Vec<String>) {
        let kind = kind_of(gate.framework);
        self.fresh(path.unwrap_or("/"));
        *self.method.borrow_mut() = method.map(str::to_owned);
        let forms: Vec<Form> = path.into_iter().map(form).collect();
        self.set_place(&forms, kind.family);
        if path.is_none() {
            self.shared
                .borrow_mut()
                .insert(KEY.to_owned(), Val::list(Vec::new()));
        }
        let (hook, args) = match gate.hook.entry("%hook") {
            Some(hook) => {
                let args = gate.hook.entry("%args").map(|a| a.items());
                (hook, args.unwrap_or_default())
            }
            None => (gate.hook.clone(), self.exchange(kind.family)),
        };
        let mut done = Val::Nothing;
        let record = self.recorded(|| done = self.call_val(&hook, args, None));
        let went_on = self.shared.borrow().contains_key("local:%went_on");
        let given = match &done {
            Val::OneOf(all) => all.to_vec(),
            other => vec![other.clone()],
        };
        let plain = kind.family == "nitro";
        // Middleware that sends a visitor to another page does not answer for it.
        let good = |status: Option<i64>| status.is_none_or(|s| s < 300);
        let returned = given.iter().all(|v| {
            let status = v.entry("status").and_then(|s| s.as_int());
            v.entry("%reply").is_some() && good(status)
                || plain && matches!(v, Val::Str(_) | Val::Map(_) | Val::List(_))
        });
        let sent = record.replies.iter().any(|r| good(r.status));
        (
            !went_on && (kind.returns && returned || sent),
            record.methods,
        )
    }

    /// The paths this middleware asks for.
    fn asked(&self, gate: &Gate) -> Vec<Asked> {
        self.answers(gate, None, None);
        let list = self.shared.borrow_mut().remove(KEY);
        let mut out: Vec<Asked> = Vec::new();
        for one in list.map(|l| l.items()).unwrap_or_default() {
            let text = |key: &str| one.entry(key).and_then(|v| v.as_str());
            let line = one.entry("line").and_then(|l| l.as_int()).unwrap_or(1);
            let path = text("path");
            if path.as_ref().is_some_and(|p| !p.starts_with('/')) {
                continue;
            }
            if out.iter().any(|o| o.path == path && o.line as i64 == line) {
                continue;
            }
            out.push(Asked {
                path,
                code: text("code").unwrap_or_default(),
                file: text("file").unwrap_or_default(),
                line: line as u32,
            });
        }
        out
    }

    /// Operations of middleware that answers for some paths, except for those
    /// that are known already.
    pub fn answered(&self, gate: &Gate, known: &[Op]) -> Vec<Op> {
        if gate.label != "generic" {
            return self.answered_paths(gate, known);
        }
        let plain = super::place::PLAIN.to_owned();
        self.shared.borrow_mut().insert(plain, Val::Bool(true));
        let out = self.answered_paths(gate, known);
        self.shared.borrow_mut().remove(super::place::PLAIN);
        out
    }

    fn answered_paths(&self, gate: &Gate, known: &[Op]) -> Vec<Op> {
        let mut out: Vec<Op> = Vec::new();
        for asked in self.asked(gate) {
            let Some(path) = &asked.path else {
                if self.answers(gate, Some(super::place::FOREIGN), None).0 {
                    self.look_at(
                        &asked.file,
                        asked.line,
                        &asked.code,
                        "The path is only known at run time.",
                    );
                }
                continue;
            };
            let full = format!("{}{path}", gate.base);
            let there = |op: &Op| op.path == full;
            if known.iter().any(there) || out.iter().any(there) {
                continue;
            }
            let (_, methods) = self.answers(gate, Some(path), None);
            let mut methods: Vec<String> = methods
                .into_iter()
                .filter(|m| super::routers::verb(m).is_some())
                .collect();
            if self.answers(gate, Some(path), Some("PROBE")).0 {
                methods = vec!["ANY".to_owned()];
            }
            let mut seen: Vec<String> = Vec::new();
            for method in methods {
                if seen.contains(&method) || !self.answers(gate, Some(path), Some(&method)).0 {
                    continue;
                }
                seen.push(method.clone());
                let mut more = self.direct(Direct {
                    framework: gate.framework,
                    label: gate.label,
                    method: &method,
                    file: asked.file.clone(),
                    line: asked.line,
                    forms: &[form(path)],
                    handler: gate.hook.clone(),
                    before: gate.before.clone(),
                    options: None,
                    notes: Vec::new(),
                });
                for op in &mut more {
                    op.path = format!("{}{}", gate.base, op.path);
                }
                out.extend(more);
            }
        }
        out
    }

    /// Operations of a function that answers everything below a path by itself.
    pub fn answered_below(
        &self,
        label: &'static str,
        hook: &Val,
        before: &[Val],
        base: &str,
    ) -> Vec<Op> {
        let gate = Gate {
            framework: "next",
            label,
            hook: hook.clone(),
            before: before.to_vec(),
            base: String::new(),
        };
        let mut out = self.answered(&gate, &[]);
        for op in &mut out {
            let own = op.path.trim_start_matches('/');
            op.path = match (base.trim_end_matches('/'), own) {
                ("", _) => format!("/{own}"),
                (base, "") => base.to_owned(),
                (base, _) => format!("{base}/{own}"),
            };
        }
        out
    }

    /// The functions a list such as sequence(a, b) stands for.
    pub fn gates(&self, framework: &'static str, label: &'static str, hook: &Val) -> Vec<Gate> {
        let (inner, args) = match hook.entry("%hook") {
            Some(inner) => (inner, hook.entry("%args")),
            None => (hook.clone(), None),
        };
        let inner = match &inner {
            Val::Module(id) => self.export_of(*id, "default").unwrap_or(inner.clone()),
            other => other.clone(),
        };
        let functions: Vec<Val> = match &inner {
            Val::Func(_) => vec![inner.clone()],
            Val::Sym(_) => inner
                .as_call()
                .map(|(_, args, _)| super::routers::flat(args))
                .unwrap_or_default()
                .into_iter()
                .map(|one| one.entry("handler").unwrap_or(one))
                .filter(|one| matches!(one, Val::Func(_)))
                .collect(),
            _ => Vec::new(),
        };
        functions
            .into_iter()
            .map(|one| Gate {
                framework,
                label,
                hook: match &args {
                    Some(args) => super::files::hook_of(one, args.items()),
                    None => one,
                },
                before: Vec::new(),
                base: String::new(),
            })
            .collect()
    }

    /// Middleware goes on to what comes after it.
    pub fn goes_on(&self) {
        if self.unsure.get() == 0 {
            self.shared
                .borrow_mut()
                .insert("local:%went_on".to_owned(), Val::Bool(true));
        }
    }

    /// Whether a value is the path of the request.
    pub(super) fn is_path(val: &Val) -> bool {
        matches!(val.as_http(), Some(Http::Path))
    }
}

fn form(path: &str) -> Form {
    Form {
        path: path.to_owned(),
        types: Vec::new(),
        patterns: Vec::new(),
    }
}
