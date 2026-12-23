//! Request contexts of Hertz, Iris, Beego and go-restful, and binding by struct
//! tags as Echo, Hertz and go-zero do it.

use std::rc::Rc;

use super::ctx::{
    number_type, plain_mime, tag_value, tuple, uploaded_file, BodyUse, ReplyBody, Style,
};
use super::eval::Interp;
use super::types::{named, Ty};
use super::value::{Fw, Src, Val, K};
use crate::model::Place;

const JSON: &str = "application/json";
const XML: &str = "application/xml";
const TEXT: &str = "text/plain";
const FORM: &str = "application/x-www-form-urlencoded";
const BYTES: &str = "application/octet-stream";

impl Interp<'_> {
    /// Fill a struct from several places at once, each field by its tag. Fields
    /// without one of the tags belong to the body, unless they carry one of the
    /// `unread` tags only.
    pub fn bind_tagged(
        &mut self,
        target: &Val,
        tags: &[(&str, Place)],
        unread: &[&str],
        style: Style,
    ) {
        let ty = target.ty.base().clone();
        let Ty::Struct(body, binds) = self.repo.underlying(&ty) else {
            self.decode_body(JSON, target);
            return;
        };
        let mut skip = Vec::new();
        let mut in_body = 0usize;
        let mut not_in_form = Vec::new();
        // go-zero reads the form from the query when the body is JSON.
        let json = style == Style::GoZero && self.body_kinds(&ty, &[]).contains(&JSON);
        for (field, embedded) in self.repo.struct_fields(&body, &binds).iter().cloned() {
            let place = tags
                .iter()
                .find(|(tag, _)| tag_value(&field.tag, tag).is_some_and(|v| v != "-"));
            let has_body_tag = ["json", "form", "body", "raw_body", "xml", "file"]
                .iter()
                .any(|t| tag_value(&field.tag, t).is_some_and(|v| v != "-"));
            match place {
                Some((tag, place)) => {
                    // A field may be allowed in the query and in the body.
                    if !(has_body_tag && *place == Place::Query && self.sends_body()) || json {
                        skip.push(field.go_name.clone());
                    } else {
                        in_body += 1;
                        continue;
                    }
                    let raw = tag_value(&field.tag, tag).unwrap_or_default();
                    let mut parts = raw.split(',');
                    let name = parts.next().unwrap_or("").to_owned();
                    let options: Vec<&str> = parts.map(str::trim).collect();
                    let mut rules = tag_value(&field.tag, "validate")
                        .or_else(|| tag_value(&field.tag, "binding"))
                        .unwrap_or_default();
                    let demanded = match style {
                        Style::GoZero => !options
                            .iter()
                            .any(|o| *o == "optional" || o.starts_with("default=")),
                        _ => options.contains(&"required"),
                    };
                    let default = options
                        .iter()
                        .find_map(|o| o.strip_prefix("default="))
                        .map(Val::str);
                    if demanded && !rules.contains("required") {
                        rules = format!("required,{rules}");
                    }
                    let name = if name.is_empty() {
                        field.go_name.clone()
                    } else {
                        name
                    };
                    self.param(
                        *place,
                        &Val::str(name.clone()),
                        field.ty.clone(),
                        default.as_ref(),
                    );
                    if let Some(rec) = &mut self.rec {
                        for p in &mut rec.params {
                            if p.place == *place && p.name == name {
                                p.rules.clone_from(&rules);
                                p.description = field.node.trailing_comment();
                            }
                        }
                    }
                }
                None if embedded && !has_body_tag => {
                    // An embedded struct may itself hold path or query fields.
                    let before = self.rec.as_ref().map_or(0, |r| r.bodies.len());
                    self.bind_tagged(&Val::of(field.ty.clone()), tags, unread, style);
                    let fed = self.rec.as_ref().map_or(0, |r| r.bodies.len()) > before;
                    if fed {
                        in_body += 1;
                        if let Some(rec) = &mut self.rec {
                            rec.bodies.truncate(before);
                        }
                    } else {
                        skip.push(field.go_name.clone());
                    }
                }
                None if !has_body_tag
                    && unread.iter().any(|t| tag_value(&field.tag, t).is_some()) =>
                {
                    skip.push(field.go_name.clone());
                }
                None => {
                    if field.go_name.starts_with(char::is_uppercase) {
                        in_body += 1;
                        if has_body_tag && tag_value(&field.tag, "form").is_none() {
                            not_in_form.push(field.go_name.clone());
                        }
                    }
                }
            }
        }
        if in_body > 0 && self.sends_body() {
            for mime in self.body_kinds(&ty, &skip) {
                let mut skip = skip.clone();
                if mime.contains("form") {
                    skip.extend(not_in_form.iter().cloned());
                }
                if let Some(rec) = &mut self.rec {
                    rec.bodies.push(BodyUse::Typed {
                        mime,
                        ty: ty.clone(),
                        skip,
                        style,
                    });
                }
            }
        }
    }

    /// Whether the operation being read is one that normally has a body.
    pub fn sends_body(&self) -> bool {
        !matches!(self.method.as_str(), "GET" | "HEAD" | "OPTIONS" | "TRACE")
    }

    pub fn hertz_call(&mut self, name: &str, args: &[Val]) -> Option<Val> {
        const TAGS: &[(&str, Place)] = &[
            ("path", Place::Path),
            ("query", Place::Query),
            ("header", Place::Header),
            ("cookie", Place::Cookie),
        ];
        let string = || Ty::Basic("string");
        let blank = Val::unknown();
        let first = args.first().unwrap_or(&blank);
        let second = args.get(1);
        let error = || Val::of(Ty::Basic("error"));
        let value = || second.cloned().unwrap_or_else(Val::unknown);
        Some(match name {
            "Param" => self.param(Place::Path, first, string(), None),
            "Query" => self.param(Place::Query, first, string(), None),
            "DefaultQuery" => self.param(Place::Query, first, string(), second),
            "GetQuery" => {
                let val = self.param(Place::Query, first, string(), None);
                tuple(vec![val, Val::of(Ty::Basic("bool"))])
            }
            "GetHeader" => self.param(Place::Header, first, string(), None),
            "Cookie" => self.param(Place::Cookie, first, string(), None),
            "PostForm" | "DefaultPostForm" => {
                self.form_field(first, false);
                Val::of(string())
            }
            "FormValue" => self.form_value(first, string()),
            "FormFile" => {
                self.form_field(first, true);
                tuple(vec![uploaded_file(), error()])
            }
            "Body" => {
                let body = self.raw_body();
                tuple(vec![body, error()])
            }
            "GetRawData" => self.raw_body(),
            "Bind" | "BindAndValidate" | "BindByContentType" => {
                self.bind_tagged(first, TAGS, &[], Style::Plain);
                error()
            }
            "BindJSON" => {
                self.decode_body(JSON, first);
                error()
            }
            "BindForm" => {
                self.decode_body(FORM, first);
                error()
            }
            "BindQuery" => {
                self.struct_params(first, "query", Place::Query);
                error()
            }
            "BindPath" => {
                self.struct_params(first, "path", Place::Path);
                error()
            }
            "BindHeader" => {
                self.struct_params(first, "header", Place::Header);
                error()
            }
            "JSON" | "IndentedJSON" | "PureJSON" | "AbortWithStatusJSON" => {
                self.reply(Some(first), Some(JSON), ReplyBody::Value(value()))
            }
            "XML" => self.reply(Some(first), Some(XML), ReplyBody::Value(value())),
            "String" => self.text(Some(first), TEXT),
            "HTML" => self.text(Some(first), "text/html"),
            "Data" => {
                self.st.mime = second.and_then(Val::as_str).map(plain_mime);
                self.send_raw(Some(first), args.get(2), BYTES)
            }
            "File" | "FileAttachment" | "FileFromFS" => self.send_file(None, Some(first)),
            "Status" | "SetStatusCode" => {
                self.set_status(first);
                Val::unknown()
            }
            "AbortWithStatus" | "Redirect" => self.reply(Some(first), None, ReplyBody::None),
            "AbortWithMsg" => self.text(second, TEXT),
            "NotFound" => self.text(Some(&Val::int(404)), TEXT),
            "WriteString" | "SetBodyString" | "Write" | "SetBody" => {
                self.send_raw(None, Some(first), TEXT)
            }
            "SetContentType" => {
                self.st.mime = first.as_str().map(plain_mime);
                Val::unknown()
            }
            "Header" => {
                if let Some(value) = second {
                    self.set_header(first, value);
                }
                Val::unknown()
            }
            "Next" => self.next(),
            _ => return None,
        })
    }

    /// A reply whose body is plain text of some kind.
    fn text(&mut self, status: Option<&Val>, mime: &str) -> Val {
        self.reply(
            status,
            Some(mime),
            ReplyBody::Value(Val::of(Ty::Basic("string"))),
        )
    }

    pub fn iris_call(&mut self, name: &str, args: &[Val]) -> Option<Val> {
        let string = || Ty::Basic("string");
        let blank = Val::unknown();
        let first = args.first().unwrap_or(&blank);
        let second = args.get(1);
        let error = || Val::of(Ty::Basic("error"));
        let value = || second.cloned().unwrap_or_else(Val::unknown);
        if let Some(rest) = name.strip_prefix("URLParam") {
            if rest == "s" {
                return Some(Val::from_request(
                    Ty::Map(Rc::new(string()), Rc::new(string())),
                    Src::QueryMap,
                ));
            }
            let ty = number_type(rest).unwrap_or_else(string);
            let val = self.param(Place::Query, first, ty, second);
            let plain = rest.is_empty()
                || rest.contains("Default")
                || matches!(rest, "Trim" | "Escape" | "Exists" | "Bool");
            return Some(if plain {
                val
            } else {
                tuple(vec![val, error()])
            });
        }
        if let Some(rest) = name.strip_prefix("PostValue") {
            self.form_field(first, false);
            let val = Val::of(number_type(rest).unwrap_or_else(string));
            let plain = rest.is_empty() || rest.contains("Default") || rest == "Trim";
            return Some(if plain {
                val
            } else {
                tuple(vec![val, error()])
            });
        }
        Some(match name {
            "Params" => Val::with(Ty::Unknown, K::Part(Fw::Iris, Rc::new("Params".to_owned()))),
            "GetHeader" => self.param(Place::Header, first, string(), None),
            "GetCookie" => self.param(Place::Cookie, first, string(), None),
            "FormValue" | "FormValueDefault" => self.form_value(first, string()),
            "FormFile" => {
                self.form_field(first, true);
                tuple(vec![Val::unknown(), uploaded_file(), error()])
            }
            "GetBody" => {
                let body = self.raw_body();
                tuple(vec![body, error()])
            }
            "ReadJSON" | "ReadBody" | "ReadJSONStream" => {
                match name {
                    "ReadBody" if !self.sends_body() => {
                        self.struct_params(first, "url", Place::Query);
                    }
                    "ReadBody" => self.decode_by_type(first),
                    _ => self.decode_body(JSON, first),
                }
                error()
            }
            "ReadXML" => {
                self.decode_body(XML, first);
                error()
            }
            "ReadForm" => {
                self.decode_body(FORM, first);
                error()
            }
            "ReadQuery" | "ReadURL" => {
                self.struct_params(first, "url", Place::Query);
                error()
            }
            "ReadParams" => {
                self.struct_params(first, "param", Place::Path);
                error()
            }
            "ReadHeaders" => {
                self.struct_params(first, "header", Place::Header);
                error()
            }
            "JSON" | "JSONP" => {
                self.reply(None, Some(JSON), ReplyBody::Value(first.clone()));
                error()
            }
            "XML" => {
                self.reply(None, Some(XML), ReplyBody::Value(first.clone()));
                error()
            }
            "Problem" => {
                // The status is one of the fields of the answer.
                let status = first.known_field("status").cloned();
                self.reply(
                    status.as_ref(),
                    Some("application/problem+json"),
                    ReplyBody::Value(first.clone()),
                );
                error()
            }
            "WriteString" | "Writef" | "Text" | "Markdown" | "HTML" | "View" => {
                let own = self.st.mime.clone();
                let mime = match name {
                    "HTML" | "View" | "Markdown" => "text/html",
                    _ => own.as_deref().unwrap_or(TEXT),
                };
                self.text(None, mime);
                tuple(vec![Val::of(Ty::Basic("int")), error()])
            }
            "Write" => {
                self.send_raw(None, Some(first), TEXT);
                tuple(vec![Val::of(Ty::Basic("int")), error()])
            }
            "Binary" => {
                self.send_raw(None, Some(first), BYTES);
                tuple(vec![Val::of(Ty::Basic("int")), error()])
            }
            "SendFile" | "ServeFile" | "SendFileWithRate" | "ServeFileWithRate" => {
                self.send_file(None, Some(first));
                error()
            }
            "ServeContent" | "ServeContentWithRate" => self.send_file(None, second),
            "StatusCode" => {
                self.set_status(first);
                Val::unknown()
            }
            "NotFound" => {
                self.set_status(&Val::int(404));
                Val::unknown()
            }
            "StopWithStatus" => self.reply(Some(first), None, ReplyBody::None),
            "StopWithJSON" => self.reply(Some(first), Some(JSON), ReplyBody::Value(value())),
            "StopWithProblem" => {
                let problem = value();
                let problem = match problem.known_field("status") {
                    None if matches!((&problem.ty, &problem.k), (Ty::Other, K::Struct { .. })) => {
                        problem.set_field("status", first.clone())
                    }
                    _ => problem,
                };
                self.reply(
                    Some(first),
                    Some("application/problem+json"),
                    ReplyBody::Value(problem),
                )
            }
            "StopWithText" | "StopWithError" | "StopWithPlainError" => self.text(Some(first), TEXT),
            "Redirect" => {
                let code = second.cloned().unwrap_or_else(|| Val::int(302));
                self.reply(Some(&code), None, ReplyBody::None)
            }
            "ContentType" => {
                self.st.mime = first.as_str().map(plain_mime);
                Val::unknown()
            }
            "Header" => {
                if let Some(value) = second {
                    self.set_header(first, value);
                }
                Val::unknown()
            }
            "Request" => Val::with(Ty::Unknown, K::Ctx(Fw::Request)),
            "ResponseWriter" => Val::with(Ty::Unknown, K::Ctx(Fw::Writer)),
            "Method" => Val::str(self.method.clone()),
            "Path" | "RemoteAddr" | "Host" => Val::of(string()),
            "Next" => self.next(),
            _ => return None,
        })
    }

    /// Methods of Beego's `context.Context`.
    pub fn beego_call(&mut self, name: &str, args: &[Val]) -> Option<Val> {
        let blank = Val::unknown();
        let first = args.first().unwrap_or(&blank);
        let second = args.get(1);
        let error = || Val::of(Ty::Basic("error"));
        Some(match name {
            "WriteString" => self.send_raw(None, Some(first), TEXT),
            "Redirect" => self.reply(Some(first), None, ReplyBody::None),
            "Abort" => self.text(Some(first), TEXT),
            "JSONResp" | "Resp" => {
                self.reply(None, Some(JSON), ReplyBody::Value(first.clone()));
                error()
            }
            "XMLResp" => {
                self.reply(None, Some(XML), ReplyBody::Value(first.clone()));
                error()
            }
            "BindJSON" | "Bind" => {
                self.decode_body(JSON, first);
                error()
            }
            "BindXML" => {
                self.decode_body(XML, first);
                error()
            }
            "BindForm" => {
                self.decode_body(FORM, first);
                error()
            }
            "GetCookie" => self.param(Place::Cookie, first, Ty::Basic("string"), None),
            "SetCookie" | "SetSecureCookie" => {
                let _ = second;
                Val::unknown()
            }
            _ => return None,
        })
    }

    /// `ctx.Input` and `ctx.Output`.
    pub fn beego_part(&mut self, part: &str, name: &str, args: &[Val]) -> Val {
        let string = Ty::Basic("string");
        let blank = Val::unknown();
        let first = args.first().unwrap_or(&blank);
        match (part, name) {
            ("Input", "Param") => {
                let key = beego_key(first).unwrap_or_else(|| first.clone());
                self.param(Place::Path, &key, string, None)
            }
            ("Input", "Query") => self.request_value(first, string, None),
            ("Input", "Header") => self.param(Place::Header, first, string, None),
            ("Input", "Cookie") => self.param(Place::Cookie, first, string, None),
            ("Input", "Bind") => {
                let key = args.get(1).cloned().unwrap_or_else(Val::unknown);
                let ty = first.ty.base().clone();
                self.request_value(&key, ty, None);
                Val::of(Ty::Basic("error"))
            }
            ("Input", "Method") => Val::str(self.method.clone()),
            ("Input", "CopyBody") => self.raw_body(),
            ("Output", "SetStatus") => {
                self.set_status(first);
                Val::unknown()
            }
            ("Output", "JSON" | "JSONP") => {
                self.reply(None, Some(JSON), ReplyBody::Value(first.clone()))
            }
            ("Output", "XML") => self.reply(None, Some(XML), ReplyBody::Value(first.clone())),
            ("Output", "Body") => self.send_raw(None, Some(first), TEXT),
            ("Output", "Download") => self.send_file(None, Some(first)),
            ("Output", "Header") => {
                if let Some(value) = args.get(1) {
                    self.set_header(first, value);
                }
                Val::unknown()
            }
            ("Output", "ContentType") => {
                self.st.mime = match first.as_str() {
                    Some("json" | ".json") => Some(JSON.to_owned()),
                    Some("xml" | ".xml") => Some(XML.to_owned()),
                    _ => None,
                };
                Val::unknown()
            }
            _ => Val::unknown(),
        }
    }

    /// A value Beego finds in the path, the query or a form alike.
    fn request_value(&mut self, name: &Val, ty: Ty, default: Option<&Val>) -> Val {
        if let Some(key) = beego_key(name) {
            return self.param(Place::Path, &key, ty, default);
        }
        if self.sends_body() && !self.method.is_empty() && self.method != "DELETE" {
            self.form_field(name, false);
            return Val::of(ty);
        }
        self.param(Place::Query, name, ty, default)
    }

    /// Methods of `web.Controller`.
    pub fn controller_call(&mut self, name: &str, args: &[Val]) -> Option<Val> {
        let string = Ty::Basic("string");
        let blank = Val::unknown();
        let first = args.first().unwrap_or(&blank);
        let second = args.get(1);
        let error = || Val::of(Ty::Basic("error"));
        Some(match name {
            "GetString" => self.request_value(first, string, second),
            "GetStrings" => self.request_value(first, Ty::Slice(Rc::new(string)), None),
            "GetFile" => {
                self.form_field(first, true);
                tuple(vec![Val::unknown(), uploaded_file(), error()])
            }
            "GetFiles" => {
                self.form_field(first, true);
                tuple(vec![Val::unknown(), error()])
            }
            "ParseForm" | "BindForm" => {
                if self.sends_body() {
                    self.decode_body(FORM, first);
                } else {
                    self.struct_params(first, "form", Place::Query);
                }
                error()
            }
            "Bind" | "BindJSON" => {
                self.decode_body(JSON, first);
                error()
            }
            "BindXML" => {
                self.decode_body(XML, first);
                error()
            }
            "ServeJSON" | "ServeJSONP" | "ServeXML" | "ServeFormatted" => {
                let (key, mime) = if name == "ServeXML" {
                    ("xml", XML)
                } else {
                    ("json", JSON)
                };
                let data = self
                    .st
                    .data
                    .iter()
                    .find(|(k, _)| k == key)
                    .map(|(_, v)| v.clone());
                let body = data.map_or(ReplyBody::Unknown, ReplyBody::Value);
                self.reply(None, Some(mime), body);
                error()
            }
            "JSONResp" | "Resp" => {
                self.reply(None, Some(JSON), ReplyBody::Value(first.clone()));
                error()
            }
            "XMLResp" => {
                self.reply(None, Some(XML), ReplyBody::Value(first.clone()));
                error()
            }
            "Abort" => {
                let code = first.as_str().and_then(|s| s.parse().ok()).map(Val::int);
                // Beego has a page of its own for these; others are sent as they are.
                let page = code
                    .as_ref()
                    .and_then(Val::as_int)
                    .is_some_and(|c| matches!(c, 401..=405 | 413 | 417 | 422 | 500..=504));
                let mime = if page { "text/html" } else { TEXT };
                self.text(Some(&code.unwrap_or_else(Val::unknown)), mime)
            }
            "CustomAbort" => self.text(Some(first), TEXT),
            "Redirect" => {
                let code = second.cloned().unwrap_or_else(Val::unknown);
                self.reply(Some(&code), None, ReplyBody::None)
            }
            "Render" => {
                self.text(None, "text/html");
                error()
            }
            _ => {
                let rest = name.strip_prefix("Get")?;
                let ty = number_type(rest)?;
                let val = self.request_value(first, ty, second);
                tuple(vec![val, error()])
            }
        })
    }

    pub fn restful_call(&mut self, fw: Fw, name: &str, args: &[Val]) -> Option<Val> {
        let string = || Ty::Basic("string");
        let blank = Val::unknown();
        let first = args.first().unwrap_or(&blank);
        let error = || Val::of(Ty::Basic("error"));
        let value = || args.get(1).cloned().unwrap_or_else(Val::unknown);
        Some(match (fw, name) {
            (Fw::RestRequest, "PathParameter") => self.param(Place::Path, first, string(), None),
            (Fw::RestRequest, "PathParameters") => {
                Val::from_request(Ty::Map(Rc::new(string()), Rc::new(string())), Src::PathMap)
            }
            (Fw::RestRequest, "QueryParameter") => self.param(Place::Query, first, string(), None),
            (Fw::RestRequest, "QueryParameters") => {
                self.param(Place::Query, first, Ty::Slice(Rc::new(string())), None)
            }
            (Fw::RestRequest, "HeaderParameter") => {
                self.param(Place::Header, first, string(), None)
            }
            (Fw::RestRequest, "BodyParameter") => {
                self.form_field(first, false);
                tuple(vec![Val::of(string()), error()])
            }
            (Fw::RestRequest, "ReadEntity") => {
                for mime in entity_kinds(&self.consumes) {
                    self.decode_body(mime, first);
                }
                error()
            }
            (Fw::RestResponse, "WriteEntity") => {
                for mime in entity_kinds(&self.produces) {
                    self.reply(None, Some(mime), ReplyBody::Value(first.clone()));
                }
                error()
            }
            (Fw::RestResponse, "WriteAsJson" | "WriteJson") => {
                self.reply(None, Some(JSON), ReplyBody::Value(first.clone()));
                error()
            }
            (Fw::RestResponse, "WriteAsXml") => {
                self.reply(None, Some(XML), ReplyBody::Value(first.clone()));
                error()
            }
            (Fw::RestResponse, "WriteHeaderAndEntity" | "WriteServiceError") => {
                for mime in entity_kinds(&self.produces) {
                    self.reply(Some(first), Some(mime), ReplyBody::Value(value()));
                }
                error()
            }
            (Fw::RestResponse, "WriteHeaderAndJson") => {
                self.reply(Some(first), Some(JSON), ReplyBody::Value(value()));
                error()
            }
            (Fw::RestResponse, "WriteError" | "WriteErrorString") => {
                self.text(Some(first), TEXT);
                error()
            }
            (Fw::RestResponse, "AddHeader") => {
                if let Some(value) = args.get(1) {
                    self.set_header(first, value);
                }
                Val::unknown()
            }
            (Fw::RestResponse, _) => return self.http_call(Fw::Writer, name, args),
            (Fw::RestRequest, "SelectedRoutePath") => Val::of(string()),
            (Fw::RestRequest, "Attribute") => Val::of(Ty::Any),
            (Fw::RestRequest, "Context") => Val::of(named("context", "Context")),
            _ => return None,
        })
    }
}

/// The kinds of entity a go-restful service names, of those it can write
/// itself. It takes JSON when none is named.
pub(crate) fn entity_kinds(named: &[String]) -> Vec<&'static str> {
    let mut out = Vec::new();
    for kind in named {
        let kind = match kind.as_str() {
            k if k.contains("json") => JSON,
            k if k.contains("xml") => XML,
            _ => continue,
        };
        if !out.contains(&kind) {
            out.push(kind);
        }
    }
    if out.is_empty() {
        out.push(JSON);
    }
    out
}

/// Beego marks a path parameter with a colon in front.
fn beego_key(name: &Val) -> Option<Val> {
    let key = name.as_str()?.strip_prefix(':')?;
    Some(Val::str(key))
}
