//! What a framework does around a handler without saying so at the route: the
//! application behind the request, code that runs when it starts, plugins of
//! Bottle, the life of a Tornado handler, and uploads that come part by part.

use std::rc::Rc;

use serde_json::{json, Value};

use super::interp::{Given, Py};
use super::login::{any, Way};
use super::ops::names_of;
use super::types::{called, last};
use crate::ast::Nd;
use crate::langs::script::graph::Flat;
use crate::langs::script::record::{string_schema, Record};
use crate::langs::script::value::{Class, Func, Http, Slot, Val};
use crate::model::{is_unknown_schema, unknown_schema, Scheme};

/// The part of an upload that is being looked at, and what gives the parts.
pub(super) const PART: &str = "%part";
pub(super) const READER: &str = "%reader";

const URLENCODED: &str = "application/x-www-form-urlencoded";
const MULTIPART: &str = "multipart/form-data";

fn binary() -> Value {
    json!({"type": "string", "format": "binary"})
}

/// The key of a value kept on an application: a text or an AppKey of aiohttp.
pub(super) fn place_key(key: &Val) -> Option<String> {
    key.as_str().or_else(|| {
        let (_, word) = called(key)?;
        let (_, args, _) = key.as_call()?;
        (word == "AppKey").then(|| args.first()?.as_str().map(|n| format!("%key:{n}")))?
    })
}

/// before_server_start, startup and so on.
pub(super) fn is_start(name: &str) -> bool {
    name.contains("start") && !name.contains("restart")
}

impl Py {
    // ----- Applications -----

    /// The application that got the request.
    pub fn own_app(&self) -> Option<Val> {
        self.shared.borrow().get("local:%app").cloned()
    }

    pub fn keep_app(&self, flat: &Flat) {
        let near = flat
            .chain
            .iter()
            .rev()
            .find(|r| r.is_app && flat.root.framework == "aiohttp");
        let app = Val::Router(Rc::clone(near.unwrap_or(&flat.root)));
        let framework = flat
            .chain
            .last()
            .map_or(flat.root.framework, |r| r.framework);
        let names: Vec<String> = match framework {
            "sanic" | "tornado" => Vec::new(),
            _ => self
                .hosts_of(flat, framework)
                .iter()
                .flatten()
                .flat_map(|h| names_of(h))
                .collect(),
        };
        let names = names
            .into_iter()
            .filter(|n| n != "server_name")
            .map(Val::str)
            .collect();
        let mut shared = self.shared.borrow_mut();
        shared.insert("local:%app".to_owned(), app);
        shared.insert("local:%host_names".to_owned(), Val::list(names));
        if let Some(handler @ (Val::Inst(_) | Val::Class(_))) = flat.route.handlers.last() {
            shared.insert("local:%resource".to_owned(), handler.clone());
        }
    }

    /// Parts of the host a handler gets like those of the path.
    pub fn host_given(&self) -> Vec<(String, Val)> {
        let names = self
            .shared
            .borrow()
            .get("local:%host_names")
            .map(|n| n.items())
            .unwrap_or_default();
        let given: Vec<(String, Val)> = names
            .iter()
            .filter_map(|n| Some((n.as_str()?, Val::shaped(string_schema()))))
            .collect();
        if let Some(Val::Map(map)) = self.shared.borrow().get("local:%params") {
            for (name, val) in &given {
                map.set(name, val.clone());
            }
        }
        given
    }

    // ----- Applications without a framework -----

    /// A function or object that is a WSGI or ASGI application itself, maybe
    /// inside WSGIContainer(..) or WSGIMiddleware(..).
    pub fn raw_app(&self, val: &Val) -> Option<Val> {
        let inner = val.as_call().and_then(|(_, args, _)| args.first().cloned());
        [Some(val.clone()), inner]
            .into_iter()
            .flatten()
            .find_map(|one| {
                let (func, own) = match &one {
                    Val::Func(func) => (Rc::clone(func), usize::from(func.owner.is_some())),
                    Val::Inst(inst) => (inst.class.find_method("__call__")?, 1),
                    _ => return None,
                };
                let names: Vec<String> = self
                    .params_of(&func.nd)
                    .into_iter()
                    .skip(own)
                    .map(|p| p.name)
                    .collect();
                let has = |word: &str| names.iter().any(|n| n.trim_start_matches('_') == word);
                let kind = match names.len() {
                    2 if has("start_response") => "wsgi",
                    3 if has("scope") && has("send") => "asgi",
                    _ => return None,
                };
                Some(Val::map(vec![
                    ("%raw_app".to_owned(), Val::str(kind)),
                    ("%app".to_owned(), one.clone()),
                ]))
            })
    }

    pub fn run_raw(&self, kind: &str, app: &Val) {
        if kind == "asgi" {
            self.call_val(app, self.asgi_given(), None);
            return;
        }
        let given = Given::of(vec![
            Val::http(Http::Request("wsgi")),
            Val::ext("%wsgi", &["start_response"]),
        ]);
        let body = self.call_val(app, given, None);
        let first = body.items().first().map(|b| self.written_json(b));
        self.note(|r| {
            if let (Some(reply), Some(schema)) = (r.replies.last_mut(), first) {
                if reply.unknown && !is_unknown_schema(&schema) {
                    reply.schema = Some(schema);
                    reply.unknown = false;
                }
            }
        });
    }

    /// Handlers that only talk over a socket, and where they are registered.
    pub fn sockets(&self) -> Vec<(Val, (String, u32))> {
        let kept = self
            .shared
            .borrow()
            .get("%sockets")
            .map(|s| s.items())
            .unwrap_or_default();
        kept.iter()
            .filter_map(|one| {
                let parts = one.items();
                let line = parts.get(2)?.as_int().and_then(|l| u32::try_from(l).ok())?;
                Some((parts.first()?.clone(), (parts.get(1)?.as_str()?, line)))
            })
            .collect()
    }

    /// An object of a middleware class of the repository, with the
    /// application it was given: Mount("/tools", app=Timed(tools)).
    pub fn wrapped_app(&self, val: &Val) -> Option<Val> {
        self.deeper(None, || self.wrapped_app_in(val))
    }

    fn wrapped_app_in(&self, val: &Val) -> Option<Val> {
        let Val::Inst(inst) = val else {
            return None;
        };
        inst.class.find_method("__call__")?;
        let props = inst.props.borrow().clone();
        // One such object may be inside another.
        let inner = props.iter().find_map(|(_, v)| {
            self.as_router(v)
                .or_else(|| self.wrapped_app(v)?.as_router())
        })?;
        self.add_use(&inner, val.clone());
        Some(Val::Router(inner))
    }

    /// start_response("200 OK", [("Content-Type", "text/plain")])
    pub fn wsgi_start(&self, given: &Given) {
        let status = given.args.first().and_then(super::replies::status_of);
        let headers = given.args.get(1).map(|h| h.items()).unwrap_or_default();
        let mime = super::replies::mime_among(&headers);
        let schema = mime.as_ref().map(|m| {
            if m.ends_with("json") {
                unknown_schema()
            } else {
                string_schema()
            }
        });
        self.note(|r| r.reply(status, mime, schema));
    }

    /// Code that runs before the first request may put things on the application.
    pub fn at_start(&self, func: &Val, app: &Val) {
        let mut shared = self.shared.borrow_mut();
        let list = shared
            .entry("startup".to_owned())
            .or_insert_with(|| Val::list(Vec::new()));
        if let Val::List(items) = list {
            items
                .borrow_mut()
                .push(Val::list(vec![func.clone(), app.clone()]));
        }
    }

    pub fn start_apps(&self) {
        let waiting = self.shared.borrow_mut().remove("startup");
        for one in waiting.map(|w| w.items()).unwrap_or_default() {
            let [Val::Func(func), app] = one
                .items()
                .as_slice()
                .to_owned()
                .try_into()
                .unwrap_or([Val::Nothing, Val::Nothing])
            else {
                continue;
            };
            let takes = self.params_of(&func.nd).len();
            let args = if takes == 0 { Vec::new() } else { vec![app] };
            self.entry(&func.nd, || {
                self.call_func(&func, Given::of(args), None, None)
            });
        }
    }

    /// app.on_startup.append(connect), app.routes.append(Route(...))
    pub fn grow_app(&self, owner: &Val, name: &str, given: &Given) -> Option<Val> {
        if self.following() || !matches!(name, "append" | "insert" | "extend") {
            return None;
        }
        let (of, what) = owner.as_member()?;
        let router = of.as_router()?;
        let item = given.args.get(usize::from(name == "insert"))?;
        let items = if name == "extend" {
            item.items()
        } else {
            vec![item.clone()]
        };
        match (router.framework, what) {
            ("starlette" | "fastapi", "routes") => {
                for one in &items {
                    self.add_entry(&router, one);
                }
            }
            ("litestar", _) => self.litestar_grow(&router, what, &items),
            ("aiohttp", "on_startup" | "cleanup_ctx") => {
                for one in &items {
                    self.at_start(one, of);
                }
            }
            _ => return None,
        }
        self.registered(None);
        Some(Val::Null)
    }

    /// Error handlers of the parts of the application a route is in, nearest first.
    pub fn near_failures(&self, flat: &Flat) -> Vec<(Val, Val)> {
        let mut out = Vec::new();
        let mut inside = false;
        for (at, router) in flat.chain.iter().enumerate().rev() {
            // Its routes went over to the application around it.
            let gone = at > 0
                && flat.mounts.get(at - 1).is_some_and(|m| {
                    m.options
                        .as_ref()
                        .is_some_and(|o| o.entry("%moved").is_some())
                });
            if gone {
                continue;
            }
            let own = router
                .prop("%failures")
                .map(|l| l.items())
                .unwrap_or_default();
            for pair in own {
                if let [what, handler] = pair.items().as_slice() {
                    // An application answers for the web errors of its own routes;
                    // others go on to the one around it.
                    if !inside || matches!(what, Val::Class(_)) {
                        out.push((what.clone(), handler.clone()));
                    }
                }
            }
            if router.is_app {
                if router.framework == "bottle" {
                    break;
                }
                inside = true;
            }
        }
        out
    }

    /// The place of an entry in a table of routes.
    pub fn keep_line(&self, made: &Val, nd: &Nd) {
        let kids = nd.kids();
        if (2..=4).contains(&kids.len()) {
            // The value is kept too, so that its address stays its own.
            let line = Val::list(vec![
                made.clone(),
                Val::str(&nd.f.rel),
                Val::Int(i64::from(nd.line())),
            ]);
            self.shared
                .borrow_mut()
                .insert(format!("tuple:{}", made.address()), line);
        }
    }

    pub fn line_of(&self, made: &Val) -> Option<(String, u32)> {
        if !matches!(made, Val::List(_)) {
            return None;
        }
        let kept = self
            .shared
            .borrow()
            .get(&format!("tuple:{}", made.address()))
            .cloned()?
            .items();
        Some((
            kept.get(1)?.as_str()?,
            u32::try_from(kept.get(2)?.as_int()?).ok()?,
        ))
    }

    /// An object that is an ASGI application itself, with its __call__.
    pub fn asgi_object(&self, val: &Val) -> Option<(Val, Rc<Func>)> {
        let class = self.class_of(val)?;
        if !self.verbs_of(&class).is_empty() {
            return None;
        }
        let func = class.find_method("__call__")?;
        let names: Vec<String> = self
            .params_of(&func.nd)
            .into_iter()
            .map(|p| p.name)
            .collect();
        let raw = names.len() == 4
            && names.iter().any(|n| n == "scope")
            && names.iter().any(|n| n == "send");
        let owner = match val {
            Val::Inst(_) => val.clone(),
            _ => self.stand_in(&class),
        };
        raw.then_some((owner, func))
    }

    // ----- Uploads part by part -----

    /// if part.name == "photo"
    pub fn part_named(&self, one: &Val, other: &Val) {
        let Some((of, "name")) = one.as_member() else {
            return;
        };
        if !matches!(of.as_http(), Some(Http::Field(Slot::Form, key)) if key == PART) {
            return;
        }
        let sure = self.shared.borrow().contains_key("local:%assert");
        for name in other.items().iter().filter_map(Val::as_str) {
            self.note(|r| {
                r.read(Slot::Form, &name, unknown_schema(), sure);
                r.parts = true;
                r.body_whole = false;
            });
            self.shared
                .borrow_mut()
                .insert("local:%part".to_owned(), Val::str(&name));
        }
    }

    /// What is taken from a part tells whether it is a file.
    pub fn part_use(&self, word: &str) -> Val {
        let now = self
            .shared
            .borrow()
            .get("local:%part")
            .and_then(Val::as_str);
        let (kind, surely) = match word {
            "filename" | "secure_filename" | "read_chunk" | "stream" | "file" | "iter_chunked" => {
                (Some(binary()), true)
            }
            "read" | "data" | "get_data" => (Some(binary()), false),
            "text" | "get_text" => (Some(string_schema()), false),
            _ => (None, false),
        };
        if let (Some(name), Some(kind)) = (&now, kind) {
            self.note(|r| {
                let open = r.reads.iter().any(|x| {
                    x.slot == Slot::Form
                        && x.name == *name
                        && (surely || is_unknown_schema(&x.schema))
                });
                if open {
                    r.refine(Slot::Form, name, kind);
                }
            });
        }
        match word {
            "filename" | "secure_filename" | "text" | "get_text" | "content_type" => {
                Val::shaped(string_schema())
            }
            "read" | "data" | "get_data" | "read_chunk" => Val::shaped(binary()),
            _ => Val::opaque(None),
        }
    }

    /// A field of a form that is used the way only files are.
    pub fn file_by_use(&self, slot: Slot, key: &str, word: &str) {
        let holds_files = matches!(
            self.family.get(),
            "starlette" | "fastapi" | "litestar" | "aiohttp"
        );
        let as_file = matches!(
            word,
            "filename" | "content_type" | "file" | "read" | "seek" | "size"
        );
        if slot == Slot::Form && holds_files && as_file {
            self.note(|r| r.refine(slot, key, binary()));
        }
    }

    /// Whether this is the content type of the request, also (.. or "").
    pub fn is_content_type(&self, val: &Val) -> bool {
        let kept = self
            .shared
            .borrow()
            .get("local:%content_type")
            .map(Val::address);
        kept.is_some_and(|k| match val {
            Val::OneOf(all) => all.iter().any(|v| v.address() == k),
            _ => val.address() == k,
        })
    }

    /// if req.content_type == "application/x-www-form-urlencoded"
    pub fn asked_mime(&self, one: &Val, other: &Val) {
        if !self.is_content_type(one) {
            return;
        }
        let mut names = self
            .shared
            .borrow()
            .get("local:%mimes")
            .map(|m| m.items())
            .unwrap_or_default();
        names.extend(other.items().into_iter().filter(|o| o.as_str().is_some()));
        self.shared
            .borrow_mut()
            .insert("local:%mimes".to_owned(), Val::list(names));
    }

    /// The one kind of body a handler lets through is the kind it takes.
    pub fn settle_mime(&self, record: &mut Record) {
        let mut names: Vec<String> = Vec::new();
        for name in self
            .shared
            .borrow()
            .get("local:%mimes")
            .map(|m| m.items())
            .unwrap_or_default()
        {
            let name = name.as_str().unwrap_or_default();
            if !names.contains(&name) {
                names.push(name);
            }
        }
        let is_form = |n: &String| n.starts_with(URLENCODED) || URLENCODED.contains(n.as_str());
        let is_json = |n: &String| n.ends_with("json");
        if names.len() == 2 && names.iter().any(is_form) && names.iter().any(is_json) {
            // Either of the two is taken.
            let more: Vec<_> = record
                .reads
                .iter()
                .filter(|r| r.slot == Slot::Body)
                .cloned()
                .collect();
            record.reads.extend(more.into_iter().map(|mut read| {
                read.slot = Slot::Form;
                read
            }));
            record.form_whole |= record.body_whole;
            return;
        }
        let [only] = names.as_slice() else { return };
        let form = URLENCODED.contains(only.as_str()) || only.starts_with(URLENCODED);
        let parts = MULTIPART.contains(only.as_str()) || only.starts_with(MULTIPART);
        if only.is_empty() || !form && !parts {
            return;
        }
        for read in record.reads.iter_mut().filter(|r| r.slot == Slot::Body) {
            read.slot = Slot::Form;
        }
        record.form_whole |= std::mem::take(&mut record.body_whole);
        record.parts |= parts;
    }

    // ----- Tornado -----

    fn tornado_owner(&self) -> Option<(Val, Rc<Class>)> {
        let owner = self.shared.borrow().get("local:%owner").cloned()?;
        let class = self.class_of(&owner)?;
        Some((owner, class))
    }

    /// initialize() gets the third part of the route.
    pub fn tornado_made(&self, owner: &Val, class: &Rc<Class>, options: Option<&Val>) {
        if let Some(func) = class.find_method("initialize") {
            let named = options
                .and_then(|o| o.entry("%init"))
                .map(|i| i.entries())
                .unwrap_or_default();
            self.apart(|| {
                self.call_func(
                    &func,
                    Given {
                        args: Vec::new(),
                        named,
                    },
                    Some(owner.clone()),
                    None,
                )
            });
        }
    }

    pub fn tornado_headers(&self, owner: &Val, class: &Rc<Class>) {
        if let Some(func) = class.find_method("set_default_headers") {
            self.call_func(&func, Given::default(), Some(owner.clone()), None);
        }
    }

    /// The answer to an error: what write_error() of the handler makes of it.
    pub fn tornado_error(&self, status: Option<i64>) -> (Option<String>, Option<Value>) {
        let plain = super::replies::error_body("tornado", None);
        let Some((owner, class)) = self.tornado_owner() else {
            return plain;
        };
        let Some(func) = class.find_method("write_error") else {
            return plain;
        };
        if self
            .shared
            .borrow_mut()
            .insert("local:%failing".to_owned(), Val::Null)
            .is_some()
        {
            return plain;
        }
        let given = Given {
            args: vec![status.map_or_else(|| Val::shaped(json!({"type": "integer"})), Val::Int)],
            named: vec![("exc_info".to_owned(), Val::opaque(None))],
        };
        let record = self.sub_record(|| {
            self.tornado_headers(&owner, &class);
            self.call_func(&func, given, Some(owner.clone()), None);
        });
        self.shared.borrow_mut().remove("local:%failing");
        let made = record
            .replies
            .into_iter()
            .rev()
            .find(|r| r.schema.is_some());
        made.map_or(plain, |r| (r.mime, r.schema))
    }

    /// What get_current_user() takes the user from.
    pub fn tornado_user(&self, owner: &Val, class: &Rc<Class>) -> Vec<Scheme> {
        let Some(func) = class.find_method("get_current_user") else {
            return Vec::new();
        };
        let record = self.sub_record(|| {
            self.call_func(&func, Given::default(), Some(owner.clone()), None);
        });
        if !record.schemes.is_empty() {
            return record.schemes;
        }
        record
            .reads
            .into_iter()
            .filter_map(|r| match r.slot {
                Slot::Cookie => Some(Scheme::Cookie(r.name)),
                Slot::Header => Some(Scheme::Header(r.name)),
                Slot::Query => Some(Scheme::Query(r.name)),
                _ => None,
            })
            .collect()
    }

    /// @tornado.web.authenticated
    pub fn tornado_login(&self, way: &mut Way) {
        let found = self
            .tornado_owner()
            .map(|(o, c)| self.tornado_user(&o, &c))
            .unwrap_or_default();
        if found.is_empty() {
            way.need_user();
        } else {
            way.add(any(&found, false));
        }
        if matches!(self.method_now().as_deref(), Some("GET" | "HEAD")) {
            let page = self
                .own_app()
                .and_then(|a| a.as_router()?.option("login_url"));
            if page.is_some() {
                way.record.reply(Some(302), None, None);
            }
        } else {
            let (mime, body) = self.tornado_error(Some(403));
            way.record.reply(Some(403), mime, body);
        }
    }

    // ----- Bottle -----

    /// Plugins wrap the routes of the application they are installed on.
    pub fn bottle_plugins(&self, flat: &Flat, way: &mut Way) {
        let end = flat.chain.len().saturating_sub(1);
        for (i, router) in flat.chain.iter().enumerate() {
            let options = if i == end {
                flat.route.options.clone()
            } else {
                // An application below a prefix is one route of the one above.
                let below = flat.mounts.get(i).and_then(|m| m.path.as_ref().ok());
                if below.is_none_or(|p| p.is_empty() || p.ends_with('/')) {
                    continue;
                }
                None
            };
            let skip = options.as_ref().and_then(|o| o.entry("skip"));
            if skip.as_ref().and_then(Val::as_bool) == Some(true) {
                continue;
            }
            let skip = skip.map(|s| s.items()).unwrap_or_default();
            for plugin in router
                .prop("%plugins")
                .map(|p| p.items())
                .unwrap_or_default()
            {
                let name = self
                    .class_of(&plugin)
                    .and_then(|c| c.find_fixed("name"))
                    .and_then(|n| n.as_str());
                let left_out = skip.iter().any(|s| {
                    s.address() == plugin.address()
                        || s.as_str().is_some() && s.as_str() == name
                        || matches!((s, &plugin), (Val::Class(a), Val::Inst(b)) if Rc::ptr_eq(a, &b.class))
                });
                if !left_out {
                    self.bottle_plugin(&plugin, options.as_ref(), way);
                }
            }
        }
    }

    pub fn bottle_plugin(&self, plugin: &Val, options: Option<&Val>, way: &mut Way) {
        let class = match plugin {
            Val::Inst(inst) => Some(Rc::clone(&inst.class)),
            _ => None,
        };
        let Some(apply) = class.and_then(|c| c.find_method("apply")) else {
            self.pass_decorator(plugin, None, way);
            return;
        };
        let own = ["path", "method", "callback", "name", "apply", "skip"];
        let config = options.map(|o| o.entries()).unwrap_or_default();
        let config = config
            .into_iter()
            .filter(|(k, _)| !own.contains(&k.as_str()))
            .collect();
        let route = Val::map(vec![
            ("%row".to_owned(), Val::Bool(true)),
            ("config".to_owned(), Val::map(config)),
            ("callback".to_owned(), Val::http(Http::Next)),
            (
                "method".to_owned(),
                self.method_now().map_or(Val::Nothing, Val::str),
            ),
        ]);
        let made = self.apart(|| {
            let given = Given::of(vec![Val::http(Http::Next), route]);
            self.call_func(&apply, given, Some(plugin.clone()), None)
        });
        // The handler itself comes back when the plugin leaves the route alone.
        if let Val::Func(wrapper) = made {
            self.pass_func(&wrapper, &Given::default(), true, way);
        }
    }

    // ----- Falcon -----

    /// re.compile(r"/files/(?P<name>.+)") or the same as text.
    pub fn sink_pattern(&self, prefix: &Val) -> Option<String> {
        if let Some(text) = self.text_of(prefix) {
            return text.contains(['(', '[', '\\', '+', '*']).then_some(text);
        }
        let (of, args, _) = prefix.as_call()?;
        let (pkg, name) = of.ext_name()?;
        (matches!(pkg, "re" | "regex") && last(&name) == "compile")
            .then(|| args.first()?.as_str())?
    }
}
