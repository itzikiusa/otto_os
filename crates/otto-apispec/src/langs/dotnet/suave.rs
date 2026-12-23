//! Suave: a web part is a function, and `>=>` runs one after the other.

use super::fsharp::*;
use crate::langs::oo::common::verb;
use crate::langs::oo::eval::{CallIn, Frame, Val, Vm};
use crate::langs::oo::handler::{empty, mime_named, untold, with_body, HTML, TEXT};
use crate::langs::oo::ir::Type;
use crate::langs::oo::room::spent;
use crate::langs::oo::routes::{text, Dialect, Origin, Web};
use crate::model::{unknown_schema, Place, Scheme};

const NAME: &str = "suave";
/// The request a `request (fun r -> ...)` part reads.
const REQUEST: &str = "suave.request";

pub(crate) struct Suave;

fn uses(frame: &Frame) -> bool {
    let unit = &frame.scope.unit;
    unit.is_fsharp() && unit.imports_from("Suave")
}

/// The status a word such as `NOT_FOUND` sends.
fn status(name: &str) -> Option<i64> {
    Some(match name {
        "OK" => 200,
        "CREATED" => 201,
        "ACCEPTED" => 202,
        "NO_CONTENT" => 204,
        "MOVED_PERMANENTLY" => 301,
        "FOUND" | "redirect" => 302,
        "NOT_MODIFIED" => 304,
        "BAD_REQUEST" => 400,
        "UNAUTHORIZED" => 401,
        "FORBIDDEN" => 403,
        "NOT_FOUND" => 404,
        "METHOD_NOT_ALLOWED" => 405,
        "NOT_ACCEPTABLE" => 406,
        "CONFLICT" => 409,
        "GONE" => 410,
        "UNSUPPORTED_MEDIA_TYPE" => 415,
        "UNPROCESSABLE_ENTITY" => 422,
        "TOO_MANY_REQUESTS" => 429,
        "INTERNAL_ERROR" => 500,
        "NOT_IMPLEMENTED" => 501,
        "BAD_GATEWAY" => 502,
        "SERVICE_UNAVAILABLE" => 503,
        "GATEWAY_TIMEOUT" => 504,
        _ => return None,
    })
}

/// How this reader calls a function of the library, by its module and name.
fn known(owner: &str, name: &str) -> Option<String> {
    let ours = matches!(
        owner,
        "" | "Suave"
            | "Filters"
            | "Successful"
            | "Redirection"
            | "RequestErrors"
            | "ServerErrors"
            | "Writers"
            | "Authentication"
            | "WebPart"
            | "Http"
            | "Intermediate"
    );
    let is_method = verb(name) == Some(name);
    let word = match name {
        "path" | "pathCi" | "pathScan" | "pathScanCi" => {
            return ours.then(|| format!("route {name}"))
        }
        "pathStarts"
        | "pathStartsCi"
        | "pathRegex"
        | "choose"
        | "request"
        | "context"
        | "setMimeType"
        | "authenticateBasic"
        | "authenticateBasicAsync"
        | "warbler" => name,
        _ if is_method || status(name).is_some() => name,
        _ => return None,
    };
    ours.then(|| word.to_owned())
}

impl Dialect for Suave {
    fn packages(&self) -> &[&str] {
        &["Suave"]
    }

    fn triggers(&self) -> &[&str] {
        &["startWebServer", "startWebServerAsync"]
    }

    fn infix(
        &self,
        w: &mut Web<'_>,
        _vm: &Vm<'_>,
        frame: &Frame,
        (left, op, right): (&Val, &str, &Val),
        line: u32,
    ) -> Option<Val> {
        let joins = op == ">=>" && uses(frame);
        joins.then(|| part(w, frame, line, "compose", vec![left.clone(), right.clone()]))
    }

    fn call(&self, w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
        if let Some(Val::Host(REQUEST, _)) = c.recv {
            return request(w, c);
        }
        if !uses(frame) {
            return None;
        }
        if c.recv.is_none() && c.name.starts_with("startWebServer") {
            let Some(app) = c.arg(1) else {
                return Some(waiting(c));
            };
            let node = w.node(NAME, Origin::Made);
            let walk = Walk { vm, frame, node };
            walk.go(w, vec![app.clone()], State::default());
            return Some(Val::Null);
        }
        let name = known(owner_of(c.recv)?, c.name)?;
        // The rest of these take their handler later, or the request.
        let needed =
            usize::from(name.starts_with("route pathScan") || name.starts_with("authenticate")) + 1;
        if c.args.len() < needed {
            return Some(waiting(c));
        }
        let args = c.args.iter().take(needed).map(|(_, v)| v.clone()).collect();
        Some(part(w, frame, c.line, &name, args))
    }

    fn member(&self, w: &mut Web<'_>, _vm: &Vm<'_>, recv: &Val, name: &str) -> Option<Val> {
        match (recv, name) {
            (Val::Host(REQUEST, _), "rawForm") => Some(w.raw_body()),
            (Val::Host(REQUEST, _), "request") => Some(recv.clone()),
            _ => None,
        }
    }
}

/// `r.queryParam "x"` and its relatives.
fn request(w: &mut Web<'_>, c: &CallIn<'_>) -> Option<Val> {
    let place = match c.name {
        "queryParam" | "queryParamOpt" => Place::Query,
        "header" => Place::Header,
        "formData" => {
            if let (Some(Val::Str(name)), Some(now)) = (c.arg(0), w.now()) {
                now.form_field(name, text(), false);
            }
            return Some(Val::Typed(Type::plain("String")));
        }
        _ => return None,
    };
    Some(w.value(place, c.arg(0), None, false))
}

/// What the parts before this one have decided.
#[derive(Clone, Default)]
struct State {
    path: Option<String>,
    types: Vec<(String, &'static str)>,
    method: Option<String>,
    /// Matches many paths at once.
    loose: Option<String>,
    file: String,
    line: u32,
    /// What runs once the path and method fit.
    rest: Vec<Val>,
}

struct Walk<'a, 'v> {
    vm: &'a Vm<'v>,
    frame: &'a Frame,
    node: usize,
}

impl Walk<'_, '_> {
    /// Follow a chain; its next part is the last of `todo`.
    fn go(&self, w: &mut Web<'_>, mut todo: Vec<Val>, mut st: State) {
        if spent() {
            return;
        }
        while let Some(val) = todo.pop() {
            if let Val::Any(list) = &val {
                for one in list {
                    let mut todo = todo.clone();
                    todo.push(one.clone());
                    self.go(w, todo, st.clone());
                }
                return;
            }
            let Some(p) = view(w, &val, known) else {
                st.rest.push(val);
                continue;
            };
            match p.name.as_str() {
                "compose" => {
                    todo.push(p.arg(1));
                    todo.push(p.arg(0));
                }
                "choose" => {
                    let Val::List(list) = p.arg(0) else {
                        let reason = "The list of routes is worked out at run time.";
                        w.need(&p.file, p.line, "choose", reason);
                        return;
                    };
                    for one in list {
                        let mut todo = todo.clone();
                        todo.push(one);
                        self.go(w, todo, st.clone());
                    }
                    return;
                }
                "pathStarts" | "pathStartsCi" | "pathRegex" => {
                    st.loose = Some(p.arg(0).word().unwrap_or_default());
                    (st.file, st.line) = (p.file, p.line);
                }
                name if name.starts_with("route ") => {
                    reached(w, &val);
                    let Val::Str(raw) = p.arg(0) else {
                        let reason = "The path of this route is worked out at run time.";
                        w.need(&p.file, p.line, "path", reason);
                        return;
                    };
                    let handler = p.args.get(1);
                    let count = formatted(&raw).len() - 1;
                    let names = handler
                        .and_then(|h| names_for(h, count))
                        .unwrap_or_default();
                    let (path, types) = if handler.is_some() {
                        slots(&raw, &names)
                    } else {
                        (raw, Vec::new())
                    };
                    if let Some(h) = handler {
                        let args = values_for(h, &types);
                        let made = self.vm.give(w, self.frame, h, args);
                        todo.push(made);
                    }
                    (st.path, st.types) = (Some(path), types);
                    (st.file, st.line) = (p.file, p.line);
                }
                name if verb(name) == Some(name) => st.method = Some(name.to_owned()),
                _ => st.rest.push(val),
            }
        }
        self.end(w, st);
    }

    fn end(&self, w: &mut Web<'_>, st: State) {
        let Some(path) = &st.path else {
            // Without a path it is the answer when nothing else fits.
            if let Some(loose) = &st.loose {
                let reason = "This part answers every path that fits a pattern.";
                w.need(&st.file, st.line, loose, reason);
            }
            return;
        };
        let method = st.method.clone().unwrap_or_else(|| "ANY".to_owned());
        let own = frame_in(self.vm, self.frame, &st.file);
        let handler = st.rest.last().cloned().unwrap_or(Val::Unknown);
        add(
            w,
            (&own, self.node, st.line),
            (&[method], path),
            &handler,
            &mut |w, _| {
                collect(w, self.vm, &st.types, |w| {
                    let mut mime = None;
                    for one in &st.rest {
                        if let Some(p) = view(w, one, known).filter(|p| p.name == "setMimeType") {
                            mime = p.arg(0).word().and_then(|m| mime_named(&m));
                        }
                    }
                    for one in &st.rest {
                        self.run(w, one, mime.as_deref());
                    }
                })
            },
        );
    }

    /// Run one part for the request that is being read.
    fn run(&self, w: &mut Web<'_>, val: &Val, mime: Option<&str>) {
        if spent() {
            return;
        }
        if let Val::Any(list) = val {
            ways(w, list, |w, one| self.run(w, one, mime));
            return;
        }
        let Some(p) = view(w, val, known) else {
            if let (Some(now), false) = (w.now(), matches!(val, Val::Null)) {
                now.answer(untold(None));
            }
            return;
        };
        match p.name.as_str() {
            "compose" => {
                let second = view(w, &p.arg(1), known).filter(|p| p.name == "setMimeType");
                let own = second
                    .and_then(|p| p.arg(0).word())
                    .and_then(|m| mime_named(&m));
                let mime = own.as_deref().or(mime);
                self.run(w, &p.arg(0), mime);
                self.run(w, &p.arg(1), mime);
            }
            "choose" => ways(w, &p.arg(0).items(), |w, one| self.run(w, one, mime)),
            "request" | "context" | "warbler" => {
                let args = plain(vec![Val::Host(REQUEST, 0)]);
                let made = self.vm.give(w, self.frame, &p.arg(0), args);
                self.run(w, &made, mime);
            }
            name if name.starts_with("authenticate") => {
                if !w.schemes.contains(&Scheme::Basic) {
                    w.schemes.push(Scheme::Basic);
                }
                need_login(w, None);
                self.run(w, &p.arg(1), mime);
            }
            name => {
                let Some(status) = status(name) else { return };
                let reply = match mime {
                    _ if status == 204 || (300..400).contains(&status) => empty(status),
                    None => with_body(Some(status), HTML, text()),
                    Some(m) if m.starts_with("text/") || m == TEXT => {
                        with_body(Some(status), m, text())
                    }
                    // The text holds a value of some type nobody states here.
                    Some(m) => with_body(Some(status), m, unknown_schema()),
                };
                if let Some(now) = w.now() {
                    now.answer(reply);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::langs::oo::testing::*;

    #[test]
    fn parts_are_followed_from_the_server() {
        let api = dotnet(&[(
            "Program.fs",
            r#"module Program

open Suave
open Suave.Filters
open Suave.Operators
open Suave.Successful
open Suave.RequestErrors

let greet = request (fun r ->
    match r.queryParam "name" with
    | Choice1Of2 name -> OK name
    | Choice2Of2 _ -> BAD_REQUEST "who?")

let boat (id: int) = OK (string id)

let app =
    choose [
        GET >=> choose [
            path "/greet" >=> greet
            pathScan "/boats/%d" boat
        ]
        path "/boats" >=> choose [
            POST >=> CREATED "new"
            DELETE >=> NO_CONTENT
        ]
        NOT_FOUND "nothing here"
    ]

startWebServer defaultConfig app
"#,
        )]);
        assert_eq!(
            api.lines(),
            [
                "DELETE /boats",
                "GET /boats/{id}",
                "GET /greet",
                "POST /boats"
            ]
        );
        let greet = api.op("GET /greet");
        assert_eq!(params(greet), ["query name string"]);
        assert_eq!(
            statuses(greet),
            ["200 text/html string", "400 text/html string"]
        );
        assert_eq!(params(api.op("GET /boats/{id}")), ["path id integer!"]);
        assert_eq!(statuses(api.op("DELETE /boats")), ["204"]);
        assert_eq!(statuses(api.op("POST /boats")), ["201 text/html string"]);
    }
}
