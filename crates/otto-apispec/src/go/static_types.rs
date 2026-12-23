//! The type of an expression as far as declarations tell, without running
//! anything: enough to know whose method a call means.

use std::collections::HashMap;
use std::rc::Rc;

use super::types::{no_binds, Method, Ty};
use super::GoRepo;
use crate::ast::Nd;

/// How a name of a function came to its value.
#[derive(Clone)]
pub(super) enum Local {
    Typed(Nd),
    /// Value `index` of what an expression gives.
    Made(Nd, usize),
    /// Declared more than once, or in a way that is not followed.
    Unclear,
}

pub(super) type Locals = Rc<HashMap<String, Local>>;

/// Whose method a call means.
pub(super) enum Owner {
    /// A type of the repository: its package and name.
    Own(String, String),
    /// An interface of the repository, by its package.
    Interface(String),
    /// Something of a library.
    Foreign,
    Unknown,
}

/// Longest chain of names and calls that is followed.
const MAX_CHAIN: u8 = 8;

impl GoRepo {
    /// Whose method `name` is when it is called on this expression.
    pub(super) fn owner_of(&self, operand: &Nd, name: &str) -> Owner {
        let ty = self.static_type(operand, 0);
        let Some(owner) = ty.base().named() else {
            return Owner::Unknown;
        };
        if !self.is_own(&owner.pkg) {
            // Without a package it is a type parameter or a basic type.
            let library = !owner.pkg.is_empty();
            return if library {
                Owner::Foreign
            } else {
                Owner::Unknown
            };
        }
        match self.method(&ty, name) {
            Some(Method::Decl(decl, _)) => match &decl.recv {
                Some((_, ty)) => Owner::Own(decl.nd.f.pkg.clone(), ty.clone()),
                None => Owner::Unknown,
            },
            Some(Method::Sig(sig, _)) => Owner::Interface(sig.f.pkg.clone()),
            None => Owner::Unknown,
        }
    }

    fn static_type(&self, n: &Nd, depth: u8) -> Ty {
        if depth > MAX_CHAIN {
            return Ty::Unknown;
        }
        let inner = |name: &str| {
            let part = n.field(name);
            part.map_or(Ty::Unknown, |p| self.static_type(&p, depth + 1))
        };
        match n.kind() {
            "identifier" => self.type_of_name(n, depth),
            "parenthesized_expression" => {
                let first = n.kids().into_iter().next();
                first.map_or(Ty::Unknown, |k| self.static_type(&k, depth + 1))
            }
            "unary_expression" => match n.field_text("operator").as_str() {
                "&" | "*" => inner("operand"),
                _ => Ty::Unknown,
            },
            "composite_literal" | "type_assertion_expression" => {
                let ty = n.field("type");
                ty.map_or(Ty::Unknown, |t| self.ty(&t, &no_binds()))
            }
            "selector_expression" => {
                let name = n.field_text("field");
                match self.package_of(n) {
                    Some(pkg) if !self.is_own(&pkg) => super::types::named(&pkg, &name),
                    Some(pkg) => self.type_of_value(&pkg, &name, depth),
                    None => {
                        let ty = self.field_type(&inner("operand"), &name);
                        ty.unwrap_or(Ty::Unknown)
                    }
                }
            }
            "call_expression" => match n.field("function") {
                Some(f) => one(self.result_of_call(&f, depth), 0),
                None => Ty::Unknown,
            },
            _ => Ty::Unknown,
        }
    }

    fn result_of_call(&self, f: &Nd, depth: u8) -> Ty {
        let of = |pkg: &str, name: &str| {
            let known = self.pkg(pkg);
            let decl = known.as_ref().and_then(|p| p.funcs.get(name));
            decl.map_or(Ty::Unknown, |d| self.result_type(&d.nd, &no_binds()))
        };
        match f.kind() {
            "identifier" => of(&f.f.pkg, f.text()),
            "selector_expression" => {
                let name = f.field_text("field");
                match self.package_of(f) {
                    // Whatever a library makes is one of its own types.
                    Some(pkg) if !self.is_own(&pkg) => super::types::named(&pkg, &name),
                    Some(pkg) => of(&pkg, &name),
                    None => {
                        let Some(operand) = f.field("operand") else {
                            return Ty::Unknown;
                        };
                        let owner = self.static_type(&operand, depth + 1);
                        let library = owner
                            .base()
                            .named()
                            .is_some_and(|t| !t.pkg.is_empty() && !self.is_own(&t.pkg));
                        if library {
                            return owner;
                        }
                        match self.method(&owner, &name) {
                            Some(Method::Decl(decl, binds)) => self.result_type(&decl.nd, &binds),
                            Some(Method::Sig(sig, binds)) => self.result_type(&sig, &binds),
                            None => Ty::Unknown,
                        }
                    }
                }
            }
            _ => Ty::Unknown,
        }
    }

    /// The type of a package variable.
    fn type_of_value(&self, pkg: &str, name: &str, depth: u8) -> Ty {
        let Some(known) = self.pkg(pkg) else {
            return Ty::Unknown;
        };
        let Some(decl) = known.values.get(name) else {
            return Ty::Unknown;
        };
        match (&decl.ty, &decl.value) {
            (Some(ty), _) => self.ty(ty, &no_binds()),
            (None, Some(value)) if decl.names == 1 => self.static_type(value, depth + 1),
            _ => Ty::Unknown,
        }
    }

    fn type_of_name(&self, n: &Nd, depth: u8) -> Ty {
        let mut at = n.parent();
        while let Some(node) = at {
            let function = matches!(
                node.kind(),
                "func_literal" | "function_declaration" | "method_declaration"
            );
            if function {
                match self.locals_of(&node).get(n.text()) {
                    Some(Local::Typed(ty)) => return self.ty(ty, &no_binds()),
                    Some(Local::Made(value, index)) => {
                        // `x := x.next()` names another `x`.
                        let ty = match value.field("function") {
                            _ if depth + 1 > MAX_CHAIN => Ty::Unknown,
                            Some(f) => self.result_of_call(&f, depth + 1),
                            None => self.static_type(value, depth + 1),
                        };
                        return one(ty, *index);
                    }
                    Some(Local::Unclear) => return Ty::Unknown,
                    None => {}
                }
            }
            at = node.parent();
        }
        self.type_of_value(&n.f.pkg, n.text(), depth)
    }

    /// The text an expression stands for, as far as constants and variables with
    /// one value tell. `{}` is in the place of what is not known.
    pub(super) fn text_of(&self, n: &Nd, depth: u8) -> Option<String> {
        if depth > MAX_CHAIN {
            return None;
        }
        match n.kind() {
            "binary_expression" if n.field_text("operator") == "+" => {
                let part = |name: &str| self.text_of(&n.field(name)?, depth + 1);
                let (left, right) = (part("left"), part("right"));
                let known = left.is_some() || right.is_some();
                let or_open = |t: Option<String>| t.unwrap_or_else(|| "{}".to_owned());
                known.then(|| or_open(left) + &or_open(right))
            }
            "parenthesized_expression" => {
                let first = n.kids().into_iter().next()?;
                self.text_of(&first, depth + 1)
            }
            "identifier" => {
                let mut at = n.parent();
                while let Some(node) = at {
                    let function = matches!(
                        node.kind(),
                        "func_literal" | "function_declaration" | "method_declaration"
                    );
                    if function {
                        match self.locals_of(&node).get(n.text()) {
                            Some(Local::Made(value, 0)) => return self.text_of(value, depth + 1),
                            Some(_) => return None,
                            None => {}
                        }
                    }
                    at = node.parent();
                }
                self.text_of_value(&n.f.pkg, n.text(), depth)
            }
            "selector_expression" => {
                let pkg = self.package_of(n)?;
                let own = self.is_own(&pkg);
                own.then(|| self.text_of_value(&pkg, &n.field_text("field"), depth))?
            }
            kind if kind.ends_with("string_literal") => crate::ast::string_value(n),
            _ => None,
        }
    }

    fn text_of_value(&self, pkg: &str, name: &str, depth: u8) -> Option<String> {
        let known = self.pkg(pkg)?;
        let decl = known.values.get(name).filter(|d| d.names == 1)?;
        self.text_of(decl.value.as_ref()?, depth + 1)
    }

    /// Whether a function of a library makes a router: `app := kit.NewApp()`.
    pub(super) fn library_makes_router(&self, f: &Nd) -> bool {
        if !f.is("selector_expression") {
            return false;
        }
        let Some(pkg) = self.package_of(f) else {
            return false;
        };
        // What the frameworks make is looked for by its use.
        let library = pkg.split('/').next().is_some_and(|host| host.contains('.'));
        if !library || self.is_own(&pkg) || super::stdlib::is_framework(&pkg) {
            return false;
        }
        if !self.library_names_framework(&pkg) {
            return false;
        }
        let known = self.pkg(&pkg);
        let decl = known
            .as_ref()
            .and_then(|p| p.funcs.get(&f.field_text("field")));
        let made = decl.map(|d| self.result_type(&d.nd, &no_binds()));
        let made = made.map(|ty| match ty {
            Ty::Tuple(all) => all,
            ty => Rc::new(vec![ty]),
        });
        made.is_some_and(|all| {
            all.iter()
                .any(|ty| super::stdlib::router_type(ty).is_some())
        })
    }

    /// The names a function declares, those of functions inside it included.
    fn locals_of(&self, function: &Nd) -> Locals {
        if let Some(known) = self.locals.borrow().get(&function.id()) {
            return Rc::clone(known);
        }
        let mut found: HashMap<String, Local> = HashMap::new();
        let mut add = |name: &str, local: Local| {
            let again = found.contains_key(name);
            found.insert(name.to_owned(), if again { Local::Unclear } else { local });
        };
        let receiver = function.field("receiver").into_iter();
        for param in receiver.flat_map(|r| r.kids()) {
            if let (Some(name), Some(ty)) = (param.field("name"), param.field("type")) {
                add(name.text(), Local::Typed(ty));
            }
        }
        for (name, ty, spread) in Self::params(function) {
            match ty {
                Some(ty) if !spread => add(&name, Local::Typed(ty)),
                _ => add(&name, Local::Unclear),
            }
        }
        for made in function.all("short_var_declaration") {
            let side = |name: &str| made.field(name).map(|l| l.kids()).unwrap_or_default();
            let (left, right) = (side("left"), side("right"));
            for (i, name) in left.iter().enumerate() {
                if matches!(name.text(), "_" | "err" | "ok") {
                    continue;
                }
                let local = match right.as_slice() {
                    [only] => Local::Made(only.clone(), i),
                    many => match many.get(i) {
                        Some(value) => Local::Made(value.clone(), 0),
                        None => Local::Unclear,
                    },
                };
                add(name.text(), local);
            }
        }
        let constants = function.all("const_spec");
        for spec in function.all("var_spec").iter().chain(&constants) {
            let values = spec.field("value").map(|v| v.kids()).unwrap_or_default();
            let constant = spec.is("const_spec");
            for (i, name) in spec.fields("name").iter().enumerate() {
                let value = values.get(i).map(|v| Local::Made(v.clone(), 0));
                let local = match (spec.field("type"), value) {
                    // The text of a constant says more than its type.
                    (Some(_), Some(value)) if constant => value,
                    (Some(ty), _) => Local::Typed(ty),
                    (None, value) => value.unwrap_or(Local::Unclear),
                };
                add(name.text(), local);
            }
        }
        for clause in function.all("range_clause") {
            for name in clause.field("left").map(|l| l.kids()).unwrap_or_default() {
                add(name.text(), Local::Unclear);
            }
        }
        let found = Rc::new(found);
        let mut all = self.locals.borrow_mut();
        all.insert(function.id(), Rc::clone(&found));
        found
    }
}

fn one(ty: Ty, index: usize) -> Ty {
    match ty {
        Ty::Tuple(all) => all.get(index).cloned().unwrap_or(Ty::Unknown),
        ty => ty,
    }
}
