//! The servlet request and response, which many frameworks hand to handlers.

use serde_json::json;

use crate::langs::oo::answers::Style;
use crate::langs::oo::common::list_of_text;
use crate::langs::oo::eval::{CallIn, Frame, Val, Vm};
use crate::langs::oo::handler::{mime_named, TEXT};
use crate::langs::oo::ir::Type;
use crate::langs::oo::routes::{Dialect, Web};
use crate::langs::oo::values::header_name;
use crate::model::{unknown_schema, Place, Scheme};

pub(crate) const REQUEST: &str = "servlet.request";
pub(crate) const RESPONSE: &str = "servlet.response";
/// Spring's `ServerWebExchange`, which holds both.
const EXCHANGE: &str = "servlet.exchange";

pub(crate) struct Servlet;

impl Dialect for Servlet {
    fn packages(&self) -> &[&str] {
        &[]
    }

    fn triggers(&self) -> &[&str] {
        &[]
    }

    fn given(&self, _w: &mut Web<'_>, ty: &Type, _injected: bool) -> Option<Val> {
        match ty.simple() {
            "HttpServletRequest"
            | "ServerHttpRequest"
            | "ContainerRequestContext"
            | "ServletRequest"
            | "HttpHeaders" => Some(Val::Host(REQUEST, 0)),
            "HttpServletResponse" | "ServerHttpResponse" | "ServletResponse" => {
                Some(Val::Host(RESPONSE, 0))
            }
            "ServerWebExchange" => Some(Val::Host(EXCHANGE, 0)),
            _ => None,
        }
    }

    fn call(&self, w: &mut Web<'_>, vm: &Vm<'_>, _frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
        match c.recv? {
            Val::Host(REQUEST, _) => request(w, vm, c),
            Val::Host(RESPONSE, _) => response(w, c),
            Val::Host(EXCHANGE, _) => part_of(c.name.strip_prefix("get")?),
            _ => None,
        }
    }

    fn member(&self, _w: &mut Web<'_>, _vm: &Vm<'_>, recv: &Val, name: &str) -> Option<Val> {
        match (recv, name) {
            (Val::Host(REQUEST, _), "headers") => Some(recv.clone()),
            (Val::Host(RESPONSE, _), "writer" | "outputStream") => Some(recv.clone()),
            (Val::Host(EXCHANGE, _), name) => part_of(name),
            _ => None,
        }
    }

    fn set(
        &self,
        w: &mut Web<'_>,
        _vm: &Vm<'_>,
        _frame: &Frame,
        to: &crate::langs::oo::eval::Target,
        val: &Val,
        _line: u32,
    ) -> bool {
        // Kotlin: `response.status = 404`.
        if let crate::langs::oo::eval::Target::Member(Val::Host(RESPONSE, _), name) = to {
            if let Some(now) = w.now() {
                match name.as_str() {
                    "status" | "statusCode" => now.status_from(Some(val)),
                    "contentType" => {
                        if let Some(m) = val.word().and_then(|m| mime_named(&m)) {
                            now.mime(&m);
                        }
                    }
                    _ => {}
                }
            }
            return true;
        }
        false
    }
}

fn part_of(name: &str) -> Option<Val> {
    match name {
        "Request" | "request" => Some(Val::Host(REQUEST, 0)),
        "Response" | "response" => Some(Val::Host(RESPONSE, 0)),
        _ => None,
    }
}

/// Login by the session the container keeps.
pub(crate) fn session_read(w: &mut Web<'_>) {
    if let Some(now) = w.now() {
        let key = Scheme::Cookie("JSESSIONID".to_owned());
        if !now.keys.contains(&key) {
            now.keys.push(key);
        }
    }
}

fn request(w: &mut Web<'_>, vm: &Vm<'_>, c: &CallIn<'_>) -> Option<Val> {
    let first = c.arg(0);
    Some(match c.name {
        "getParameter" => w.value(Place::Query, first, None, false),
        "getParameterValues" => w.value(Place::Query, first, Some(&list_of_text()), false),
        "getHeader" | "getHeaderString" | "getFirst" | "getRequestHeader" => {
            w.value(Place::Header, first, None, false)
        }
        "getHeaders" if first.is_some() => w.value(Place::Header, first, None, false),
        "getHeaders" => Val::Host(REQUEST, 0),
        "getPart" => {
            if let (Some(name), Some(now)) = (c.str(0), w.now()) {
                now.form_field(name, json!({"type": "string", "format": "binary"}), true);
            }
            Val::Unknown
        }
        "getInputStream" | "getReader" | "getEntityStream" => w.raw_body(),
        "getSession" => {
            session_read(w);
            Val::Unknown
        }
        // A JAX-RS filter that answers itself.
        "abortWith" => {
            let style = Style {
                status: 200,
                text: TEXT,
                nothing: None,
                absent: None,
            };
            w.answer_with(vm, first?, style);
            Val::Null
        }
        _ => return None,
    })
}

fn response(w: &mut Web<'_>, c: &CallIn<'_>) -> Option<Val> {
    let now = w.now()?;
    match c.name {
        "setStatus" | "setStatusCode" | "setRawStatusCode" => {
            now.status_from(c.arg(0));
        }
        "sendError" => {
            now.status_from(c.arg(0));
            now.send_nothing(500);
        }
        "sendRedirect" => {
            now.status(Some(302));
            now.send_nothing(302);
        }
        "setContentType" => {
            if let Some(m) = c.arg(0).and_then(Val::word).and_then(|m| mime_named(&m)) {
                now.mime(&m);
            }
        }
        "setHeader" | "addHeader" => {
            let is_type = c
                .arg(0)
                .and_then(header_name)
                .is_some_and(|n| n.eq_ignore_ascii_case("content-type"));
            if let Some(m) = c.arg(1).and_then(Val::word).filter(|_| is_type) {
                now.mime(&m);
            }
        }
        "setComplete" => {}
        "getWriter" | "getOutputStream" => return Some(Val::Host(RESPONSE, 0)),
        "write" | "print" | "println" => {
            if !now.all_sent() {
                now.send(200, TEXT, unknown_schema());
            }
        }
        _ => return None,
    }
    Some(Val::Null)
}
