//! Koin: objects made in `module { single { .. } }` and asked for with `get()`.

use crate::langs::oo::eval::{CallIn, Frame, Val, Vm};
use crate::langs::oo::ir::Type;
use crate::langs::oo::routes::{Dialect, Kept, Web};

const SINGLE: &str = "koin.single";

pub(crate) struct Koin;

impl Dialect for Koin {
    fn packages(&self) -> &[&str] {
        &["org.koin"]
    }

    fn triggers(&self) -> &[&str] {
        &["module"]
    }

    fn call(&self, w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
        if w.now().is_some() || !frame.scope.unit.imports_from("org.koin") {
            return None;
        }
        let ty = c.types.first();
        match (c.name, c.recv) {
            ("module", None) => {
                vm.invoke(w, c.last().filter(|v| v.is_fn())?, Vec::new());
                Some(Val::Unknown)
            }
            // An object that code of the project makes may add the routes.
            ("single" | "factory" | "scoped", None) => {
                let made = vm.invoke(w, c.last().filter(|v| v.is_fn())?, Vec::new());
                let ty = ty.cloned().or_else(|| vm.type_of(&made))?;
                w.keep(Kept {
                    text: Some(ty.name),
                    vals: vec![Val::Host(SINGLE, 0), made],
                    ..Kept::default()
                });
                Some(Val::Unknown)
            }
            // get<Boats>(), by inject<Boats>(), koin.get<Boats>()
            ("get" | "inject" | "injectLazy", recv) if c.args.iter().all(|(_, v)| v.is_fn()) => {
                if recv.is_some_and(|v| matches!(v, Val::Host(..) | Val::Obj(_))) {
                    return None;
                }
                let ty = ty?;
                known(w, ty).or_else(|| Some(vm.instance(w, ty)))
            }
            _ => None,
        }
    }
}

/// What a module made for a type.
fn known(w: &Web<'_>, ty: &Type) -> Option<Val> {
    let kept = w.kept.iter().rev().find(|k| {
        matches!(k.vals.first(), Some(Val::Host(SINGLE, _))) && k.text.as_deref() == Some(&*ty.name)
    })?;
    kept.vals.get(1).cloned()
}
