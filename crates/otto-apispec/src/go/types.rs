//! Go types: resolving a type expression, its fields and its methods.

use std::collections::HashMap;
use std::rc::Rc;

use super::{FnDecl, GoRepo};
use crate::ast::Nd;

/// Type parameters and function-local types in scope, by name.
pub(crate) type Binds = Rc<Vec<(String, Ty)>>;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct NamedTy {
    /// Import path, or the bare qualifier when the file does not import it.
    pub pkg: String,
    pub name: String,
    pub args: Vec<Ty>,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Ty {
    Unknown,
    /// `any` and `interface{}`.
    Any,
    Basic(&'static str),
    Named(Rc<NamedTy>),
    Ptr(Rc<Ty>),
    Slice(Rc<Ty>),
    Map(Rc<Ty>, Rc<Ty>),
    Struct(Nd, Binds),
    Iface(Nd, Binds),
    Func(Nd, Binds),
    Tuple(Rc<Vec<Ty>>),
    /// Channels and other types that never reach JSON.
    Other,
}

/// What a method name on a type stands for.
#[derive(Clone)]
pub(crate) enum Method {
    Decl(Rc<FnDecl>, Binds),
    /// Only the signature is known: a method of an interface.
    Sig(Nd, Binds),
}

const BASICS: &[&str] = &[
    "bool",
    "string",
    "int",
    "int8",
    "int16",
    "int32",
    "int64",
    "uint",
    "uint8",
    "uint16",
    "uint32",
    "uint64",
    "uintptr",
    "byte",
    "rune",
    "float32",
    "float64",
    "complex64",
    "complex128",
    "error",
];

pub(crate) fn no_binds() -> Binds {
    Rc::new(Vec::new())
}

pub(crate) fn basic(name: &str) -> Option<Ty> {
    BASICS.iter().find(|b| **b == name).map(|b| Ty::Basic(b))
}

pub(crate) fn named(pkg: &str, name: &str) -> Ty {
    Ty::Named(Rc::new(NamedTy {
        pkg: pkg.to_owned(),
        name: name.to_owned(),
        args: Vec::new(),
    }))
}

impl Ty {
    pub fn is_int(&self) -> bool {
        matches!(self, Ty::Basic(b) if b.starts_with("int") || b.starts_with("uint") || *b == "byte" || *b == "rune")
    }

    pub fn is_string(&self) -> bool {
        matches!(self, Ty::Basic("string"))
    }

    pub fn is_error(&self) -> bool {
        matches!(self, Ty::Basic("error"))
    }

    /// Without pointers.
    pub fn base(&self) -> &Ty {
        let mut ty = self;
        while let Ty::Ptr(inner) = ty {
            ty = inner;
        }
        ty
    }

    pub fn named(&self) -> Option<&NamedTy> {
        match self.base() {
            Ty::Named(n) => Some(n),
            _ => None,
        }
    }

    /// Whether this is `pkg.name`, with `pkg` tested by the caller.
    pub fn is_named(&self, pkg: impl Fn(&str) -> bool, names: &[&str]) -> bool {
        self.named()
            .is_some_and(|n| names.contains(&n.name.as_str()) && pkg(&n.pkg))
    }

    pub fn is_unknown(&self) -> bool {
        matches!(self, Ty::Unknown)
    }

    pub fn elem(&self) -> Ty {
        match self.base() {
            Ty::Slice(inner) => (**inner).clone(),
            Ty::Map(_, value) => (**value).clone(),
            _ => Ty::Unknown,
        }
    }
}

/// One field of a struct as JSON sees it, embedded structs flattened.
#[derive(Clone)]
pub(crate) struct Field {
    pub go_name: String,
    pub ty: Ty,
    pub tag: String,
    pub node: Nd,
}

impl GoRepo {
    /// Resolve a type expression in the context of its file.
    pub fn ty(&self, n: &Nd, binds: &Binds) -> Ty {
        self.ty_at(n, binds, 0)
    }

    fn ty_at(&self, n: &Nd, binds: &Binds, depth: u8) -> Ty {
        if depth > 40 {
            return Ty::Unknown;
        }
        let first = |n: &Nd| {
            n.kids()
                .first()
                .map_or(Ty::Unknown, |k| self.ty_at(k, binds, depth + 1))
        };
        let of = |name: &str| {
            n.field(name)
                .map_or(Ty::Unknown, |k| self.ty_at(&k, binds, depth + 1))
        };
        match n.kind() {
            "type_identifier" | "identifier" => self.ident_type(n, n.text(), binds),
            "qualified_type" => {
                let qualifier = n.field_text("package");
                let pkg = self.qualifier(&n.f, &qualifier).unwrap_or(qualifier);
                named(&pkg, &n.field_text("name"))
            }
            "selector_expression" => {
                let qualifier = n.field_text("operand");
                match self.qualifier(&n.f, &qualifier) {
                    Some(pkg) => named(&pkg, &n.field_text("field")),
                    None => Ty::Unknown,
                }
            }
            "generic_type" => {
                let args: Vec<Ty> = n
                    .field("type_arguments")
                    .map(|a| {
                        a.kids()
                            .iter()
                            .map(|k| self.ty_at(k, binds, depth + 1))
                            .collect()
                    })
                    .unwrap_or_default();
                match of("type") {
                    Ty::Named(base) => Ty::Named(Rc::new(NamedTy {
                        pkg: base.pkg.clone(),
                        name: base.name.clone(),
                        args,
                    })),
                    other => other,
                }
            }
            "type_elem" | "parenthesized_type" | "type_constraint" => first(n),
            "pointer_type" => Ty::Ptr(Rc::new(first(n))),
            "slice_type" | "array_type" | "implicit_length_array_type" => {
                Ty::Slice(Rc::new(of("element")))
            }
            "map_type" => Ty::Map(Rc::new(of("key")), Rc::new(of("value"))),
            "struct_type" => Ty::Struct(n.clone(), Rc::clone(binds)),
            "interface_type" => {
                if n.kids().is_empty() {
                    Ty::Any
                } else {
                    Ty::Iface(n.clone(), Rc::clone(binds))
                }
            }
            "function_type" => Ty::Func(n.clone(), Rc::clone(binds)),
            _ => Ty::Other,
        }
    }

    fn ident_type(&self, n: &Nd, name: &str, binds: &Binds) -> Ty {
        if let Some((_, ty)) = binds.iter().rev().find(|(b, _)| b == name) {
            return ty.clone();
        }
        if self
            .pkg(&n.f.pkg)
            .is_some_and(|p| p.types.contains_key(name))
        {
            return named(&n.f.pkg, name);
        }
        if let Some(ty) = basic(name) {
            return ty;
        }
        if name == "any" || name == "comparable" {
            return Ty::Any;
        }
        Ty::Unknown
    }

    /// The declaration of a named type and the bindings of its parameters.
    pub fn type_decl(&self, n: &NamedTy) -> Option<(Nd, Binds)> {
        let spec = self.pkg(&n.pkg)?.types.get(&n.name)?.clone();
        let mut binds = Vec::new();
        if let Some(params) = spec.field("type_parameters") {
            let names = type_param_names(&params);
            for (i, name) in names.into_iter().enumerate() {
                binds.push((name, n.args.get(i).cloned().unwrap_or(Ty::Unknown)));
            }
        }
        Some((spec, Rc::new(binds)))
    }

    /// Follow names until the structure of a type shows. Pointers are kept.
    pub fn underlying(&self, ty: &Ty) -> Ty {
        let Ty::Named(n) = ty else {
            return ty.clone();
        };
        if !n.args.is_empty() {
            return self.shape_of(ty);
        }
        let known = |all: &HashMap<String, Ty>| all.get(&n.name).cloned();
        if let Some(shape) = self.shapes.borrow().get(&n.pkg).and_then(known) {
            return shape;
        }
        let shape = self.shape_of(ty);
        let mut shapes = self.shapes.borrow_mut();
        let of_pkg = shapes.entry(n.pkg.clone()).or_default();
        of_pkg.insert(n.name.clone(), shape.clone());
        shape
    }

    fn shape_of(&self, ty: &Ty) -> Ty {
        let mut at = ty.clone();
        for _ in 0..20 {
            let Ty::Named(n) = &at else {
                return at;
            };
            if super::stdlib::is_short_map(&n.pkg, &n.name) {
                return Ty::Map(Rc::new(Ty::Basic("string")), Rc::new(Ty::Any));
            }
            let Some((spec, binds)) = self.type_decl(n) else {
                return at;
            };
            let Some(body) = spec.field("type") else {
                return Ty::Unknown;
            };
            at = self.ty(&body, &binds);
        }
        Ty::Unknown
    }

    /// Whether a field can hold nil: pointers, lists and maps, not arrays.
    pub fn may_be_nil(&self, field: &Field) -> bool {
        let array = |n: Option<Nd>| n.is_some_and(|n| n.kind().contains("array_type"));
        match self.underlying(&field.ty) {
            Ty::Ptr(_) | Ty::Map(..) => true,
            Ty::Slice(_) => match &field.ty {
                Ty::Named(n) => !array(self.type_decl(n).and_then(|(d, _)| d.field("type"))),
                _ => !array(field.node.field("type")),
            },
            _ => false,
        }
    }

    /// Direct fields of a struct type.
    pub fn struct_fields(&self, body: &Nd, binds: &Binds) -> Rc<Vec<(Field, bool)>> {
        // The fields of a generic type depend on its arguments.
        if !binds.is_empty() {
            return Rc::new(self.fields_of(body, binds));
        }
        if let Some(known) = self.fields.borrow().get(&body.id()) {
            return Rc::clone(known);
        }
        let fields = Rc::new(self.fields_of(body, binds));
        self.fields
            .borrow_mut()
            .insert(body.id(), Rc::clone(&fields));
        fields
    }

    fn fields_of(&self, body: &Nd, binds: &Binds) -> Vec<(Field, bool)> {
        let mut out = Vec::new();
        let Some(list) = body.kid("field_declaration_list") else {
            return out;
        };
        for decl in list.kids() {
            if !decl.is("field_declaration") {
                continue;
            }
            let Some(type_node) = decl.field("type") else {
                continue;
            };
            let mut ty = self.ty(&type_node, binds);
            let tag = decl
                .field("tag")
                .and_then(|t| crate::ast::string_value(&t))
                .unwrap_or_default();
            let names = decl.fields("name");
            if names.is_empty() {
                // `*T` embeds a pointer; the star is a token of the field.
                if decl.has_token("*") {
                    ty = Ty::Ptr(Rc::new(ty));
                }
                let go_name = match ty.base() {
                    Ty::Named(n) => n.name.clone(),
                    Ty::Basic(b) => (*b).to_owned(),
                    _ => type_node.text().to_owned(),
                };
                out.push((
                    Field {
                        go_name,
                        ty,
                        tag,
                        node: decl,
                    },
                    true,
                ));
            } else {
                for name in names {
                    out.push((
                        Field {
                            go_name: name.text().to_owned(),
                            ty: ty.clone(),
                            tag: tag.clone(),
                            node: decl.clone(),
                        },
                        false,
                    ));
                }
            }
        }
        out
    }

    /// Type of a field or promoted field.
    pub fn field_type(&self, ty: &Ty, name: &str) -> Option<Ty> {
        self.field_type_at(ty, name, 0)
    }

    fn field_type_at(&self, ty: &Ty, name: &str, depth: u8) -> Option<Ty> {
        if depth > 8 {
            return None;
        }
        let Ty::Struct(body, binds) = self.underlying(ty.base()) else {
            return None;
        };
        let fields = self.struct_fields(&body, &binds);
        if let Some((field, _)) = fields.iter().find(|(f, _)| f.go_name == name) {
            return Some(field.ty.clone());
        }
        fields
            .iter()
            .filter(|(_, embedded)| *embedded)
            .find_map(|(f, _)| self.field_type_at(&f.ty, name, depth + 1))
    }

    /// The method `name` of a type, looking through embedded fields.
    pub fn method(&self, ty: &Ty, name: &str) -> Option<Method> {
        self.method_at(ty, name, 0)
    }

    fn method_at(&self, ty: &Ty, name: &str, depth: u8) -> Option<Method> {
        if depth > 8 {
            return None;
        }
        let base = ty.base();
        if let Ty::Named(n) = base {
            let pkg = self.pkg(&n.pkg)?;
            if let Some(decl) = pkg.methods.get(&n.name).and_then(|m| m.get(name)) {
                let binds = self.receiver_binds(decl, &n.args);
                return Some(Method::Decl(Rc::clone(decl), binds));
            }
        }
        match self.underlying(base) {
            Ty::Iface(body, binds) => {
                for item in body.kids() {
                    if item.is("method_elem") && item.field_text("name") == name {
                        return Some(Method::Sig(item, binds));
                    }
                }
                body.kids()
                    .iter()
                    .filter(|item| item.is("type_elem"))
                    .find_map(|item| self.method_at(&self.ty(item, &binds), name, depth + 1))
            }
            Ty::Struct(body, binds) => self
                .struct_fields(&body, &binds)
                .iter()
                .filter(|(_, embedded)| *embedded)
                .find_map(|(f, _)| self.method_at(&f.ty, name, depth + 1)),
            // `type A B` where B is an interface alias of another package.
            Ty::Named(n) if Ty::Named(Rc::clone(&n)) != *base => {
                self.method_at(&Ty::Named(n), name, depth + 1)
            }
            _ => None,
        }
    }

    /// A generic receiver `(p *Page[T])` names its own parameters.
    fn receiver_binds(&self, decl: &FnDecl, args: &[Ty]) -> Binds {
        if args.is_empty() {
            return no_binds();
        }
        let names: Vec<String> = decl
            .nd
            .field("receiver")
            .and_then(|r| r.all("type_arguments").into_iter().next())
            .map(|a| a.kids().iter().map(|k| k.text().to_owned()).collect())
            .unwrap_or_default();
        Rc::new(names.into_iter().zip(args.iter().cloned()).collect())
    }

    /// The function, its type arguments and nothing else of a call with several
    /// type arguments and one argument. The parser takes it for a conversion.
    pub fn generic_callee(&self, n: &Nd) -> Option<(String, String, Vec<Nd>)> {
        let ty = n.field("type").filter(|t| t.is("generic_type"))?;
        let callee = ty.field("type")?;
        let (pkg, name) = if callee.is("qualified_type") {
            let pkg = self.qualifier(&n.f, &callee.field_text("package"))?;
            (pkg, callee.field_text("name"))
        } else {
            (n.f.pkg.clone(), callee.text().to_owned())
        };
        if !self.pkg(&pkg)?.funcs.contains_key(&name) {
            return None;
        }
        Some((pkg, name, ty.field("type_arguments")?.kids()))
    }

    /// The only non-test type of the repository that implements a method of an
    /// interface, so that a call through the interface can be followed.
    pub fn implementation(&self, sig: &Nd) -> Option<Rc<FnDecl>> {
        let mut found = self.implementations(sig);
        if found.len() == 1 {
            found.pop()
        } else {
            None
        }
    }

    /// Methods of this repository's types that can be behind an interface's
    /// method. Stand-ins for tests do not count.
    pub fn implementations(&self, sig: &Nd) -> Vec<Rc<FnDecl>> {
        let name = sig.field_text("name");
        let Some(iface) = sig.parent().filter(|p| p.is("interface_type")) else {
            return Vec::new();
        };
        let wanted: Vec<String> = iface
            .kids()
            .iter()
            .filter(|k| k.is("method_elem"))
            .map(|k| k.field_text("name"))
            .collect();
        let mut found: Vec<Rc<FnDecl>> = Vec::new();
        for decl in self.methods_named(&name) {
            let Some((_, ty)) = &decl.recv else { continue };
            let Some(pkg) = self.pkg(&decl.nd.f.pkg) else {
                continue;
            };
            let has_all = pkg
                .methods
                .get(ty)
                .is_some_and(|m| wanted.iter().all(|w| m.contains_key(w)));
            if has_all {
                found.push(decl);
            }
        }
        found
    }

    /// Result type of a signature: `Unknown` when it returns nothing.
    pub fn result_type(&self, sig: &Nd, binds: &Binds) -> Ty {
        let Some(result) = sig.field("result") else {
            return Ty::Unknown;
        };
        if !result.is("parameter_list") {
            return self.ty(&result, binds);
        }
        let mut types = Vec::new();
        for param in result.kids() {
            let ty = param
                .field("type")
                .map_or(Ty::Unknown, |t| self.ty(&t, binds));
            for _ in 0..param.fields("name").len().max(1) {
                types.push(ty.clone());
            }
        }
        if types.len() == 1 {
            types.remove(0)
        } else {
            Ty::Tuple(Rc::new(types))
        }
    }

    /// Parameters of a signature: name, type node, variadic.
    pub fn params(sig: &Nd) -> Vec<(String, Option<Nd>, bool)> {
        let mut out = Vec::new();
        let Some(list) = sig.field("parameters") else {
            return out;
        };
        for param in list.kids() {
            let variadic = param.is("variadic_parameter_declaration");
            if !variadic && !param.is("parameter_declaration") {
                continue;
            }
            let ty = param.field("type");
            let names: Vec<Nd> = param
                .fields("name")
                .into_iter()
                .filter(|n| n.is("identifier"))
                .collect();
            if names.is_empty() {
                out.push((String::new(), ty, variadic));
            } else {
                for name in names {
                    out.push((name.text().to_owned(), ty.clone(), variadic));
                }
            }
        }
        out
    }

    /// Work out type parameters from the types of the arguments.
    pub fn infer(&self, decl: &Nd, args: &[Ty], explicit: &[Ty]) -> Binds {
        let Some(params) = decl.field("type_parameters") else {
            return no_binds();
        };
        let names = type_param_names(&params);
        let mut found: Vec<(String, Ty)> = names
            .iter()
            .enumerate()
            .map(|(i, n)| (n.clone(), explicit.get(i).cloned().unwrap_or(Ty::Unknown)))
            .collect();
        for (i, (_, node, variadic)) in Self::params(decl).iter().enumerate() {
            let Some(node) = node else { continue };
            if *variadic {
                for arg in args.iter().skip(i) {
                    self.unify(node, arg, &mut found, 0);
                }
            } else if let Some(arg) = args.get(i) {
                self.unify(node, arg, &mut found, 0);
            }
        }
        Rc::new(found)
    }

    fn unify(&self, pattern: &Nd, arg: &Ty, found: &mut Vec<(String, Ty)>, depth: u8) {
        if depth > 12 || matches!(arg, Ty::Unknown) {
            return;
        }
        let first = pattern.kids().into_iter().next();
        match pattern.kind() {
            "type_identifier" => {
                if let Some(slot) = found.iter_mut().find(|(n, _)| n == pattern.text()) {
                    if slot.1.is_unknown() {
                        slot.1 = arg.clone();
                    }
                }
            }
            "pointer_type" => {
                if let (Some(inner), Ty::Ptr(ty)) = (first, arg) {
                    self.unify(&inner, ty, found, depth + 1);
                }
            }
            "slice_type" | "array_type" => {
                if let (Some(inner), Ty::Slice(ty)) =
                    (pattern.field("element"), self.underlying(arg))
                {
                    self.unify(&inner, &ty, found, depth + 1);
                }
            }
            "map_type" => {
                if let Ty::Map(key, value) = self.underlying(arg) {
                    if let Some(node) = pattern.field("key") {
                        self.unify(&node, &key, found, depth + 1);
                    }
                    if let Some(node) = pattern.field("value") {
                        self.unify(&node, &value, found, depth + 1);
                    }
                }
            }
            "generic_type" => {
                if let (Some(nodes), Ty::Named(n)) = (pattern.field("type_arguments"), arg) {
                    for (node, ty) in nodes.kids().iter().zip(&n.args) {
                        self.unify(node, ty, found, depth + 1);
                    }
                }
            }
            "type_elem" | "parenthesized_type" => {
                if let Some(inner) = first {
                    self.unify(&inner, arg, found, depth + 1);
                }
            }
            "function_type" => {
                let Ty::Func(sig, binds) = self.underlying(arg) else {
                    return;
                };
                let own = Self::params(pattern);
                for ((_, node, _), (_, given, _)) in own.iter().zip(Self::params(&sig)) {
                    if let (Some(node), Some(given)) = (node, given) {
                        let ty = self.ty(&given, &binds);
                        self.unify(node, &ty, found, depth + 1);
                    }
                }
                let (Some(want), have) = (pattern.field("result"), self.result_type(&sig, &binds))
                else {
                    return;
                };
                if want.is("parameter_list") {
                    let parts = match &have {
                        Ty::Tuple(parts) => parts.as_ref().clone(),
                        other => vec![other.clone()],
                    };
                    for (param, ty) in want.kids().iter().zip(&parts) {
                        if let Some(node) = param.field("type") {
                            self.unify(&node, ty, found, depth + 1);
                        }
                    }
                } else {
                    self.unify(&want, &have, found, depth + 1);
                }
            }
            _ => {}
        }
    }
}

pub(crate) fn type_param_names(list: &Nd) -> Vec<String> {
    list.kids()
        .iter()
        .filter(|p| p.is("type_parameter_declaration"))
        .flat_map(|p| {
            p.fields("name")
                .into_iter()
                .filter(|n| n.is("identifier"))
                .map(|n| n.text().to_owned())
        })
        .collect()
}
