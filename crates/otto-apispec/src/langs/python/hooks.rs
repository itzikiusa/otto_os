//! Functions that a plugin library calls by their name.

use std::rc::Rc;

use super::interp::{Given, Py};
use crate::ast::Nd;
use crate::langs::script::value::{Func, Val};

/// The function behind the decorators of a library.
fn function_of(val: &Val) -> Option<Rc<Func>> {
    match val {
        Val::Func(func) => Some(Rc::clone(func)),
        Val::Sym(_) => val
            .as_call()
            .and_then(|(_, args, _)| function_of(args.first()?)),
        _ => None,
    }
}

impl Py {
    /// pluggy: manager.hook.load_routes(app=app) calls every function of that
    /// name which hookimpl = HookimplMarker("project") marks, and gives each one
    /// the arguments it names.
    pub fn plugin_hook(&self, callee: &Nd, given: &Given) -> Option<Val> {
        let object = callee.field("object").filter(|o| o.is("attribute"))?;
        if self.following() || object.field_text("attribute") != "hook" {
            return None;
        }
        let name = callee.field_text("attribute");
        let start = format!("def {name}(");
        let wanted: Vec<String> = self
            .project
            .sources
            .texts
            .iter()
            .filter(|(rel, text)| rel.ends_with(".py") && text.contains(&start))
            .map(|(rel, _)| rel.clone())
            .collect();
        let mut out = Vec::new();
        for rel in wanted {
            let Some(func) = self
                .load(&rel)
                .and_then(|m| function_of(&m.scope.get(&name)?))
            else {
                continue;
            };
            let marked = func.decorators.iter().any(|(mark, _)| {
                mark.origin()
                    .is_some_and(|(pkg, what)| pkg == "pluggy" && what == "HookimplMarker")
            });
            if !marked {
                continue;
            }
            let takes = self.params_of(&func.nd);
            let named = given
                .named
                .iter()
                .filter(|(n, _)| takes.iter().any(|p| p.name == *n));
            let own = Given {
                args: Vec::new(),
                named: named.cloned().collect(),
            };
            out.push(self.call_func(&func, own, None, Some(callee)));
        }
        (!out.is_empty()).then(|| Val::list(out))
    }
}
