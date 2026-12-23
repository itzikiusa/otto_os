//! Answers: what response classes, helper functions and exceptions stand for.

use std::rc::Rc;

use serde_json::{json, Value};

use super::interp::{Given, Py};
use super::types::last;
use crate::langs::script::record::{locals, string_schema};
use crate::langs::script::value::{Http, Val};
use crate::model::{is_unknown_schema, object_schema, unknown_schema};

const JSON: &str = "application/json";
const HTML: &str = "text/html";
const TEXT: &str = "text/plain";
const BYTES: &str = "application/octet-stream";

/// An answer that was put together but not sent yet.
pub(super) fn reply(status: Option<i64>, mime: &str, body: Option<Val>) -> Val {
    let mut items = vec![("%reply".to_owned(), Val::Bool(true))];
    if let Some(status) = status {
        items.push(("%status".to_owned(), Val::Int(status)));
    }
    if !mime.is_empty() {
        items.push(("%mime".to_owned(), Val::str(mime)));
    }
    if let Some(body) = body {
        items.push(("%body".to_owned(), body));
    }
    Val::map(items)
}

fn with_status(made: Val, status: Option<Val>) -> Val {
    if let (Val::Map(map), Some(status)) = (&made, status) {
        map.set("%status", status);
    }
    made
}

fn with_mime(made: Val, mime: Option<Val>) -> Val {
    if let (Val::Map(map), Some(mime)) = (&made, mime.and_then(|m| m.as_str())) {
        map.set("%mime", Val::str(plain_mime(&mime)));
    }
    made
}

/// The content type among headers that are given as a table or as pairs.
fn with_headers(made: Val, headers: &Val) -> Val {
    let all: Vec<(String, Val)> = match headers {
        Val::Map(_) => headers.entries(),
        _ => headers
            .items()
            .iter()
            .filter_map(|pair| {
                let pair = pair.items();
                Some((pair.first()?.as_str()?, pair.get(1)?.clone()))
            })
            .collect(),
    };
    let mime = all
        .into_iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("content-type"));
    with_mime(made, mime.map(|(_, val)| val))
}

/// The answer for a file, by what the code says or the ending of its name.
/// A name that is there and has no known ending gets the other type.
fn file_reply(path: Option<&Val>, mime: Option<Val>, other: &str) -> Val {
    let stated = mime.filter(|m| !m.is_nothing());
    let code = path.map(|p| p.as_str().map_or_else(|| p.words(), |t| format!("{t}'")));
    // f"{number}.png" ends in a known way too.
    let by_name = code.as_ref().and_then(|c| {
        let text = c.trim_end_matches(')');
        text.ends_with(['"', '\''])
            .then(|| mime_of(text.trim_end_matches(['"', '\''])))
    });
    let known = path.is_some_and(|p| p.as_str().is_some());
    let mime = match (&stated, by_name.flatten()) {
        (Some(_), _) => BYTES,
        (None, Some(mime)) => mime,
        (None, None) if known => other,
        _ => BYTES,
    };
    let body = match mime {
        JSON => Val::opaque(None),
        m if m.starts_with("text/") => text(),
        _ => bytes(),
    };
    with_mime(reply(None, mime, Some(body)), stated)
}

/// The content type among pairs of a name and a value.
pub(super) fn mime_among(headers: &[Val]) -> Option<String> {
    headers.iter().find_map(|pair| {
        let pair = pair.items();
        let name = pair.first()?.as_str()?;
        let val = pair.get(1)?.as_str()?;
        name.eq_ignore_ascii_case("content-type")
            .then(|| plain_mime(&val))
    })
}

/// The media type a file is sent with, by the ending of its name.
pub(super) fn mime_of(path: &str) -> Option<&'static str> {
    let (_, ending) = last_piece(path).rsplit_once('.')?;
    Some(match ending.to_ascii_lowercase().as_str() {
        "txt" | "log" => TEXT,
        "csv" => "text/csv",
        "html" | "htm" => HTML,
        "css" => "text/css",
        "js" | "mjs" => "text/javascript",
        "json" => JSON,
        "xml" => "application/xml",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "svg" => "image/svg+xml",
        "webp" => "image/webp",
        "ico" => "image/vnd.microsoft.icon",
        _ => return None,
    })
}

fn last_piece(path: &str) -> &str {
    path.rsplit(['/', '\\']).next().unwrap_or(path)
}

pub(super) fn plain_mime(mime: &str) -> String {
    mime.split(';')
        .next()
        .unwrap_or(mime)
        .trim()
        .to_ascii_lowercase()
}

fn text() -> Val {
    Val::shaped(string_schema())
}

fn bytes() -> Val {
    Val::shaped(json!({"type": "string", "format": "binary"}))
}

/// Status numbers by the names the libraries give them.
pub(super) fn status_named(name: &str) -> Option<i64> {
    if let Some(rest) = name.strip_prefix("HTTP_") {
        if let Ok(status) = rest.get(..3).unwrap_or("").parse() {
            return Some(status);
        }
        // falcon.HTTP_NO_CONTENT
        return status_named(rest);
    }
    let plain: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect::<String>()
        .to_ascii_lowercase();
    Some(match plain.as_str() {
        "ok" => 200,
        "created" => 201,
        "accepted" => 202,
        "nonauthoritativeinformation" => 203,
        "nocontent" => 204,
        "resetcontent" => 205,
        "partialcontent" => 206,
        "multistatus" => 207,
        "multiplechoices" => 300,
        "movedpermanently" => 301,
        "found" => 302,
        "seeother" => 303,
        "notmodified" => 304,
        "temporaryredirect" => 307,
        "permanentredirect" => 308,
        "badrequest"
        | "invalidusage"
        | "badurl"
        | "parseerror"
        | "clienterror"
        | "validationexception"
        | "missingparam"
        | "invalidparam"
        | "invalidheader"
        | "missingheader"
        | "badrequestkeyerror"
        | "suspiciousoperation" => 400,
        "unauthorized"
        | "notauthenticated"
        | "authenticationfailed"
        | "notauthorizedexception"
        | "notauthorized"
        | "invalidtoken"
        | "authenticationerror" => 401,
        "paymentrequired" => 402,
        "forbidden" | "permissiondenied" | "permissiondeniedexception" | "authorizationerror" => {
            403
        }
        "notfound" | "404" | "http404" | "filenotfound" | "notfoundexception" | "routenotfound" => {
            404
        }
        "methodnotallowed" | "methodnotsupported" | "methodnotallowedexception" => 405,
        "notacceptable" => 406,
        "requesttimeout" => 408,
        "conflict" => 409,
        "gone" => 410,
        "lengthrequired" => 411,
        "preconditionfailed" => 412,
        "requestentitytoolarge" | "payloadtoolarge" | "contenttoolarge" => 413,
        "requesturitoolong" | "uritoolong" => 414,
        "unsupportedmediatype" => 415,
        "requestedrangenotsatisfiable" | "rangenotsatisfiable" => 416,
        "expectationfailed" => 417,
        "imateapot" => 418,
        "unprocessableentity" | "unprocessablecontent" => 422,
        "locked" => 423,
        "faileddependency" => 424,
        "preconditionrequired" => 428,
        "toomanyrequests" | "throttled" | "toomanyrequestsexception" => 429,
        "requestheaderfieldstoolarge" => 431,
        "unavailableforlegalreasons" => 451,
        "internalservererror" | "servererror" | "internalserverexception" | "apiexception" => 500,
        "notimplemented" => 501,
        "badgateway" => 502,
        "serviceunavailable" | "serviceunavailableexception" => 503,
        "gatewaytimeout" => 504,
        "insufficientstorage" => 507,
        _ => return None,
    })
}

/// Names of a library that stand for a fixed value or for the request.
pub(super) fn constant(val: &Val) -> Option<Val> {
    let (pkg, name) = val.ext_name()?;
    if let Some(what) = super::request::object(pkg, &name) {
        return Some(Val::http(what));
    }
    let word = last(&name);
    if word.starts_with("HTTP_") {
        return status_named(word).map(Val::Int);
    }
    let of_status = name.starts_with("HTTPStatus.") || name.starts_with("client.");
    if matches!(pkg, "http" | "starlette" | "fastapi") && of_status {
        return status_named(word).map(Val::Int);
    }
    if pkg == "falcon" && name.starts_with("MEDIA_") {
        return Some(Val::str(match word {
            "MEDIA_JSON" => JSON,
            "MEDIA_HTML" => HTML,
            "MEDIA_TEXT" => TEXT,
            "MEDIA_XML" => "application/xml",
            "MEDIA_YAML" => "application/yaml",
            "MEDIA_MSGPACK" => "application/msgpack",
            "MEDIA_URLENCODED" => "application/x-www-form-urlencoded",
            "MEDIA_MULTIPART" => "multipart/form-data",
            "MEDIA_CSV" => "text/csv",
            "MEDIA_PARQUET" => "application/vnd.apache.parquet",
            "MEDIA_JS" => "text/javascript",
            "MEDIA_GIF" => "image/gif",
            "MEDIA_JPEG" => "image/jpeg",
            "MEDIA_PNG" => "image/png",
            _ => return None,
        }));
    }
    if pkg == "litestar" && name.contains("MediaType.") {
        return Some(Val::str(match word {
            "JSON" => JSON,
            "HTML" => HTML,
            "TEXT" => TEXT,
            "MESSAGEPACK" => "application/x-msgpack",
            _ => return None,
        }));
    }
    None
}

/// Libraries that keep the functions they are given instead of running them.
pub(super) fn keeps(pkg: &str, name: &str) -> bool {
    matches!(
        pkg,
        "functools"
            | "typing"
            | "typing_extensions"
            | "dataclasses"
            | "enum"
            | "pydantic"
            | "marshmallow"
            | "django"
            | "rest_framework"
            | "flask"
            | "fastapi"
            | "starlette"
            | "sanic"
            | "aiohttp"
            | "falcon"
            | "bottle"
            | "litestar"
            | "ninja"
            | "pyramid"
            | "tornado"
            | "click"
            | "typer"
            | "celery"
            | "pytest"
            | "abc"
            | "sqlalchemy"
            | "contextlib"
            | "atexit"
            | "signal"
            | "cornice"
            | "drf_spectacular"
            | "drf_yasg"
            | "webargs"
            | "flask_smorest"
            | "flask_restx"
            | "flask_restful"
            | "%operator"
            | "uvicorn"
            | "gunicorn"
            | "attr"
            | "attrs"
            | "msgspec"
            | "quart"
    ) || name.ends_with("Middleware")
}

/// The body of an error, by the framework that makes it.
pub(super) fn error_body(family: &str, detail: Option<Value>) -> (Option<String>, Option<Value>) {
    let one = |key: &str, schema: Value| {
        (
            Some(JSON.to_owned()),
            Some(object_schema(
                vec![(key.to_owned(), schema)],
                vec![key.to_owned()],
            )),
        )
    };
    let said = detail
        .filter(|d| !is_unknown_schema(d))
        .unwrap_or_else(string_schema);
    match family {
        "fastapi" | "drf" | "ninja" => one("detail", said),
        "restful" | "restx" => one("message", said),
        "apiflask" | "apiflask:checked" => (
            Some(JSON.to_owned()),
            Some(object_schema(
                vec![
                    ("message".to_owned(), string_schema()),
                    (
                        "detail".to_owned(),
                        if family == "apiflask" {
                            json!({"type": "object"})
                        } else {
                            // {location: {field: [messages]}}
                            let texts = json!({"type": "array", "items": {"type": "string"}});
                            let fields = json!({"type": "object", "additionalProperties": texts});
                            json!({"type": "object", "additionalProperties": fields})
                        },
                    ),
                ],
                Vec::new(),
            )),
        ),
        "sanic" => (
            Some(JSON.to_owned()),
            Some(object_schema(
                vec![
                    ("description".to_owned(), string_schema()),
                    ("status".to_owned(), json!({"type": "integer"})),
                    ("message".to_owned(), string_schema()),
                ],
                vec![
                    "description".to_owned(),
                    "status".to_owned(),
                    "message".to_owned(),
                ],
            )),
        ),
        "smorest" => (
            Some(JSON.to_owned()),
            Some(object_schema(
                vec![
                    ("code".to_owned(), json!({"type": "integer"})),
                    ("status".to_owned(), string_schema()),
                    ("message".to_owned(), string_schema()),
                    (
                        "errors".to_owned(),
                        json!({"type": "object", "additionalProperties": true}),
                    ),
                ],
                Vec::new(),
            )),
        ),
        "litestar" => (
            Some(JSON.to_owned()),
            Some(object_schema(
                vec![
                    ("status_code".to_owned(), json!({"type": "integer"})),
                    ("detail".to_owned(), string_schema()),
                    (
                        "extra".to_owned(),
                        json!({
                            "nullable": true,
                            "anyOf": [{"type": "object"}, {"type": "array", "items": {}}]
                        }),
                    ),
                ],
                vec!["status_code".to_owned(), "detail".to_owned()],
            )),
        ),
        "falcon" => (
            Some(JSON.to_owned()),
            Some(object_schema(
                vec![
                    ("title".to_owned(), string_schema()),
                    ("description".to_owned(), string_schema()),
                ],
                vec!["title".to_owned()],
            )),
        ),
        "starlette" | "aiohttp" | "pyramid" => (Some(TEXT.to_owned()), Some(string_schema())),
        "flask" | "django" | "tornado" | "bottle" => (Some(HTML.to_owned()), Some(string_schema())),
        _ => (None, Some(unknown_schema())),
    }
}

impl Py {
    /// Which form the errors of a Sanic route have: the one it is told, or the
    /// one kind of answer its function returns.
    pub fn sanic_errors(
        &self,
        options: Option<&Val>,
        func: Option<&Rc<crate::langs::script::value::Func>>,
    ) {
        let told = options
            .and_then(|o| o.entry("error_format"))
            .and_then(|f| f.as_str());
        let form = told.or_else(|| {
            let mut kinds: Vec<&str> = Vec::new();
            for back in func?.nd.all("return_statement") {
                let call = back.kids().into_iter().next().filter(|c| c.is("call"));
                let kind = match call.map(|c| c.field_text("function")).as_deref() {
                    Some("json" | "JSONResponse") => "json",
                    Some("text") => "text",
                    Some("html") => "html",
                    _ => continue,
                };
                if !kinds.contains(&kind) {
                    kinds.push(kind);
                }
            }
            (kinds.len() == 1).then(|| kinds[0].to_owned())
        });
        let mut shared = self.shared.borrow_mut();
        match form {
            Some(form) => shared.insert("local:%errors".to_owned(), Val::str(form)),
            None => shared.remove("local:%errors"),
        };
    }

    /// The body of an error Sanic makes itself (sanic/errorpages.py).
    fn sanic_error(&self) -> (Option<String>, Option<Value>) {
        let form = self
            .shared
            .borrow()
            .get("local:%errors")
            .or(self.shared.borrow().get("setting:sanic:errors"))
            .and_then(Val::as_str);
        let sends_json = self
            .records
            .borrow()
            .iter()
            .any(|r| r.bodies.iter().any(|b| b.mime == JSON));
        match form.as_deref() {
            Some("html") => (Some(HTML.to_owned()), Some(string_schema())),
            Some("json") => error_body("sanic", None),
            None | Some("auto") if sends_json => error_body("sanic", None),
            _ => (Some(TEXT.to_owned()), Some(string_schema())),
        }
    }

    /// What a text of JSON holds, when it is written in the code.
    pub fn written_json(&self, val: &Val) -> Value {
        if let Some(inner) = val.entry("%json") {
            return self.schema_of(&inner);
        }
        let parsed = val
            .as_str()
            .and_then(|t| serde_json::from_str::<Value>(&t).ok());
        parsed.map_or_else(unknown_schema, |p| shape_of(&p))
    }

    /// The arguments of an ASGI application: scope, receive, send.
    pub fn asgi_given(&self) -> super::interp::Given {
        super::interp::Given::of(vec![
            Val::http(Http::Request("starlette")),
            Val::opaque(None),
            Val::ext("%asgi", &["send"]),
        ])
    }

    /// await send({"type": "http.response.start", "status": 200, "headers": [...]})
    pub fn asgi_send(&self, given: &Given) {
        let Some(message) = given.args.first() else {
            return;
        };
        let kind = message
            .entry("type")
            .and_then(|t| t.as_str())
            .unwrap_or_default();
        match kind.as_str() {
            "http.response.start" => {
                let status = message
                    .entry("status")
                    .and_then(|s| s.as_int())
                    .unwrap_or(200);
                let mime = mime_among(
                    &message
                        .entry("headers")
                        .map(|h| h.items())
                        .unwrap_or_default(),
                );
                let schema = mime.as_ref().map(|m| {
                    if m.ends_with("json") {
                        unknown_schema()
                    } else {
                        string_schema()
                    }
                });
                self.note(|r| r.reply(Some(status), mime, schema));
            }
            "http.response.body" => {
                let body = message.entry("body").unwrap_or(Val::Nothing);
                let inner = Some(self.written_json(&body)).filter(|s| !is_unknown_schema(s));
                self.note(|r| {
                    if let (Some(reply), Some(schema)) = (r.replies.last_mut(), inner) {
                        if reply.schema.is_some() {
                            reply.unknown = is_unknown_schema(&schema);
                            reply.schema = Some(schema);
                        }
                    }
                });
            }
            _ => {}
        }
    }

    /// A response made by a function or class of a library.
    pub fn response_call(&self, pkg: &str, name: &str, given: &Given) -> Option<Val> {
        let made = self.response_made(pkg, name, given)?;
        let headers = match (pkg, last(name)) {
            ("flask" | "quart" | "werkzeug" | "apiflask", "Response") => given.get(2, "headers"),
            _ => given.name("headers"),
        };
        Some(match headers {
            Some(headers) if made.entry("%reply").is_some() => with_headers(made, &headers),
            _ => made,
        })
    }

    fn response_made(&self, pkg: &str, name: &str, given: &Given) -> Option<Val> {
        let word = last(name);
        let first = given.args.first().cloned();
        let status = |i: usize| {
            given
                .name("status_code")
                .or_else(|| given.name("status"))
                .or_else(|| given.name("code"))
                .or_else(|| given.args.get(i).cloned())
        };
        let content = || {
            first
                .clone()
                .or_else(|| given.name("content"))
                .or_else(|| given.name("data"))
                .or_else(|| given.name("body"))
        };
        Some(match (pkg, word) {
            ("flask" | "quart" | "apiflask", "jsonify") => {
                let body = match given.args.len() {
                    0 => Val::map(given.named.clone()),
                    1 => given.args[0].clone(),
                    _ => Val::list(given.args.clone()),
                };
                reply(None, JSON, Some(body))
            }
            ("flask" | "quart" | "apiflask", "make_response") => {
                let parts = if given.args.len() > 1 {
                    Val::list(given.args.clone())
                } else {
                    first.unwrap_or(Val::Nothing)
                };
                self.flask_reply(&parts)
            }
            ("flask" | "quart" | "werkzeug", "redirect") => {
                // A short page with a link
                with_status(reply(Some(302), HTML, Some(text())), status(1))
            }
            (
                "flask" | "quart" | "flask_mako" | "bottle",
                "render_template"
                | "render_template_string"
                | "template"
                | "jinja2_template"
                | "mako_template"
                | "stream_template",
            ) => reply(None, HTML, Some(text())),
            ("flask" | "quart", "send_file" | "send_from_directory")
            | ("bottle", "static_file") => {
                // send_file(path), send_from_directory(folder, path), static_file(path, root)
                let path = given.args.get(usize::from(word == "send_from_directory"));
                let named = given
                    .name("download_name")
                    .filter(|_| word != "static_file");
                file_reply(named.as_ref().or(path), given.name("mimetype"), BYTES)
            }
            ("flask" | "quart" | "werkzeug" | "apiflask", "Response") => {
                let body = first.or_else(|| given.name("response"));
                let mime = given
                    .name("mimetype")
                    .or_else(|| given.name("content_type"))
                    .or_else(|| given.args.get(3).cloned());
                with_mime(
                    with_status(reply(None, HTML, body.or_else(|| Some(text()))), status(1)),
                    mime,
                )
            }
            ("flask" | "quart", "stream_with_context") => first?,
            ("falcon", "code_to_http_status" | "get_http_status") => first?,
            ("flask_restful" | "flask_restx", "marshal") => {
                // marshal(data, fields, envelope=None)
                let table = given.get(1, "fields")?;
                let mut one = self.stated_schema(&table);
                let data = given.get(0, "data").map(|d| self.schema_of(&d));
                if data.is_some_and(|d| d.get("type") == Some(&json!("array"))) {
                    one = super::ops::each_of(&one);
                }
                if let Some(name) = given.get(2, "envelope").and_then(|e| e.as_str()) {
                    one = json!({"type": "object", "properties": {name: one}});
                }
                Val::shaped(one)
            }
            (
                "flask" | "quart" | "flask_restful" | "flask_restx" | "flask_smorest" | "werkzeug"
                | "bottle" | "sanic" | "apiflask",
                "abort",
            ) => {
                self.abort(pkg, given);
                Val::Nothing
            }
            ("bottle", "redirect") => {
                let made = with_status(reply(Some(303), HTML, Some(text())), status(1));
                self.reply_value(&made, 303);
                self.halted.set(true);
                Val::Nothing
            }
            ("bottle", "HTTPResponse") => {
                // The JSON plugin writes out a dictionary.
                let body = first.or_else(|| given.name("body"));
                let table = body
                    .as_ref()
                    .is_some_and(|b| self.schema_of(b).get("type") == Some(&json!("object")));
                with_status(
                    reply(None, if table { JSON } else { HTML }, body),
                    status(1),
                )
            }

            // Starlette and FastAPI
            ("fastapi" | "starlette", "JSONResponse" | "ORJSONResponse" | "UJSONResponse") => {
                with_status(reply(None, JSON, content()), status(1))
            }
            ("fastapi" | "starlette", "HTMLResponse") => {
                with_status(reply(None, HTML, Some(text())), status(1))
            }
            ("fastapi" | "starlette", "PlainTextResponse") => {
                with_status(reply(None, TEXT, Some(text())), status(1))
            }
            ("fastapi" | "starlette", "RedirectResponse") => {
                with_status(reply(Some(307), "", None), status(1))
            }
            ("fastapi" | "starlette", "FileResponse") => {
                let path = given.name("filename").or_else(|| given.get(0, "path"));
                with_status(
                    file_reply(path.as_ref(), given.name("media_type"), TEXT),
                    given.name("status_code"),
                )
            }
            ("fastapi" | "starlette", "StreamingResponse") => {
                let made = with_status(reply(None, BYTES, Some(bytes())), status(1));
                with_mime(made, given.name("media_type"))
            }
            ("fastapi" | "starlette", "Response") => {
                let mime = given.name("media_type").and_then(|m| m.as_str());
                let body = content().map(|b| {
                    if mime.as_deref().is_some_and(is_json) {
                        b
                    } else {
                        text_or(b)
                    }
                });
                with_status(reply(None, mime.as_deref().unwrap_or(""), body), status(1))
            }
            ("sse_starlette", "EventSourceResponse") => {
                reply(None, "text/event-stream", Some(text()))
            }

            // Django and Django REST framework
            ("django", "HttpResponse" | "StreamingHttpResponse") => {
                let body = content().map(text_or);
                let mime = given
                    .name("content_type")
                    .or_else(|| given.args.get(1).cloned());
                with_mime(
                    with_status(reply(None, HTML, body), given.name("status")),
                    mime,
                )
            }
            ("django", "JsonResponse") => {
                with_status(reply(None, JSON, content()), given.name("status"))
            }
            ("django", "HttpResponseRedirect") => reply(Some(302), "", None),
            ("django", "HttpResponsePermanentRedirect") => reply(Some(301), "", None),
            ("django", "HttpResponseNotModified") => reply(Some(304), "", None),
            ("django", "HttpResponseNotAllowed") => reply(Some(405), "", None),
            ("django", "FileResponse") => reply(None, BYTES, Some(bytes())),
            ("django", "render" | "render_to_string" | "TemplateResponse") => {
                with_status(reply(None, HTML, Some(text())), given.name("status"))
            }
            ("django", "redirect") => {
                let lasting = given.flag("permanent") == Some(true);
                reply(Some(if lasting { 301 } else { 302 }), "", None)
            }
            ("django", _) if word.starts_with("HttpResponse") => {
                let status = status_named(word.trim_start_matches("HttpResponse"))?;
                reply(
                    Some(status),
                    HTML,
                    Some(content().map_or_else(text, text_or)),
                )
            }
            ("rest_framework", "Response") => with_status(
                reply(None, JSON, content()),
                given.name("status").or_else(|| given.args.get(1).cloned()),
            ),

            // aiohttp
            ("aiohttp", "json_response") => {
                with_status(reply(None, JSON, content()), given.name("status"))
            }
            ("aiohttp", "Response" | "StreamResponse") => {
                let body = given
                    .name("text")
                    .map(|_| text())
                    .or_else(|| given.name("body").map(|_| bytes()));
                let mime = if given.name("text").is_some() {
                    TEXT
                } else {
                    BYTES
                };
                // What is written to a stream later on is not looked at.
                let body = body.or_else(|| (word == "StreamResponse").then(bytes));
                let mime = if body.is_none() { "" } else { mime };
                with_mime(
                    with_status(reply(None, mime, body), given.name("status")),
                    given.name("content_type"),
                )
            }
            ("aiohttp", "FileResponse") => file_reply(given.get(0, "path").as_ref(), None, BYTES),

            // Sanic
            ("sanic", "json" | "JSONResponse") => {
                with_status(reply(None, JSON, content()), status(1))
            }
            ("sanic", "text") => with_status(reply(None, TEXT, Some(text())), status(1)),
            ("sanic", "html" | "render") => with_status(reply(None, HTML, Some(text())), status(1)),
            ("sanic", "file" | "file_stream") => {
                let path = given.name("filename").or_else(|| given.get(0, "location"));
                with_status(
                    file_reply(path.as_ref(), given.name("mime_type"), TEXT),
                    given.name("status"),
                )
            }
            ("sanic", "raw") => {
                let made = with_status(reply(None, BYTES, Some(bytes())), given.name("status"));
                with_mime(
                    made,
                    given
                        .name("mime_type")
                        .or_else(|| given.name("content_type")),
                )
            }
            ("sanic", "empty") => with_status(reply(Some(204), "", None), status(0)),
            ("sanic", "redirect") => {
                // redirect(to, headers=None, status=302, content_type="text/html; charset=utf-8")
                let made =
                    with_status(reply(Some(302), HTML, Some(text())), given.get(2, "status"));
                with_mime(made, given.get(3, "content_type"))
            }
            ("sanic", "HTTPResponse" | "ResponseStream") => {
                let made = with_status(reply(None, "", content().map(text_or)), status(1));
                with_mime(made, given.name("content_type"))
            }

            // Litestar
            ("litestar", "ASGIResponse") => {
                let body = given.name("body").map(|b| self.written_json(&b));
                let made = with_status(
                    reply(None, JSON, body.map(Val::shaped)),
                    given.name("status_code"),
                );
                with_mime(made, given.name("media_type"))
            }
            ("litestar", "Response") => {
                let made = with_status(reply(None, JSON, content()), given.name("status_code"));
                with_mime(made, given.name("media_type"))
            }
            ("litestar", "Redirect") => {
                with_status(reply(Some(302), "", None), given.name("status_code"))
            }
            ("litestar", "File" | "Stream") => {
                with_mime(reply(None, BYTES, Some(bytes())), given.name("media_type"))
            }
            ("litestar", "Template") => reply(None, HTML, Some(text())),
            ("litestar", "ServerSentEvent") => reply(None, "text/event-stream", Some(text())),

            // Pyramid
            ("pyramid", "Response") => {
                if let Some(body) = given.name("json_body").or_else(|| given.name("json")) {
                    return Some(with_status(reply(None, JSON, Some(body)), status(1)));
                }
                let mime = given.name("content_type");
                let body = first
                    .or_else(|| given.name("body"))
                    .or_else(|| given.name("text"));
                with_mime(
                    with_status(reply(None, HTML, body.map(text_or)), given.name("status")),
                    mime,
                )
            }
            ("pyramid", "render_to_response") => match given.text(0, "renderer_name").as_deref() {
                Some("json") => reply(None, JSON, given.args.get(1).cloned()),
                Some("string") => reply(None, TEXT, Some(text())),
                _ => reply(None, HTML, Some(text())),
            },
            ("pyramid", "FileResponse" | "FileIter") => reply(None, BYTES, Some(bytes())),
            _ => return None,
        })
    }

    /// abort(404), abort(404, message='...')
    fn abort(&self, pkg: &str, given: &Given) {
        let family = match pkg {
            "flask_restful" => "restful",
            "flask_restx" => "restx",
            "flask_smorest" => "smorest",
            "bottle" => "bottle",
            "sanic" => "sanic",
            _ => self.family.get(),
        };
        let first = given.args.first().cloned().or_else(|| given.name("code"));
        self.halted.set(true);
        if self.unsure.get() == 0 {
            self.note(|r| r.ended = true);
        }
        if let Some(made) = first.as_ref().filter(|f| f.entry("%reply").is_some()) {
            self.reply_value(made, 500);
            return;
        }
        let status = first.as_ref().and_then(Val::as_int);
        let (mime, mut body) = match family {
            "sanic" => self.sanic_error(),
            "bottle" => (Some(HTML.to_owned()), Some(string_schema())),
            _ => error_body(family, None),
        };
        if matches!(family, "restful" | "restx") {
            // Every named argument becomes part of the body.
            let mut fields = Vec::new();
            for (key, val) in &given.named {
                if key != "code" {
                    fields.push((key.clone(), self.schema_of(val)));
                }
            }
            if !fields.iter().any(|(k, _)| k == "message") {
                fields.insert(0, ("message".to_owned(), string_schema()));
            }
            body = Some(object_schema(fields, vec!["message".to_owned()]));
        }
        if let Some(known) = status.and_then(|s| self.handled_status(s)) {
            self.note(|r| r.reply(status, known.0, known.1));
            return;
        }
        self.note(|r| r.reply(status, mime, body));
    }

    /// The answer an error handler gives for a status, @app.errorhandler(404).
    fn handled_status(&self, status: i64) -> Option<(Option<String>, Option<Value>)> {
        let failures = self.failures.borrow().clone();
        let handler = failures
            .iter()
            .find(|(what, _)| what.as_int() == Some(status))
            .or_else(|| {
                failures.iter().find(|(what, _)| {
                    let name = what.as_str().or_else(|| what.ext_name().map(|(_, n)| n));
                    name.is_some_and(|n| last(&n) == "HTTPException")
                })
            })
            .map(|(_, h)| h.clone())?;
        // What the exceptions of Werkzeug know of themselves.
        let words = || Val::shaped(string_schema());
        let error = Val::map(vec![
            ("%row".to_owned(), Val::Bool(true)),
            ("code".to_owned(), Val::Int(status)),
            ("name".to_owned(), words()),
            ("description".to_owned(), words()),
            // And those of Bottle.
            ("status_code".to_owned(), Val::Int(status)),
            ("status_line".to_owned(), words()),
            ("status".to_owned(), words()),
            ("body".to_owned(), words()),
        ]);
        let record = self.sub_record(|| {
            let args = match (self.family.get(), self.arity(&handler)) {
                ("pyramid", 1) => vec![Val::http(Http::Request("pyramid"))],
                ("pyramid", _) => vec![error.clone(), Val::http(Http::Request("pyramid"))],
                _ => vec![error.clone()],
            };
            let done = self.call_val(&handler, Given::of(args), None);
            let done = if done.address() == error.address() {
                reply(Some(status), HTML, Some(text()))
            } else {
                done
            };
            self.reply_value(&done, status);
        });
        let found = record.replies.into_iter().next_back()?;
        Some((found.mime, found.schema))
    }

    /// Follow code beside the one being followed, without mixing their notes.
    pub fn sub_record(&self, work: impl FnOnce()) -> crate::langs::script::record::Record {
        let method = self.method.borrow().clone();
        // An abort() before this does not end it.
        let halted = self.halted.replace(false);
        let out = self.recorded(work);
        self.halted.set(halted);
        *self.method.borrow_mut() = method;
        out
    }

    /// An exception left the code being followed.
    pub fn raised(&self, val: &Val) {
        if !self.following() {
            return;
        }
        if val.entry("%reply").is_some() {
            self.reply_value(val, 500);
            return;
        }
        if let Some(("falcon", "HTTPStatus")) = super::types::called(val)
            .as_ref()
            .map(|(p, w)| (p.as_str(), w.as_str()))
        {
            // raise falcon.HTTPStatus(falcon.HTTP_202, text="...")
            let given = val
                .as_call()
                .map_or_else(Given::default, |(_, args, named)| Given {
                    args: args.to_vec(),
                    named: named.to_vec(),
                });
            let status = given.get(0, "status").as_ref().and_then(status_of);
            let text = given
                .get(2, "text")
                .or_else(|| given.name("body"))
                .filter(|t| !t.is_nothing());
            let schema = text.as_ref().map(|t| self.written_json(t));
            self.note(|r| r.reply(status, text.map(|_| JSON.to_owned()), schema));
            return;
        }
        // A handler the code registered for this exception answers.
        if let Some(handler) = self.handler_for(val) {
            // Many handlers fail in the same way.
            let mut key = format!(
                "{} {:?} {} {:?} ",
                handler.address(),
                self.method.borrow(),
                self.family.get(),
                locals(&self.shared.borrow(), "local:"),
            );
            let mut left = 60;
            let marked = val.mark(&mut key, &mut left);
            if let Some(known) = self.answers.borrow().get(&key).filter(|_| marked) {
                self.note(|r| {
                    known
                        .iter()
                        .for_each(|k| r.reply(k.status, k.mime.clone(), k.schema.clone()))
                });
                return;
            }
            let record = self.sub_record(|| {
                let request = Val::http(Http::Request(self.request_family()));
                let args = match (self.arity(&handler), self.family.get()) {
                    (1, "pyramid") => vec![request],
                    (1, _) => vec![val.clone()],
                    (_, "pyramid") => vec![val.clone(), request],
                    _ => vec![request, val.clone()],
                };
                let done = self.call_val(&handler, Given::of(args), None);
                self.reply_value(&done, 500);
            });
            for reply in &record.replies {
                self.note(|r| r.reply(reply.status, reply.mime.clone(), reply.schema.clone()));
            }
            if marked && !record.lost {
                self.answers.borrow_mut().insert(key, record.replies);
            }
            return;
        }
        let Some((status, detail)) = self.failure(val) else {
            return;
        };
        if status.is_some_and(|s| (300..400).contains(&s)) {
            // Pyramid says in words where it leads.
            let words = self.family.get() == "pyramid" && status != Some(304);
            let (mime, schema) = if words {
                (Some(TEXT.to_owned()), Some(string_schema()))
            } else {
                (None, None)
            };
            self.note(|r| r.reply(status, mime, schema));
            return;
        }
        if let Some(known) = status.and_then(|s| self.handled_status(s)) {
            self.note(|r| r.reply(status, known.0, known.1));
            return;
        }
        let pkg = val.origin().map(|(p, _)| p.to_owned());
        let family = match pkg.as_deref() {
            Some("rest_framework") => "drf",
            Some("ninja") => "ninja",
            _ => self.family.get(),
        };
        let (mime, body) = match family {
            "sanic" => self.sanic_error(),
            "tornado" => self.tornado_error(status),
            _ => error_body(family, detail),
        };
        self.note(|r| r.reply(status, mime, body));
    }

    fn arity(&self, val: &Val) -> usize {
        match val {
            Val::Func(func) => {
                let own = usize::from(func.owner.is_some() && func.this.is_some());
                self.params_of(&func.nd).len().saturating_sub(own)
            }
            _ => 2,
        }
    }

    pub fn handler_for(&self, val: &Val) -> Option<Val> {
        let failures = self.failures.borrow();
        let class = self.class_of(val);
        for (what, handler) in failures.iter() {
            let fits = match (what, &class) {
                (Val::Class(a), Some(b)) => b.line_up().iter().any(|c| Rc::ptr_eq(c, a)),
                _ => {
                    let name = what.ext_name();
                    name.is_some() && {
                        let own = val.ext_name().or_else(|| val.as_call()?.0.ext_name());
                        name == own
                    }
                }
            };
            if fits {
                return Some(handler.clone());
            }
        }
        // A handler for the base of all web errors, or one known by name only.
        let bases = match &class {
            Some(class) => class.outside_bases(),
            None => val
                .origin()
                .map(|(p, n)| vec![(p.to_owned(), n.to_owned())])
                .unwrap_or_default(),
        };
        let named = |base: bool| {
            failures.iter().find(|(what, _)| {
                let Some(word) = what.as_str().or_else(|| what.ext_name().map(|(_, n)| n)) else {
                    return false;
                };
                let word = last(&word).to_owned();
                bases.iter().any(|(pkg, name)| {
                    if base {
                        word == "HTTPException" && is_web_exception(pkg, name)
                    } else {
                        word == last(name)
                    }
                })
            })
        };
        named(false).or_else(|| named(true)).map(|(_, h)| h.clone())
    }

    /// The status of an exception, and the type of what it says.
    pub(super) fn failure(&self, val: &Val) -> Option<(Option<i64>, Option<Value>)> {
        match val {
            Val::Inst(inst) => {
                let bases = inst.class.outside_bases();
                let web = bases.iter().any(|(p, n)| is_web_exception(p, n));
                let stated = val
                    .entry("status_code")
                    .or_else(|| val.entry("status"))
                    .or_else(|| val.entry("code"))
                    .or_else(|| inst.class.find_fixed("status_code"))
                    .or_else(|| inst.class.find_fixed("code"))
                    .and_then(|v| v.as_int())
                    .filter(|s| (100..600).contains(s));
                if !web {
                    return None;
                }
                let detail = val.entry("detail").map(|d| self.schema_of(&d));
                if let Some(status) = stated {
                    return Some((Some(status), detail));
                }
                if let Some(found) = val.entry("%base").and_then(|b| self.failure(&b)) {
                    return Some(found);
                }
                let status = bases.iter().find_map(|(_, n)| exception_status(n));
                Some((status, detail))
            }
            Val::Class(class) => {
                let made = self.instance(class, Given::default(), None);
                self.failure(&made)
            }
            Val::OneOf(all) => all.iter().find_map(|v| self.failure(v)),
            Val::Sym(_) => {
                let (of, args, named) = match val.as_call() {
                    Some((of, args, named)) => (of.clone(), args.to_vec(), named.to_vec()),
                    None => (val.clone(), Vec::new(), Vec::new()),
                };
                let (pkg, name) = of.ext_name()?;
                if !is_web_exception(pkg, &name) {
                    return None;
                }
                let word = last(&name).to_owned();
                let given = Given { args, named };
                let detail = given
                    .name("detail")
                    .or_else(|| {
                        let at = usize::from(word == "HTTPException" || word == "HttpError");
                        given.args.get(at).cloned()
                    })
                    .map(|d| self.schema_of(&d));
                let general = matches!(
                    word.as_str(),
                    "HTTPException"
                        | "HTTPError"
                        | "HttpError"
                        | "HTTPStatusError"
                        | "HTTPWebError"
                );
                if general {
                    let status = given
                        .name("status_code")
                        .or_else(|| given.name("status"))
                        .or_else(|| given.args.first().cloned());
                    let status = status.as_ref().and_then(status_of);
                    return Some((status, detail));
                }
                let stated = given.name("status_code").and_then(|s| s.as_int());
                let status = stated.or_else(|| exception_status(&word));
                Some((status, detail))
            }
            _ => None,
        }
    }

    // ----- What was returned -----

    /// The parts of a tuple Flask and its extensions take: body, status, headers.
    pub fn flask_reply(&self, val: &Val) -> Val {
        self.deeper(Val::opaque(None), || self.flask_reply_in(val))
    }

    fn flask_reply_in(&self, val: &Val) -> Val {
        if let Val::List(items) = val {
            let items = items.borrow().clone();
            let is_status = |v: &Val| {
                v.as_int().is_some_and(|s| (100..600).contains(&s))
                    || v.as_str()
                        .is_some_and(|s| s.get(..3).is_some_and(|n| n.parse::<i64>().is_ok()))
            };
            if items.len() > 1
                && items.len() < 4
                && (is_status(&items[1])
                    || items[1].is_opaque() && items.len() == 2 && !items[0].is_opaque())
            {
                let made = self.flask_reply(&items[0]);
                let status = status_of(&items[1]).map_or_else(|| Val::opaque(None), Val::Int);
                let made = with_status(copy_of(&made), Some(status));
                return match items.get(2) {
                    Some(headers) => with_headers(made, headers),
                    None => made,
                };
            }
            if items.len() == 2
                && matches!(items[1], Val::Map(_))
                && !matches!(items[0], Val::Map(_))
            {
                return with_headers(copy_of(&self.flask_reply(&items[0])), &items[1]);
            }
        }
        if val.entry("%reply").is_some() {
            return val.clone();
        }
        let json = matches!(self.family.get(), "restful" | "restx" | "smorest");
        match val {
            Val::Str(_) if !json => reply(None, HTML, Some(text())),
            Val::Nothing | Val::Null => reply(None, "", None),
            _ if val.entry("%json").is_some() && !json => reply(None, HTML, Some(text())),
            _ => reply(None, JSON, Some(val.clone())),
        }
    }

    /// Note a value as the answer.
    pub fn reply_value(&self, val: &Val, default: i64) {
        if let Val::OneOf(all) = val {
            let refuses = all
                .iter()
                .any(|v| v.as_call().is_some() && self.failure(v).is_some());
            for one in all.iter() {
                if refuses && matches!(one, Val::Null) {
                    // The way past the refusal answers without a body.
                    self.note(|r| {
                        let status = r.status.unwrap_or(default);
                        r.reply(Some(status), None, None);
                    });
                    continue;
                }
                self.reply_value(one, default);
            }
            return;
        }
        let family = self.family.get();
        let mut made = val.clone();
        match family {
            "flask" | "restful" | "restx" | "smorest" | "apiflask" => made = self.flask_reply(val),
            // return 201, {...}
            "ninja" => {
                if let Val::List(items) = val {
                    let items = items.borrow().clone();
                    if let ([Val::Int(status), body], true) = (items.as_slice(), items.len() == 2) {
                        made = reply(Some(*status), JSON, Some(body.clone()));
                    }
                }
            }
            _ => {}
        }
        if made.entry("%reply").is_none() {
            // Exceptions may be returned as answers too.
            if let Some((status, _)) = self.failure(&made) {
                let (mime, body) = match status {
                    Some(300..=399) => (None, None),
                    _ => error_body(family, None),
                };
                self.note(|r| r.reply(status, mime, body));
                return;
            }
            made = match (&made, family) {
                (Val::Nothing, _) => reply(None, "", None),
                // response.content_type = "text/plain" came before.
                (Val::Str(_) | Val::Sym(_), "bottle")
                    if self.schema_of(&made).get("type").and_then(Value::as_str)
                        == Some("string") =>
                {
                    let stated = self.records.borrow().last().and_then(|r| r.mime.clone());
                    // A text that is JSON already, and is sent as JSON
                    let json = stated.as_deref().filter(|m| is_json(m));
                    let json = json.and(made.as_str()).map(|_| self.written_json(&made));
                    let body = json
                        .filter(|j| !is_unknown_schema(j))
                        .map_or_else(text, Val::shaped);
                    reply(None, stated.as_deref().unwrap_or(HTML), Some(body))
                }
                (Val::Map(map), "bottle") if map.get("%json").is_some() => {
                    let stated = self.records.borrow().last().and_then(|r| r.mime.clone());
                    reply(None, stated.as_deref().unwrap_or(HTML), Some(made.clone()))
                }
                (Val::Str(_), "bottle" | "aiohttp" | "pyramid" | "django") => {
                    reply(None, HTML, Some(text()))
                }
                (Val::Sym(_), "django" | "aiohttp" | "sanic") => {
                    if self.schema_of(&made).get("type").is_none() {
                        reply(None, "", Some(made.clone()))
                    } else {
                        reply(None, JSON, Some(made.clone()))
                    }
                }
                _ => reply(None, JSON, Some(made.clone())),
            };
        }
        self.send(&made, default);
    }

    /// Note an answer that was put together.
    fn send(&self, made: &Val, default: i64) {
        let set = |keys: &[&str]| keys.iter().find_map(|k| made.entry(k));
        let status = match set(&["status_code", "status_int", "status", "%status"]) {
            Some(val) => status_of(&val),
            None => {
                let current = self.records.borrow().last().and_then(|r| r.status);
                Some(current.unwrap_or(default))
            }
        };
        let written = made
            .entry("headers")
            .and_then(|h| with_headers(reply(None, "", None), &h).entry("%mime"));
        let mut mime = set(&["content_type", "mimetype", "media_type"])
            .or(written)
            .or_else(|| made.entry("%mime"))
            .and_then(|m| m.as_str())
            .filter(|m| !m.is_empty())
            .map(|m| plain_mime(&m))
            .or_else(|| self.records.borrow().last().and_then(|r| r.mime.clone()));
        let body = set(&["data", "media", "body", "text", "%body"]);
        let schema = body.as_ref().map(|b| self.body_schema(b, mime.as_deref()));
        let empty = matches!(status, Some(204 | 205 | 304));
        let schema = if empty { None } else { schema };
        if schema.is_none() {
            mime = None;
        }
        self.note(|r| r.reply(status, mime, schema));
    }

    /// The schema of a body as it is sent.
    pub fn body_schema(&self, body: &Val, mime: Option<&str>) -> Value {
        if let Some(inner) = body.entry("%json") {
            return if mime.is_none_or(is_json) {
                self.schema_of(&inner)
            } else {
                string_schema()
            };
        }
        self.schema_of(body)
    }

    /// Methods of an answer.
    pub fn reply_call(&self, owner: &Val, name: &str) -> Val {
        match name {
            "get_json" | "json" => owner.entry("%body").unwrap_or(Val::Nothing),
            "make_conditional" | "to_asgi_response" => owner.clone(),
            _ => Val::Null,
        }
    }

    /// Note a value for a reply that is put together in steps, as Tornado,
    /// Falcon and Bottle do.
    pub fn amend_body(&self, val: &Val, mime: Option<&str>) {
        let mime = mime
            .map(str::to_owned)
            .or_else(|| self.records.borrow().last().and_then(|r| r.mime.clone()))
            // Falcon says JSON for every body unless it is told otherwise.
            .or_else(|| (self.family.get() == "falcon").then(|| JSON.to_owned()));
        let schema = self.body_schema(val, mime.as_deref());
        let status = self.records.borrow().last().and_then(|r| r.status);
        self.note(|r| r.amend(status, Some((mime, Some(schema)))));
    }

    /// The content type of a reply that is put together in steps.
    pub fn amend_mime(&self, mime: &str) {
        self.note(|r| {
            r.mime = Some(mime.to_owned());
            if let Some(reply) = r.open.and_then(|at| r.replies.get_mut(at)) {
                if reply.schema.is_some() {
                    reply.mime = Some(mime.to_owned());
                }
            }
        });
    }

    /// The code that a status is set to.
    pub fn amend_status(&self, val: &Val) {
        let status = status_of(val);
        self.note(|r| {
            r.status = status;
            r.status_open = status.is_none();
            r.amend(status, None);
        });
    }
}

/// The type of a value of JSON.
pub(super) fn shape_of(val: &Value) -> Value {
    match val {
        Value::Null => json!({"nullable": true}),
        Value::Bool(_) => json!({"type": "boolean"}),
        Value::Number(n) if n.is_f64() => json!({"type": "number"}),
        Value::Number(_) => json!({"type": "integer"}),
        Value::String(_) => string_schema(),
        Value::Array(items) => {
            let one = items.first().map_or_else(unknown_schema, shape_of);
            json!({"type": "array", "items": one})
        }
        Value::Object(map) => object_schema(
            map.iter().map(|(k, v)| (k.clone(), shape_of(v))).collect(),
            map.keys().cloned().collect(),
        ),
    }
}

fn copy_of(val: &Val) -> Val {
    match val {
        Val::Map(_) => Val::map(val.entries()),
        other => other.clone(),
    }
}

/// Text and bytes stay text; everything else is what it is.
fn text_or(val: Val) -> Val {
    match &val {
        Val::Map(_) if val.entry("%json").is_some() => val,
        Val::Str(_) => text(),
        _ if val.is_opaque() => text(),
        _ => val,
    }
}

pub(super) fn is_json(mime: &str) -> bool {
    mime.ends_with("/json") || mime.ends_with("+json")
}

/// 201, "201 Created", HTTPStatus.CREATED
pub(super) fn status_of(val: &Val) -> Option<i64> {
    val.as_int().or_else(|| {
        let text = val.as_str()?;
        text.get(..3)?.parse().ok()
    })
}

/// Whether an exception of a library becomes an answer.
fn is_web_exception(pkg: &str, name: &str) -> bool {
    match pkg {
        "fastapi" | "starlette" | "werkzeug" | "litestar" | "sanic" | "tornado" | "bottle"
        | "falcon" | "pyramid" | "flask_restful" | "flask_restx" => {
            name.contains("xception")
                || name.contains("HTTP")
                || name.contains("rror")
                || exception_status(name).is_some()
        }
        "aiohttp" => name.starts_with("web.HTTP") || name.contains("web_exceptions"),
        "django" => {
            name.contains("Http404")
                || name.contains("PermissionDenied")
                || name.contains("SuspiciousOperation")
                || name.contains("BadRequest")
        }
        "rest_framework" => name.starts_with("exceptions.") || name.contains("ValidationError"),
        "ninja" | "ninja_extra" => name.starts_with("errors.") || name.contains("exceptions."),
        _ => false,
    }
}

fn exception_status(name: &str) -> Option<i64> {
    let word = last(name);
    if word == "ValidationError" {
        return Some(400);
    }
    status_named(word)
        .or_else(|| status_named(word.strip_prefix("HTTP")?))
        .or_else(|| status_named(word.strip_suffix("Exception")?))
        .or_else(|| status_named(word.strip_suffix("Error")?))
}
