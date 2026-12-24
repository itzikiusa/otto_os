//! NancyFX: a module adds its routes in its constructor.

use std::rc::Rc;

use serde_json::json;

use super::http::*;
use crate::langs::oo::annotated::object_params;
use crate::langs::oo::answers::{answers, body_schema, Style};
use crate::langs::oo::common::*;
use crate::langs::oo::eval::{Args, CallIn, Frame, Sym, Target, Val, Vm};
use crate::langs::oo::handler::{
    add_reply, empty, mime_named, with_body, BINARY, HTML, JSON, TEXT,
};
use crate::langs::oo::ir::*;
use crate::langs::oo::room::spent;
use crate::langs::oo::routes::{text, Dialect, Guard, Login, Origin, Web};
use crate::langs::oo::status::status_of;
use crate::model::{Place, Reply, Scheme};

const NAME: &str = "nancy";
const PARENTS: &[&str] = &["NancyModule", "LegacyNancyModule"];

const PAGE: Style = Style {
    status: 200,
    text: TEXT,
    nothing: None,
    absent: None,
};
/// Text returned from a route of the first version, `Get["/x"] = ...`.
const OLD_PAGE: Style = Style {
    status: 200,
    text: HTML,
    nothing: None,
    absent: None,
};

pub(crate) struct Nancy;

/// A path of Nancy as a plain template: `{name?default}`, `{name*}`,
/// `{name:range(1, 9)}` and `(?<name>\d+)`.
fn nancy_path(raw: &str) -> String {
    if spent() {
        return raw.to_owned();
    }
    let raw = raw.trim_start_matches('^').trim_end_matches('$');
    let chars: Vec<char> = raw.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < chars.len() {
        let rest: String = chars[i..].iter().take(3).collect();
        if chars[i] == '{' {
            let end = chars[i..]
                .iter()
                .position(|c| *c == '}')
                .map_or(chars.len(), |e| i + e);
            let inner: String = chars[i + 1..end].iter().collect();
            let name: String = inner
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            let optional = inner[name.len()..].starts_with('?');
            out.push('{');
            out.push_str(&name);
            if optional {
                out.push('?');
            }
            out.push('}');
            i = end + 1;
        } else if chars[i] == '(' {
            let mut depth = 0;
            let start = i;
            while i < chars.len() {
                match chars[i] {
                    '(' => depth += 1,
                    ')' => depth -= 1,
                    _ => {}
                }
                i += 1;
                if depth == 0 {
                    break;
                }
            }
            let group: String = chars[start..i].iter().collect();
            if rest == "(?<" {
                let name = group[3..].split('>').next().unwrap_or("");
                out.push('{');
                out.push_str(name);
                out.push('}');
            } else {
                // A group that only holds others: `^(?:(?<id>\d+))$`.
                let inner = group.trim_start_matches("(?:").trim_start_matches('(');
                let inner = inner.strip_suffix(')').unwrap_or(inner);
                out.push_str(&nancy_path(inner));
            }
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

fn is_module(vm: &Vm<'_>, val: &Val) -> bool {
    matches!(val, Val::Obj(o) if vm.prog.ancestor(&o.class, PARENTS).is_some())
}

/// `this.RequiresAuthentication()` and its relatives.
fn asks_login(name: &str) -> bool {
    matches!(
        name,
        "RequiresAuthentication"
            | "RequiresClaims"
            | "RequiresAnyClaim"
            | "RequiresValidatedClaims"
            | "RequiresRoles"
            | "RequiresMSOwinAuthentication"
    )
}

impl Dialect for Nancy {
    fn packages(&self) -> &[&str] {
        &["Nancy"]
    }

    fn triggers(&self) -> &[&str] {
        &[
            "StatelessAuthentication",
            "FormsAuthentication",
            "BasicAuthentication",
            "EnableBasicAuthentication",
            "TokenAuthentication",
        ]
    }

    fn starts(&self, w: &mut Web<'_>, vm: &Vm<'_>, class: &Rc<Class>) -> bool {
        if vm.prog.ancestor(class, PARENTS).is_none() {
            return false;
        }
        let node = w.node(NAME, Origin::Made);
        w.scope.push(node);
        vm.make(w, class);
        w.scope.pop();
        true
    }

    fn based(&self, w: &mut Web<'_>, _vm: &Vm<'_>, frame: &Frame, parent: &Type, args: &Args) {
        if !PARENTS.contains(&parent.simple()) {
            return;
        }
        let Some(node) = w.scope.last().copied() else {
            return;
        };
        match args.first() {
            Some((_, Val::Str(path))) => w.nodes[node].prefix = nancy_path(path),
            None | Some((_, Val::Null)) => {}
            Some(_) => {
                let line = frame.scope.class.as_ref().map_or(0, |c| c.line);
                w.unknown_front(node, &frame.file(), line, "base(...)");
            }
        }
    }

    fn index(&self, w: &mut Web<'_>, _vm: &Vm<'_>, recv: &Val, at: &[Val]) -> Option<Val> {
        w.now()?;
        // `View["index", model]`
        match recv {
            Val::Sym(s) if s.name == "View" && !s.is_call => Some(Val::Sym(Rc::new(Sym {
                name: "View".to_owned(),
                recv: None,
                args: at.iter().map(|v| (None, v.clone())).collect(),
                types: Vec::new(),
                is_call: true,
                line: s.line,
            }))),
            _ => None,
        }
    }

    fn infix(
        &self,
        w: &mut Web<'_>,
        vm: &Vm<'_>,
        _frame: &Frame,
        (left, op, right): (&Val, &str, &Val),
        _line: u32,
    ) -> Option<Val> {
        // `Before += ctx => ...`
        let Val::Sym(s) = left else { return None };
        if s.name != "Before" || !matches!(op, "+=" | "+") || !right.is_fn() {
            return None;
        }
        let node = w.scope.last().copied()?;
        before(w, vm, node, right);
        Some(left.clone())
    }

    fn set(
        &self,
        w: &mut Web<'_>,
        vm: &Vm<'_>,
        frame: &Frame,
        to: &Target,
        val: &Val,
        line: u32,
    ) -> bool {
        match to {
            // `Get["/x"] = _ => ...`
            Target::Index(Val::Sym(s), at) => {
                let Some(method) = verb(&s.name).filter(|_| s.recv.is_none() || is_this(vm, s))
                else {
                    return false;
                };
                let Some(node) = w.scope.last().copied().filter(|_| w.reads.is_empty()) else {
                    return false;
                };
                let spot = Spot { frame, node, line };
                add(w, vm, spot, (method, at.first()), val, OLD_PAGE);
                true
            }
            _ => false,
        }
    }

    fn call(&self, w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
        let this = frame.this.iter().rev().find(|v| is_module(vm, v));
        let on_module = match c.recv {
            Some(v) => is_module(vm, v),
            None => this.is_some(),
        };
        if on_module {
            if asks_login(c.name) {
                match w.now() {
                    Some(now) => now.notes.push(LOGIN.to_owned()),
                    None => {
                        let node = *w.scope.last()?;
                        w.guard(node, Guard::login(Login::Need(Vec::new())));
                    }
                }
                return Some(Val::Null);
            }
            if matches!(c.name, "Bind" | "BindAndValidate" | "BindTo") && w.now().is_some() {
                let ty = c.given_type().or_else(|| vm.type_of(c.arg(0)?))?;
                let known = format!("{BOUND}{}", ty.name);
                w.now()?.notes.push(known);
                return Some(w.typed_body(JSON, &ty, true));
            }
            // `Get("/x", args => ...)`
            let method = verb(c.name).filter(|_| w.reads.is_empty() && c.args.len() > 1);
            if let (Some(method), Some(node)) = (method, w.scope.last().copied()) {
                let own = this.is_some_and(|v| match v {
                    Val::Obj(o) => vm.prog.find_method(&o.ty, c.name, c.args.len()).is_some(),
                    _ => false,
                });
                if own {
                    return None;
                }
                let path = c.named("path").or_else(|| c.arg(0));
                let handler = c
                    .named("action")
                    .or_else(|| c.args.iter().map(|(_, v)| v).find(|v| v.is_fn()))?;
                let spot = Spot {
                    frame,
                    node,
                    line: c.line,
                };
                add(w, vm, spot, (method, path), handler, PAGE);
                return Some(Val::Null);
            }
        }
        // `Before.AddItemToStartOfPipeline(ctx => ...)`
        if c.name.starts_with("AddItemTo") {
            let Some(Val::Sym(s)) = c.recv else {
                return None;
            };
            if s.name == "Before" {
                if let Some(node) = w.scope.last().copied() {
                    before(w, vm, node, c.arg(0)?);
                }
            }
            return Some(Val::Null);
        }
        scheme(w, vm, c)
    }
}

const LOGIN: &str = "nancy:login";
const BOUND: &str = "nancy:bound:";

fn is_this(vm: &Vm<'_>, s: &Sym) -> bool {
    s.recv.as_ref().is_some_and(|v| is_module(vm, v))
}

/// The login a bootstrapper sets up.
fn scheme(w: &mut Web<'_>, vm: &Vm<'_>, c: &CallIn<'_>) -> Option<Val> {
    let owner = match c.recv {
        Some(Val::Sym(s)) => s.name.as_str(),
        Some(Val::Type(t)) => t.simple(),
        _ => "",
    };
    let found = match (owner, c.name) {
        (_, "EnableBasicAuthentication") | ("BasicAuthentication", "Enable") => Scheme::Basic,
        ("FormsAuthentication", "Enable") => Scheme::Cookie("_ncfa".to_owned()),
        ("TokenAuthentication", "Enable") => Scheme::Header("Authorization".to_owned()),
        ("StatelessAuthentication", "Enable") => {
            // `new StatelessAuthenticationConfiguration(ctx => ...)` reads the key.
            let given = c.args.iter().find_map(|(_, v)| match v {
                Val::Sym(s) => s.args.iter().map(|(_, v)| v).find(|v| v.is_fn()),
                _ => None,
            });
            let args = vec![(None, Val::Host(CTX, 0))];
            let (reading, _) = w.handle(vm, given?, None, args);
            if reading.words.contains("bearer") {
                Scheme::Bearer
            } else if let Some(key) = reading.keys.first() {
                key.clone()
            } else {
                let p = reading.params.first()?;
                match p.place {
                    Place::Query => Scheme::Query(p.name.clone()),
                    Place::Cookie => Scheme::Cookie(p.name.clone()),
                    _ => Scheme::Header(p.name.clone()),
                }
            }
        }
        _ => return None,
    };
    if !w.schemes.contains(&found) {
        w.schemes.push(found);
    }
    Some(Val::Null)
}

/// Code that runs before the routes of a module and may answer itself.
fn before(w: &mut Web<'_>, vm: &Vm<'_>, node: usize, f: &Val) {
    let (mut ran, val) = w.handle(vm, f, None, vec![(None, Val::Host(CTX, 0))]);
    for reply in replies(w, vm, &val, PAGE) {
        ran.answer(reply);
    }
    ran.replies.retain(|r| r.status.is_some_and(|s| s >= 300));
    let guard = Guard::read(ran, None);
    if guard.matters() {
        w.guard(node, guard);
    }
}

fn add(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    spot: Spot<'_>,
    (method, path): (&str, Option<&Val>),
    handler: &Val,
    page: Style,
) {
    let Some(Val::Str(raw)) = path else {
        let reason = "The path of this route is worked out at run time.";
        w.need(&spot.frame.file(), spot.line, method, reason);
        return;
    };
    let args = vec![(None, Val::Host(PARAMS, 1)), (None, Val::Unknown)];
    let (mut ran, val) = w.handle(vm, handler, None, args);
    for reply in replies(w, vm, &val, page) {
        ran.answer(reply);
    }
    ran.finish(None);
    let mut login = None;
    let mut bound = Vec::new();
    ran.notes.retain(|n| {
        if n == LOGIN {
            login = Some(Login::Need(Vec::new()));
        }
        if let Some(ty) = n.strip_prefix(BOUND) {
            bound.push(Type::plain(ty));
        }
        !n.starts_with("nancy:")
    });
    if matches!(method, "GET" | "HEAD" | "DELETE") && !bound.is_empty() {
        // Without a body the model is filled from the address.
        ran.bodies.clear();
        for ty in &bound {
            object_params(w, vm, &mut ran, ty, Some(Place::Query));
        }
    }
    let plain = nancy_path(raw);
    let names = crate::langs::oo::common::path_names(&plain);
    ran.params.retain(|p| {
        p.place != Place::Query || !names.iter().any(|n| n.eq_ignore_ascii_case(&p.name))
    });
    add_constrained(w, &mut ran, raw);
    register(w, spot, (method, &plain), handler, ran, login);
}

/// The replies a returned value stands for: a number is a status, text is a
/// page, anything else is a model.
fn replies(w: &Web<'_>, vm: &Vm<'_>, val: &Val, page: Style) -> Vec<Reply> {
    let mut out: Vec<Reply> = Vec::new();
    for v in val.each() {
        let list = match &v {
            Val::Int(n) if (100..600).contains(n) => vec![empty(*n)],
            Val::Sym(s) if !s.is_call => status_of(&v).map(empty).into_iter().collect(),
            Val::Sym(_) => chain(w, vm, &v).unwrap_or_else(|| answers(&w.schemas, vm, &v, page)),
            Val::Null | Val::Unknown => Vec::new(),
            _ => answers(&w.schemas, vm, &v, page),
        };
        for reply in list {
            add_reply(&mut out, reply);
        }
    }
    // Nancy writes a page, or its data, for these two when they have no body.
    let bare: Vec<i64> = out
        .iter()
        .filter(|r| r.mime.is_none())
        .filter_map(|r| r.status)
        .filter(|s| matches!(s, 404 | 500))
        .collect();
    for status in bare {
        out.retain(|r| r.status != Some(status) || r.mime.is_some());
        out.push(with_body(Some(status), HTML, text()));
        let fields = [
            ("statusCode", json!({"type": "integer"})),
            ("message", text()),
        ];
        let mut fields: Vec<_> = fields.map(|(n, s)| (n.to_owned(), s)).into();
        fields.push(("details".to_owned(), text()));
        let data = crate::model::object_schema(fields, Vec::new());
        out.push(with_body(Some(status), JSON, data));
    }
    if out.is_empty() && !matches!(val, Val::Null) {
        out.push(crate::langs::oo::handler::untold(Some(200)));
    }
    out
}

/// `Response.AsJson(x).WithStatusCode(201)`, `Negotiate.WithModel(x)`.
fn chain(w: &Web<'_>, vm: &Vm<'_>, val: &Val) -> Option<Vec<Reply>> {
    let mut status = None;
    let mut mime = None;
    let mut body = None;
    let mut known = false;
    let mut at = val.clone();
    while let Val::Sym(s) = at {
        let arg = |i: usize| s.args.get(i).map(|(_, v)| v);
        let own = arg(1).and_then(status_of);
        let binary = || serde_json::json!({"type": "string", "format": "binary"});
        let made = match s.name.as_str() {
            "AsJson" | "WithModel" => arg(0).map(|v| (body_schema(&w.schemas, vm, v).0, JSON)),
            "AsXml" => arg(0).map(|v| (body_schema(&w.schemas, vm, v).0, "application/xml")),
            "AsText" => Some((text(), TEXT)),
            "AsFile" | "AsImage" | "FromStream" | "FromByteArray" => Some((binary(), BINARY)),
            "WithView" | "View" => Some((text(), HTML)),
            _ => None,
        };
        match s.name.as_str() {
            "WithStatusCode" => status = status.or_else(|| arg(0).and_then(status_of)),
            "WithContentType" => {
                mime = mime.or_else(|| arg(0).and_then(Val::word).and_then(|m| mime_named(&m)));
            }
            "AsRedirect" => {
                known = true;
                status = status.or(Some(303));
            }
            "Negotiate" => known = true,
            _ => {}
        }
        if made.is_some() {
            known = true;
            // A model and a view are two forms of one answer; the model says more.
            if body.is_none() || s.name == "WithModel" {
                body = made;
            }
            status = status.or(own.filter(|_| s.name.starts_with("As")));
        }
        match &s.recv {
            Some(next) => at = next.clone(),
            None => break,
        }
    }
    if !known {
        return None;
    }
    let status = status.unwrap_or(200);
    Some(vec![match body {
        Some((schema, own)) => with_body(Some(status), mime.as_deref().unwrap_or(own), schema),
        None => empty(status),
    }])
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::langs::oo::testing::*;

    #[test]
    fn paths_of_every_kind() {
        for (raw, want) in [
            ("/a/{id:int}", "/a/{id}"),
            ("/a/{name?unknown}", "/a/{name?}"),
            ("/f/{path*}", "/f/{path}"),
            (r"/y/(?<year>[\d]{4})/x", "/y/{year}/x"),
        ] {
            assert_eq!(nancy_path(raw), want, "{raw}");
        }
    }

    #[test]
    fn modules_of_both_versions() {
        let api = dotnet(&[
            (
                "OldModule.cs",
                r#"
using Nancy;
using Nancy.ModelBinding;
using Nancy.Security;
public class Lamp { public int Id { get; set; } }

public class OldModule : NancyModule
{
    public OldModule() : base("/lamps")
    {
        this.RequiresAuthentication();
        Get["/{id:int}"] = args => {
            if (args.id == 0) return HttpStatusCode.NotFound;
            return Response.AsJson(new Lamp());
        };
        Post["/"] = _ => {
            var lamp = this.Bind<Lamp>();
            return Negotiate.WithModel(lamp).WithStatusCode(HttpStatusCode.Created);
        };
    }
}
"#,
            ),
            (
                "NewModule.cs",
                r#"
using Nancy;
public sealed class NewModule : NancyModule
{
    public NewModule()
    {
        Before += ctx => {
            if (Clock.Closed) return HttpStatusCode.Gone;
            return null;
        };
        Get("/", _ => View["index"]);
        Delete("/shades/{name}", args => 204);
    }
}
public class Boot : DefaultNancyBootstrapper
{
    protected override void RequestStartup(TinyIoCContainer c, IPipelines pipelines, NancyContext ctx)
    {
        pipelines.EnableBasicAuthentication(new BasicAuthenticationConfiguration(null, "x"));
    }
}
"#,
            ),
        ]);
        assert_eq!(
            api.lines(),
            [
                "DELETE /shades/{name}",
                "GET /",
                "GET /lamps/{id}",
                "POST /lamps"
            ]
        );
        let one = api.op("GET /lamps/{id}");
        assert_eq!(params(one), ["path id integer!"]);
        assert_eq!(
            statuses(one),
            [
                "200 application/json Lamp",
                "404 text/html string",
                "404 application/json object"
            ]
        );
        assert_eq!(auth(one), "basic");
        let add = api.op("POST /lamps");
        assert_eq!(body(add), "application/json Lamp!");
        assert_eq!(statuses(add), ["201 application/json Lamp"]);
        assert_eq!(statuses(api.op("DELETE /shades/{name}")), ["204", "410"]);
        assert_eq!(statuses(api.op("GET /")), ["200 text/html string", "410"]);
    }
}
