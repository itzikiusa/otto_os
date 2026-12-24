//! Values the Go evaluator computes: what is known of an expression without
//! running it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use super::types::{Binds, Ty};
use crate::ast::Nd;

/// Most parts of two values that are compared.
const SAME_BUDGET: u32 = 20_000;

/// Web framework of a request context.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Fw {
    Fiber,
    Gin,
    Echo,
    Hertz,
    Iris,
    /// Beego's context, and a controller that embeds `web.Controller`.
    Beego,
    Controller,
    /// go-restful's request and response.
    RestRequest,
    RestResponse,
    /// `httprouter.Params`.
    RouterParams,
    /// `*http.Request` and `http.ResponseWriter`.
    Request,
    Writer,
}

/// Where in the request a value was read from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Src {
    Path(String),
    Query(String),
    Header(String),
    /// All query parameters or all headers, as a map.
    QueryMap,
    HeaderMap,
    PathMap,
    /// `r.Form`, `r.PostForm` and the files of a multipart form.
    FormMap,
    PostMap,
    FileMap,
    Body,
}

/// A function together with what it captured.
pub(crate) struct FnVal {
    /// `function_declaration`, `method_declaration` or `func_literal`.
    pub node: Nd,
    pub name: String,
    pub recv: Option<Val>,
    /// Type parameters given explicitly, or bound by a generic receiver.
    pub targs: Vec<Ty>,
    pub binds: Binds,
    pub captured: Rc<HashMap<String, Val>>,
}

#[derive(Clone)]
pub(crate) struct RouterVal {
    pub prefix: String,
    /// Which application object the router belongs to; 0 is the main one.
    pub app: u32,
    pub framework: &'static str,
    /// The host its routes answer on, where the code names one.
    pub host: Option<String>,
    /// Prefix that `http.StripPrefix` removes before the router sees the path.
    pub strip: Option<String>,
    /// Groups the router is inside of, itself last.
    pub scopes: Rc<Vec<u32>>,
    /// Handlers every route of the group runs first, with their source text.
    pub before: Vec<(Val, String)>,
    /// Handlers put around the whole router before it is mounted.
    pub wraps: Vec<(Val, String)>,
    /// An Iris controller, whose methods are given by name.
    pub controller: Option<Rc<Val>>,
    /// The only methods its routes answer, when they name none themselves.
    pub methods: Vec<String>,
    pub notes: Vec<String>,
}

#[derive(Clone)]
pub(crate) enum K {
    /// Nothing beyond the type.
    None,
    Nil,
    Str(String),
    Int(i64),
    Bool(bool),
    List(Rc<Vec<Val>>),
    Map(Rc<Vec<(Val, Val)>>),
    /// Known fields. `complete` when the rest hold their zero value.
    Struct {
        fields: Rc<Vec<(String, Val)>>,
        complete: bool,
    },
    /// A struct behind a pointer: what is changed through one name is seen
    /// through every other. Made only while routes are looked for.
    Shared(Rc<RefCell<Val>>),
    Func(Rc<FnVal>),
    Router(Rc<RouterVal>),
    /// A request context.
    Ctx(Fw),
    /// Something reached through the context, by the names on the way.
    Part(Fw, Rc<String>),
    Tuple(Rc<Vec<Val>>),
    /// One of several values, depending on the path taken.
    OneOf(Rc<Vec<Val>>),
    /// Result `index` of a call that has not been followed.
    Ret(Rc<FnVal>, usize),
    /// A method taken from a router by name: `add := r.POST`.
    Bound(Rc<(Val, String)>),
    /// A registered route, for frameworks that name the method afterwards.
    Reg(usize),
    /// What a call that sent the response returns.
    Sent,
    /// Bytes or text that hold the JSON (or XML) form of a value.
    Encoded(Rc<Val>, &'static str),
    /// A channel, by the position of its sent values.
    Chan(usize),
    /// Something of a package whose source is not available.
    Extern(Rc<(String, String)>),
}

#[derive(Clone)]
pub(crate) struct Val {
    pub ty: Ty,
    pub k: K,
    /// Where the value was written, so that a route registered by a helper or
    /// from a table is linked to the line that names its path.
    pub at: Option<Nd>,
    pub src: Option<Src>,
}

impl Val {
    pub fn unknown() -> Self {
        Self::of(Ty::Unknown)
    }

    pub fn of(ty: Ty) -> Self {
        Self {
            ty,
            k: K::None,
            at: None,
            src: None,
        }
    }

    pub fn with(ty: Ty, k: K) -> Self {
        Self {
            ty,
            k,
            at: None,
            src: None,
        }
    }

    pub fn str(text: impl Into<String>) -> Self {
        Self::with(Ty::Basic("string"), K::Str(text.into()))
    }

    pub fn int(n: i64) -> Self {
        Self::with(Ty::Basic("int"), K::Int(n))
    }

    pub fn bool(b: bool) -> Self {
        Self::with(Ty::Basic("bool"), K::Bool(b))
    }

    pub fn sent() -> Self {
        Self::with(Ty::Basic("error"), K::Sent)
    }

    pub fn from_request(ty: Ty, src: Src) -> Self {
        Self {
            ty,
            k: K::None,
            at: None,
            src: Some(src),
        }
    }

    pub fn at(mut self, node: &Nd) -> Self {
        self.at = Some(node.clone());
        self
    }

    /// The value itself, for one behind a pointer as it is now.
    pub fn real(&self) -> Val {
        let K::Shared(cell) = &self.k else {
            return self.clone();
        };
        let inside = cell.borrow();
        Val {
            ty: self.ty.clone(),
            k: inside.k.clone(),
            at: self.at.clone().or_else(|| inside.at.clone()),
            src: self.src.clone().or_else(|| inside.src.clone()),
        }
    }

    pub fn typed(mut self, ty: Ty) -> Self {
        self.ty = ty;
        self
    }

    /// Nothing is known about the value, not even its type.
    pub fn is_blank(&self) -> bool {
        matches!(self.k, K::None) && self.src.is_none() && self.ty.is_unknown()
    }

    pub fn as_str(&self) -> Option<&str> {
        match &self.k {
            K::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_int(&self) -> Option<i64> {
        match self.k {
            K::Int(n) => Some(n),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self.k {
            K::Bool(b) => Some(b),
            _ => None,
        }
    }

    pub fn is_ctx(&self) -> bool {
        matches!(self.k, K::Ctx(_))
    }

    pub fn func(&self) -> Option<&Rc<FnVal>> {
        match &self.k {
            K::Func(f) => Some(f),
            _ => None,
        }
    }

    /// The alternatives of a value, itself when there is only one.
    pub fn options(&self) -> Vec<Val> {
        match &self.k {
            K::OneOf(all) => all.iter().flat_map(Val::options).collect(),
            _ => vec![self.clone()],
        }
    }

    /// Combine the values different paths give, keeping each distinct one.
    pub fn one_of(vals: Vec<Val>) -> Val {
        let mut flat: Vec<Val> = Vec::new();
        for val in vals.iter().flat_map(Val::options) {
            if flat.len() < 24 && !flat.iter().any(|v| v.same(&val)) {
                flat.push(val);
            }
        }
        match flat.len() {
            0 => Val::unknown(),
            1 => flat.remove(0),
            _ => {
                let ty = flat[0].ty.clone();
                let ty = if flat.iter().all(|v| v.ty == ty) {
                    ty
                } else {
                    Ty::Unknown
                };
                let at = flat.iter().find_map(|v| v.at.clone());
                Val {
                    ty,
                    k: K::OneOf(Rc::new(flat)),
                    at,
                    src: None,
                }
            }
        }
    }

    /// Whether two values are known to be the same.
    pub fn same(&self, other: &Val) -> bool {
        self.same_within(other, &mut { SAME_BUDGET })
    }

    /// Values that share their parts can be far larger than their memory, so
    /// only so much is compared; what is left counts as different.
    fn same_within(&self, other: &Val, left: &mut u32) -> bool {
        if *left == 0 {
            return false;
        }
        *left -= 1;
        self.ty == other.ty
            && self.src == other.src
            && match (&self.k, &other.k) {
                (K::None, K::None) | (K::Nil, K::Nil) | (K::Sent, K::Sent) => true,
                (K::Str(a), K::Str(b)) => a == b,
                (K::Int(a), K::Int(b)) => a == b,
                (K::Bool(a), K::Bool(b)) => a == b,
                (K::List(a), K::List(b)) => {
                    Rc::ptr_eq(a, b)
                        || (a.len() == b.len()
                            && a.iter().zip(b.iter()).all(|(x, y)| x.same_within(y, left)))
                }
                (K::Map(a), K::Map(b)) => {
                    Rc::ptr_eq(a, b)
                        || (a.len() == b.len()
                            && a.iter().zip(b.iter()).all(|(x, y)| {
                                x.0.same_within(&y.0, left) && x.1.same_within(&y.1, left)
                            }))
                }
                (K::Struct { fields: a, .. }, K::Struct { fields: b, .. }) => {
                    Rc::ptr_eq(a, b)
                        || (a.len() == b.len()
                            && a.iter()
                                .zip(b.iter())
                                .all(|(x, y)| x.0 == y.0 && x.1.same_within(&y.1, left)))
                }
                (K::Shared(a), K::Shared(b)) => {
                    // They can hold each other, so this ends soon.
                    *left = left.saturating_sub(SAME_BUDGET / 20);
                    Rc::ptr_eq(a, b) || a.borrow().same_within(&b.borrow(), left)
                }
                (K::Func(a), K::Func(b)) => Rc::ptr_eq(a, b) || a.node == b.node,
                (K::Router(a), K::Router(b)) => {
                    a.app == b.app
                        && a.prefix == b.prefix
                        && a.host == b.host
                        && a.scopes == b.scopes
                }
                (K::Ret(a, i), K::Ret(b, j)) => i == j && a.node == b.node,
                (K::Ctx(_), K::Ctx(_)) => true,
                (K::Part(_, a), K::Part(_, b)) => a == b,
                (K::Chan(a), K::Chan(b)) => a == b,
                (K::Encoded(a, x), K::Encoded(b, y)) => x == y && a.same_within(b, left),
                (K::Extern(a), K::Extern(b)) => a == b,
                (K::Reg(a), K::Reg(b)) => a == b,
                (K::Tuple(a), K::Tuple(b)) | (K::OneOf(a), K::OneOf(b)) => {
                    Rc::ptr_eq(a, b)
                        || (a.len() == b.len()
                            && a.iter().zip(b.iter()).all(|(x, y)| x.same_within(y, left)))
                }
                _ => false,
            }
    }

    /// A known field of a struct literal.
    pub fn known_field(&self, name: &str) -> Option<&Val> {
        match &self.k {
            K::Struct { fields, .. } => fields.iter().find(|(n, _)| n == name).map(|(_, v)| v),
            _ => None,
        }
    }

    /// The value with one field replaced.
    pub fn set_field(&self, name: &str, value: Val) -> Val {
        let (mut fields, complete) = match &self.k {
            K::Struct { fields, complete } => (fields.as_ref().clone(), *complete),
            _ => (Vec::new(), false),
        };
        match fields.iter_mut().find(|(n, _)| n == name) {
            Some(slot) => slot.1 = value,
            None => fields.push((name.to_owned(), value)),
        }
        Val {
            ty: self.ty.clone(),
            k: K::Struct {
                fields: Rc::new(fields),
                complete,
            },
            at: self.at.clone(),
            src: self.src.clone(),
        }
    }

    /// Two states of a struct that different paths leave behind, field by field.
    pub fn joined(&self, other: &Val) -> Val {
        let (
            K::Struct {
                fields: a,
                complete: x,
            },
            K::Struct {
                fields: b,
                complete: y,
            },
        ) = (&self.k, &other.k)
        else {
            return Val::one_of(vec![self.clone(), other.clone()]);
        };
        let mut fields = a.as_ref().clone();
        for (name, val) in b.iter() {
            match fields.iter_mut().find(|(n, _)| n == name) {
                Some(slot) if slot.1.same(val) => {}
                Some(slot) => slot.1 = Val::one_of(vec![slot.1.clone(), val.clone()]),
                None => fields.push((name.clone(), val.clone())),
            }
        }
        Val {
            k: K::Struct {
                fields: Rc::new(fields),
                complete: *x && *y,
            },
            ..self.clone()
        }
    }

    /// The value with one map entry replaced.
    pub fn set_key(&self, key: Val, value: Val) -> Val {
        let mut entries = match &self.k {
            K::Map(entries) => entries.as_ref().clone(),
            _ => Vec::new(),
        };
        match entries.iter_mut().find(|(k, _)| k.same(&key)) {
            Some(slot) => slot.1 = value,
            None => entries.push((key, value)),
        }
        Val {
            ty: self.ty.clone(),
            k: K::Map(Rc::new(entries)),
            at: self.at.clone(),
            src: self.src.clone(),
        }
    }
}
