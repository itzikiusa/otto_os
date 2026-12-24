//! Turns a registered route into operations.

use std::rc::Rc;

use serde_json::{json, Value};

use super::interp::{bound, Given, Kind, Py};
use super::login::Way;
use super::params::{is_unset, Declared};
use super::paths::{self, Dialect, Form};
use super::routers::is_static;
use super::types::{docstring, last, named};
use crate::langs::script::graph::{
    flatten_cut, join_plain, join_slash, join_trim, Flat, Router, Rules,
};
use crate::langs::script::op_path;
use crate::langs::script::record::{merge_replies, string_schema, Record};
use crate::langs::script::value::{Class, Func, Http, Slot, Val};
use crate::model::{is_unknown_schema, unknown_schema, Auth, Op, Param, Place, Reply, Request};

/// Headers every client sends; OpenAPI does not take some of them as parameters.
const COMMON_HEADERS: &[&str] = &[
    "accept",
    "authorization",
    "content-type",
    "content-length",
    "cookie",
    "host",
    "user-agent",
    "origin",
    "referer",
    "connection",
    "accept-encoding",
    "accept-language",
    "cache-control",
    "x-forwarded-for",
    "x-forwarded-proto",
    "x-forwarded-host",
    "x-real-ip",
    "forwarded",
    "te",
    "upgrade",
    "if-none-match",
    "if-modified-since",
];

/// What is stated about an operation besides its request and replies.
#[derive(Default, Clone)]
pub(super) struct Info {
    pub framework: String,
    pub file: String,
    pub line: u32,
    pub handler: String,
    pub operation_id: Option<String>,
    pub tags: Vec<String>,
    pub summary: Option<String>,
    pub description: Option<String>,
    pub deprecated: bool,
    /// Replies the code declares.
    pub replies: Vec<Reply>,
    /// A login the documentation in the code states.
    pub security: Option<Auth>,
    pub notes: Vec<String>,
    /// The type of the answer, when the framework converts what is returned.
    pub model: Option<Value>,
    /// Whatever a handler returns is turned into the model.
    pub converts: bool,
    /// A list gets the model for each of its items.
    pub per_item: bool,
    /// Status of an answer that states none.
    pub status: i64,
}

impl Info {
    pub fn say(&mut self, key: &str, val: &Val) {
        match key {
            "tags" => {
                for tag in val.items().iter().filter_map(Val::as_str) {
                    if !self.tags.contains(&tag) {
                        self.tags.push(tag);
                    }
                }
            }
            "summary" => self.summary = val.as_str().or(self.summary.take()),
            "description" => self.description = val.as_str().or(self.description.take()),
            "operation_id" | "operationId" => {
                self.operation_id = val.as_str().or(self.operation_id.take())
            }
            "deprecated" => self.deprecated |= val.as_bool() == Some(true),
            _ => {}
        }
    }

    /// Declare an answer; the first one for a status counts.
    pub fn reply(&mut self, status: Option<i64>, mime: Option<&str>, schema: Option<Value>) {
        let same = |r: &Reply| mime.is_none() || r.mime.is_none() || r.mime.as_deref() == mime;
        if self.replies.iter().any(|r| r.status == status && same(r)) {
            return;
        }
        let schema = schema.filter(|_| !matches!(status, Some(204 | 205 | 304)));
        self.replies.push(Reply {
            status,
            mime: mime.map(str::to_owned).filter(|_| schema.is_some()),
            unknown: schema.as_ref().is_some_and(is_unknown_schema),
            schema,
        });
    }
}

/// How handlers of a framework are run and answered for.
pub(super) fn family_of(framework: &str) -> &'static str {
    match framework {
        "fastapi" => "fastapi",
        "starlette" => "starlette",
        "flask" => "flask",
        "flask-restful" => "restful",
        "flask-restx" => "restx",
        "flask-smorest" => "smorest",
        "apiflask" => "apiflask",
        "django" => "django",
        "drf" => "drf",
        "django-ninja" => "ninja",
        "aiohttp" => "aiohttp",
        "tornado" => "tornado",
        "sanic" => "sanic",
        "falcon" => "falcon",
        "bottle" => "bottle",
        "litestar" => "litestar",
        "pyramid" => "pyramid",
        _ => "generic",
    }
}

/// The parameters of a template, in order.
pub(super) fn names_of(path: &str) -> Vec<String> {
    let mut out = Vec::new();
    for piece in path.split('{').skip(1) {
        if let Some((name, _)) = piece.split_once('}') {
            // {name:path} is not converted yet
            let name = name.split(':').next().unwrap_or(name);
            if !out.iter().any(|n| n == name) {
                out.push(name.to_owned());
            }
        }
    }
    out
}

/// An empty side adds nothing, otherwise one slash is in between.
fn join_group(base: &str, path: &str) -> String {
    if path.is_empty() {
        return base.to_owned();
    }
    if base.is_empty() {
        return path.to_owned();
    }
    format!(
        "{}/{}",
        base.trim_end_matches('/'),
        path.trim_start_matches('/')
    )
}

/// Sanic: of two slashes that meet one stays.
fn join_sanic(base: &str, path: &str) -> String {
    let base = if path.starts_with('/') {
        base.strip_suffix('/').unwrap_or(base)
    } else {
        base
    };
    format!("{base}{path}")
}

pub(super) fn rules_of(framework: &str) -> Rules {
    let join = match framework {
        "flask" | "flask-restful" | "flask-restx" | "flask-smorest" | "apiflask" | "bottle" => {
            join_group
        }
        "litestar" => join_trim,
        "sanic" => join_sanic,
        "generic" | "pyramid" => join_slash,
        _ => join_plain,
    };
    Rules {
        ordered: false,
        join,
    }
}

fn dialect(framework: &str) -> Dialect {
    match framework {
        "flask" | "flask-restful" | "flask-restx" | "flask-smorest" | "apiflask" => Dialect::Angle,
        "aiohttp" | "pyramid" => Dialect::BracesRegex,
        "sanic" => Dialect::Sanic,
        "bottle" => Dialect::Bottle,
        "tornado" => Dialect::Regex,
        "django-ninja" => Dialect::Ninja,
        _ => Dialect::Braces,
    }
}

/// The spelling of the angle brackets decides for a library that is not known.
fn guessed(path: &str) -> Dialect {
    if path.contains('<') {
        Dialect::Angle
    } else {
        Dialect::BracesRegex
    }
}

impl Py {
    pub fn routes_of(&self, root: &Rc<Router>) -> Vec<Op> {
        let (flats, cut) = flatten_cut(root, &rules_of(root.framework));
        for router in cut {
            self.look_at(
                &router.file,
                router.line,
                router.framework,
                crate::langs::script::INSIDE_ITSELF,
            );
        }
        flats.iter().flat_map(|f| self.describe(f)).collect()
    }

    /// Forget what the code of the last operation left behind.
    fn fresh(&self) {
        self.shared
            .borrow_mut()
            .retain(|k, _| !k.starts_with("local:"));
        self.halted.set(false);
    }

    pub fn describe(&self, flat: &Flat) -> Vec<Op> {
        let route = &flat.route;
        let mut framework = if route.generic {
            "generic"
        } else {
            flat.chain
                .last()
                .map_or(flat.root.framework, |r| r.framework)
        };
        if framework == "django"
            && route
                .options
                .as_ref()
                .and_then(|o| o.entry("%drf"))
                .and_then(|d| d.as_bool())
                == Some(true)
        {
            framework = "drf";
        }
        let look = |reason: &str, path: &str| {
            let methods = route.methods.join(",");
            self.look_at(
                &route.file,
                route.line,
                &format!("{methods} {path}"),
                reason,
            );
        };
        let path = match &flat.path {
            Ok(path) => path.clone(),
            Err(code) => {
                look("The path is only known at run time.", code);
                return Vec::new();
            }
        };
        let raws = if framework == "sanic" {
            sanic_paths(flat, &self.sanic_types(&path, route.handlers.last()))
        } else if framework == "django-ninja" {
            vec![path.replace("//", "/")]
        } else {
            vec![path]
        };
        let mut out = Vec::new();
        for path in raws {
            let pattern = route
                .options
                .as_ref()
                .and_then(|o| o.entry("%regex"))
                .is_some();
            let kind = match route.generic {
                _ if pattern => Dialect::Regex,
                true => guessed(&path),
                false => dialect(framework),
            };
            let names = self.handler_names(route.handlers.last());
            let mut forms = match paths::forms(kind, &path, &names) {
                Ok(forms) => forms,
                Err(reason) => {
                    look(&reason, &path);
                    continue;
                }
            };
            let tables = flat
                .mounts
                .iter()
                .filter_map(|m| m.options.as_ref()?.entry("%types"))
                .chain(route.options.as_ref().and_then(|o| o.entry("%types")));
            let types: Vec<(String, Value)> = tables
                .flat_map(|t| t.entries())
                .map(|(name, val)| (name, self.schema_of(&val)))
                .collect();
            for form in &mut forms {
                for (name, schema) in &types {
                    if form.path.contains(&format!("{{{name}}}"))
                        && !form.types.iter().any(|(n, _)| n == name)
                    {
                        form.types.push((name.clone(), schema.clone()));
                    }
                }
                if !form.path.starts_with('/') {
                    form.path.insert(0, '/');
                }
            }
            let family = match framework {
                "flask-restful" | "flask-restx" | "flask-smorest" | "apiflask" => "flask",
                "fastapi" => "starlette",
                other => other,
            };
            let remarks = self.own_converters(family, kind, &path, &mut forms);
            let hosts = self.hosts_of(flat, framework);
            for method in &route.methods {
                let ops = self.one(flat, framework, method, &forms);
                self.settle_stores();
                for host in &hosts {
                    out.extend(ops.iter().cloned().map(|mut op| {
                        op.notes.extend(remarks.iter().cloned());
                        op.host.clone_from(host);
                        op
                    }));
                }
            }
        }
        out
    }

    /// A parameter without a type takes the one its function declares.
    fn sanic_types(&self, path: &str, handler: Option<&Val>) -> String {
        let Some(Val::Func(func)) = handler else {
            return path.to_owned();
        };
        let params = self.params_of(&func.nd);
        path.split('/')
            .map(|part| {
                let name = part.strip_prefix('<').and_then(|p| p.strip_suffix('>'));
                let ty = name
                    .filter(|n| !n.contains(':'))
                    .and_then(|n| params.iter().find(|p| p.name == n))
                    .and_then(|p| p.ty.as_ref());
                match (name, ty.map(|t| last(t.text()).to_lowercase())) {
                    (Some(name), Some(ty))
                        if matches!(ty.as_str(), "str" | "int" | "float" | "uuid") =>
                    {
                        format!("<{name}:{ty}>")
                    }
                    _ => part.to_owned(),
                }
            })
            .collect::<Vec<_>>()
            .join("/")
    }

    /// Names a Tornado or Django handler gives to groups without one.
    fn handler_names(&self, handler: Option<&Val>) -> Vec<String> {
        if handler.is_some_and(is_static) {
            return vec!["path".to_owned()];
        }
        let func = match handler {
            Some(Val::Func(func)) => Some(Rc::clone(func)),
            Some(Val::Class(class)) => self.verbs_of(class).into_iter().next().map(|(_, f)| f),
            _ => None,
        };
        func.map(|f| {
            self.params_of(&f.nd)
                .into_iter()
                .filter(|p| p.kind == Kind::Plain && p.name != "self" && p.name != "request")
                .map(|p| p.name)
                .collect()
        })
        .unwrap_or_default()
    }

    fn one(&self, flat: &Flat, framework: &'static str, method: &str, forms: &[Form]) -> Vec<Op> {
        let route = &flat.route;
        let family = family_of(framework);
        self.fresh();
        self.family.set(family);
        *self.method.borrow_mut() = Some(method.to_owned());
        let mut info = Info {
            framework: match framework {
                "drf" => "django-rest-framework".to_owned(),
                other => other.to_owned(),
            },
            file: route.file.clone(),
            line: route.line,
            status: 200,
            ..Info::default()
        };
        if route.conditional {
            info.notes
                .push("Only registered under a condition that is decided at run time.".to_owned());
        }
        for form in forms {
            self.default_notes(&form.path, &mut info);
        }
        let mut way = Way {
            session: self.session_cookie(framework),
            ..Way::default()
        };
        self.keep_app(flat);
        for name in flat
            .mounts
            .iter()
            .filter_map(|m| m.options.as_ref()?.entry("%texts"))
            .flat_map(|t| t.items())
        {
            self.collect("local:%texts", name);
        }
        for val in &flat.before {
            self.pass_global(val, &mut way);
        }
        if family == "bottle" {
            self.bottle_plugins(flat, &mut way);
        }
        if matches!(flat.root.framework, "flask" | "apiflask") {
            let routers = self.routers.borrow().clone();
            for router in routers {
                for hook in router
                    .prop("%app_hooks")
                    .map(|h| h.items())
                    .unwrap_or_default()
                {
                    self.pass_global(&hook, &mut way);
                }
            }
        }
        // What answers failures here goes before what does so everywhere.
        let failures = self.failures.borrow().clone();
        let mut near = self.near_failures(flat);
        near.extend(failures.iter().cloned());
        self.failures.replace(near);
        if framework == "flask-smorest" {
            // The library documents an answer for every other error.
            let (mime, body) = super::replies::error_body("smorest", None);
            info.reply(None, mime.as_deref(), body);
        }
        let handler = route.handlers.last().cloned().unwrap_or(Val::Nothing);
        let handler = match self.endpoint_view(flat).filter(|_| handler.is_nothing()) {
            Some(view) => view,
            None => handler,
        };
        let form = forms.last().cloned().unwrap_or(Form {
            path: "/".to_owned(),
            types: Vec::new(),
            patterns: Vec::new(),
            turned: Vec::new(),
        });
        let mut record = if is_static(&handler) {
            info.notes.push("Serves files.".to_owned());
            let mut record: Record = std::mem::take(&mut way.record);
            record.denies = false;
            record.replies.clear();
            record.reply(
                Some(200),
                Some("application/octet-stream".to_owned()),
                Some(json!({"type": "string", "format": "binary"})),
            );
            // A file that is not there is asked for once more with a slash.
            if family == "pyramid" && self.shared.borrow().contains_key("pyramid:slash") {
                record.reply(
                    Some(307),
                    Some("text/plain".to_owned()),
                    Some(string_schema()),
                );
            }
            record
        } else {
            match family {
                "fastapi" => self.fastapi_op(flat, &handler, &form, &mut way, &mut info),
                "litestar" => self.litestar_op(flat, &handler, method, &form, &mut way, &mut info),
                "ninja" => self.ninja_op(flat, &handler, &form, &mut way, &mut info),
                "pyramid" => self.pyramid_op(flat, &handler, &form, &mut way, &mut info),
                _ => self.plain_op(flat, &handler, method, family, &form, &mut way, &mut info),
            }
        };
        self.failures.replace(failures);
        self.settle_mime(&mut record);
        if record.methods.len() > 1 && method == "ANY" {
            info.notes.push(format!(
                "The handler tells these methods apart: {}.",
                record.methods.join(", ")
            ));
        }
        if family == "restx" && info.security.is_none() {
            // Api(security=...) is for everything below it.
            let of_api = flat
                .chain
                .iter()
                .filter_map(|r| r.option("security"))
                .next_back();
            info.security = of_api.map(|s| self.named_logins(&s));
        }
        if family == "falcon" {
            self.falcon_forms(&mut record);
        }
        let mut ops = self.assemble(method, family, forms, record, &way, info);
        if family == "drf" {
            self.drf_parsed(&handler, &mut ops);
        }
        ops
    }

    /// Settings with a default in the code that are part of a path.
    fn default_notes(&self, path: &str, info: &mut Info) {
        for (text, name) in self.defaults.borrow().iter() {
            let part = text.trim_matches('/');
            if !part.is_empty() && path.split('/').any(|s| s == part)
                || part.contains('/') && path.contains(part)
            {
                let note = format!("Part of the path comes from {name}; its default is used.");
                if !info.notes.contains(&note) {
                    info.notes.push(note);
                }
            }
        }
    }

    // ----- Following a handler -----

    /// Take what the hooks showed as the start for the handler.
    pub fn start(way: &mut Way, declared: Record) -> (Record, Vec<Reply>) {
        let mut start = declared;
        let mut before = std::mem::take(&mut way.record);
        let early = std::mem::take(&mut before.replies);
        before.denies = false;
        before.session = false;
        before.user_set = false;
        before.schemes.clear();
        start.absorb(before);
        start.denies = false;
        start.session = false;
        (start, early)
    }

    /// Follow a handler. The work is told whether it could be entered.
    pub fn enter(
        &self,
        way: &mut Way,
        declared: Record,
        info: &mut Info,
        work: impl FnOnce() -> bool,
    ) -> Record {
        let (start, early) = Self::start(way, declared);
        let mut found = false;
        let mut record = self.recorded(|| {
            self.note(|r| {
                *r = start;
                r.replies.clear();
            });
            found = work();
        });
        if !found {
            info.notes
                .push("The handler could not be followed.".to_owned());
        }
        if !record.status_open {
            // Put together in steps, and no step set the status.
            for reply in &mut record.replies {
                reply.status = reply.status.or(Some(info.status));
            }
        }
        if let (Some(model), true) = (&info.model, info.converts) {
            let mut some = false;
            for reply in &mut record.replies {
                let good = reply.status.is_none_or(|s| (200..300).contains(&s));
                if good
                    && (reply.schema.is_some() || reply.mime.is_none())
                    && reply.status != Some(204)
                {
                    let many = reply
                        .schema
                        .as_ref()
                        .is_some_and(|s| s.get("type") == Some(&json!("array")));
                    let model = &if info.per_item && many {
                        each_of(model)
                    } else {
                        model.clone()
                    };
                    reply.schema = Some(model.clone());
                    reply.mime = Some("application/json".to_owned());
                    reply.unknown = is_unknown_schema(model);
                    some = true;
                }
            }
            if !some {
                info.reply(
                    Some(info.status),
                    Some("application/json"),
                    Some(model.clone()),
                );
            }
        }
        way.at_handler = true;
        way.refused = record.replies.iter().any(|r| r.status == Some(401));
        let replies = record.replies.clone();
        let mut keep = record.clone();
        keep.replies.clear();
        way.follow(keep, "", true);
        let mut done = std::mem::take(&mut way.record);
        done.replies = early;
        done.replies.extend(replies);
        done.lost |= !found;
        done.methods = record.methods;
        done.body_optional = record.body_optional;
        done.open = None;
        if !found {
            done.replies.retain(|r| r.status.is_some_and(|s| s >= 400));
        }
        done
    }

    /// The value a handler returned.
    pub fn returned(&self, val: &Val, status: i64) {
        let val = &self.through_wrappers(val);
        let sent = self
            .records
            .borrow()
            .last()
            .is_some_and(|r| r.replies.iter().any(|x| x.status.is_none_or(|s| s < 400)));
        if val.is_nothing() {
            let raised = self
                .records
                .borrow()
                .last()
                .is_some_and(|r| !r.replies.is_empty());
            let ended = raised && self.records.borrow().last().is_some_and(|r| r.ended);
            // Only errors were seen: the way out without one is not known.
            if !sent
                && !ended
                && (!raised || matches!(self.family.get(), "tornado" | "falcon" | "bottle"))
            {
                self.note(|r| {
                    let status = r.status.unwrap_or(status);
                    r.reply(Some(status), None, None);
                });
            }
            return;
        }
        if sent && val.is_opaque() {
            return;
        }
        self.reply_value(val, status);
    }

    /// Values for the parameters of the path, by name.
    pub fn path_given(&self, form: &Form) -> Vec<(String, Val)> {
        self.shared
            .borrow_mut()
            .insert("local:%params".to_owned(), Val::map(Vec::new()));
        names_of(&form.path)
            .into_iter()
            .map(|name| {
                let turned = form.turned.iter().find(|(n, _)| *n == name);
                let val = match turned.or_else(|| form.types.iter().find(|(n, _)| *n == name)) {
                    // The pattern only checks the text there.
                    Some(_) if matches!(self.family.get(), "tornado" | "aiohttp") => {
                        Val::shaped(string_schema())
                    }
                    Some((_, schema)) => Val::shaped(schema.clone()),
                    None => self.read_field(Slot::Path, &name, true),
                };
                // Comparing one with None has a known end.
                let there = self.shared.borrow().get("local:%there").cloned();
                let mut there = there.map(|l| l.items()).unwrap_or_default();
                there.push(val.clone());
                self.shared
                    .borrow_mut()
                    .insert("local:%there".to_owned(), Val::list(there));
                if let Some(Val::Map(map)) = self.shared.borrow().get("local:%params") {
                    map.set(&name, val.clone());
                }
                (name, val)
            })
            .chain(self.host_given())
            .chain(
                form.turned
                    .iter()
                    .filter(|(n, _)| !form.path.contains(&format!("{{{n}}}")))
                    .map(|(n, schema)| (n.clone(), Val::shaped(schema.clone()))),
            )
            .collect()
    }

    /// The values a rule of Flask gives for what its path does not have.
    fn with_defaults(&self, options: Option<&Val>, form: &Form) -> Vec<(String, Val)> {
        let mut given = self.path_given(form);
        let own = options
            .and_then(|o| o.entry("defaults"))
            .map(|d| d.entries())
            .unwrap_or_default();
        for (name, val) in own {
            if !given.iter().any(|(n, _)| *n == name) {
                given.push((name, val));
            }
        }
        // What a pattern of Django took out of the path is text.
        let mut texts = options
            .and_then(|o| o.entry("%texts"))
            .map(|t| t.items())
            .unwrap_or_default();
        texts.extend(self.shared_items("local:%texts"));
        for name in texts.iter().filter_map(Val::as_str) {
            if let Some(slot) = given.iter_mut().find(|(n, _)| *n == name) {
                slot.1 = Val::shaped(string_schema());
            }
        }
        // Values Django hands over with the path go before those in it.
        for (name, val) in options
            .and_then(|o| o.entry("%kwargs"))
            .map(|k| k.entries())
            .unwrap_or_default()
        {
            given.retain(|(n, _)| *n != name);
            given.push((name, val));
        }
        given
    }

    /// Only the parameters a function has a place for.
    fn fitting(&self, func: &Func, mut named: Vec<(String, Val)>) -> Vec<(String, Val)> {
        let params = self.params_of(&func.nd);
        if !params.iter().any(|p| p.kind == Kind::DoubleStar) {
            named.retain(|(n, _)| params.iter().any(|p| p.name == *n));
        }
        named
    }

    pub fn name_handler(&self, func: &Func, info: &mut Info) {
        if info.handler.is_empty() {
            info.handler = match &func.owner {
                Some(owner) => format!("{}.{}", owner.name, func.name),
                None => func.name.clone(),
            };
        }
        if let Some(text) = docstring(&func.nd) {
            take_doc(&text, info);
        }
    }

    /// Handlers that get the request object and read it by themselves.
    #[allow(clippy::too_many_arguments)]
    fn plain_op(
        &self,
        flat: &Flat,
        handler: &Val,
        method: &str,
        family: &'static str,
        form: &Form,
        way: &mut Way,
        info: &mut Info,
    ) -> Record {
        if let Val::OneOf(all) = handler {
            // Chosen by something that is not known: the first one is shown.
            if let Some(first) = all.iter().find(|v| v.is_callable()) {
                return self.plain_op(flat, first, method, family, form, way, info);
            }
        }
        if let Some((func, name)) = self.called_view(handler, family) {
            info.handler = name.unwrap_or_default();
            return self.plain_op(flat, &func, method, family, form, way, info);
        }
        let options = flat.route.options.clone();
        let request = Val::http(Http::Request(self.request_family()));
        match handler {
            Val::Func(func) => {
                self.name_handler(func, info);
                if family == "sanic" {
                    self.sanic_errors(options.as_ref(), Some(func));
                }
                self.route_options(options.as_ref(), family, way, info);
                if family == "drf" {
                    self.drf_login(&Val::Nothing, None, Some(func), method, way);
                }
                self.pass_decorators(func, None, way);
                let declared = self.recorded(|| self.read_marks(func, None, way, info));
                let func = Rc::clone(func);
                let status = info.status;
                self.enter(way, declared, info, || {
                    let mut given = Given {
                        args: Vec::new(),
                        named: self.fitting(&func, self.with_defaults(options.as_ref(), form)),
                    };
                    match family {
                        "flask" | "restful" | "restx" | "smorest" | "apiflask" | "bottle" => {}
                        "generic" => self.name_request(&func, &mut given),
                        "falcon" => given
                            .args
                            .extend([request, Val::http(Http::Response("falcon"))]),
                        _ => given.args.push(request),
                    }
                    self.extra_given(&func, &mut given);
                    let done = self.call_func(&func, given, None, None);
                    self.returned(&done, status);
                    true
                })
            }
            Val::Class(_) | Val::Inst(_) | Val::Map(_) => {
                let view = match handler {
                    Val::Map(_) => handler.clone(),
                    other => {
                        let mut items = Vec::new();
                        if let Some(class) = self.class_of(other) {
                            items.push(("%view".to_owned(), Val::Class(class)));
                        }
                        if let Val::Inst(_) = other {
                            items.push(("%object".to_owned(), other.clone()));
                        }
                        Val::map(items)
                    }
                };
                if let Some((kind, app)) = handler.entry("%raw_app").zip(handler.entry("%app")) {
                    return self.enter(way, Record::default(), info, || {
                        self.path_given(form);
                        self.run_raw(&kind.as_str().unwrap_or_default(), &app);
                        true
                    });
                }
                if view.entry("%reply").is_some() {
                    return self.enter(way, Record::default(), info, || {
                        self.reply_value(&view, 200);
                        true
                    });
                }
                if let Some((owner, func)) =
                    self.asgi_object(handler).filter(|_| family == "starlette")
                {
                    self.name_handler(&func, info);
                    return self.enter(way, Record::default(), info, || {
                        self.path_given(form);
                        self.call_func(&func, self.asgi_given(), Some(owner), None);
                        true
                    });
                }
                self.view_op(options.as_ref(), &view, method, family, form, way, info)
            }
            Val::Sym(_) => {
                // A wrapper of a library around a function
                let inner = handler.as_call().and_then(|(_, args, _)| {
                    args.iter()
                        .find(|a| {
                            a.is_callable() || a.as_call().is_some() || a.entry("%view").is_some()
                        })
                        .cloned()
                });
                if let Some(inner) = inner {
                    self.pass_library(handler, way);
                    return self.plain_op(flat, &inner, method, family, form, way, info);
                }
                if matches!(family, "django" | "drf") {
                    if let Some(record) = self.library_op(handler, method, way, info) {
                        return record;
                    }
                }
                self.enter(way, Record::default(), info, || false)
            }
            _ => self.enter(way, Record::default(), info, || false),
        }
    }

    /// Give the request to the parameter that is called so.
    fn name_request(&self, func: &Rc<Func>, given: &mut Given) {
        let own = usize::from(func.owner.is_some() && func.this.is_some());
        for (i, param) in self.params_of(&func.nd).iter().skip(own).enumerate() {
            if param.kind != Kind::Plain || given.named.iter().any(|(n, _)| *n == param.name) {
                continue;
            }
            let val = match param.name.as_str() {
                "request" | "req" | "ctx" | "context" => Val::http(Http::Request("generic")),
                "response" | "resp" | "res" => Val::http(Http::Response("generic")),
                _ if i == 0 && param.ty.is_none() => Val::http(Http::Request("generic")),
                _ => continue,
            };
            given.named.push((param.name.clone(), val));
        }
    }

    /// req.media takes a form as well as JSON, unless the application has
    /// media handlers of its own.
    fn falcon_forms(&self, record: &mut Record) {
        let texts = &self.project.sources.texts;
        let read: Vec<_> = record
            .reads
            .iter()
            .filter(|r| r.slot == Slot::Body)
            .cloned()
            .collect();
        if read.is_empty()
            || !record.body_whole
            || record.form_whole
            || texts.values().any(|text| text.contains("media_handlers"))
        {
            return;
        }
        record.form_whole = true;
        record.reads.extend(read.into_iter().map(|mut field| {
            field.slot = Slot::Form;
            if is_unknown_schema(&field.schema) {
                field.schema = string_schema();
            }
            field
        }));
    }

    /// app.add_url_rule("/x", endpoint="x") finds its view by that name.
    fn endpoint_view(&self, flat: &Flat) -> Option<Val> {
        let name = flat.route.options.as_ref()?.entry("endpoint")?.as_str()?;
        flat.chain
            .iter()
            .rev()
            .find_map(|router| router.prop("view_functions")?.entry(&name))
    }

    /// A view of Flask that is an object: calling it runs its __call__().
    fn called_view(&self, handler: &Val, family: &str) -> Option<(Val, Option<String>)> {
        let Val::Inst(inst) = handler else {
            return None;
        };
        if !matches!(family, "flask" | "apiflask" | "bottle")
            || !self.verbs_of(&inst.class).is_empty()
        {
            return None;
        }
        let func = bound(&inst.class.find_method("__call__")?, handler);
        let name = handler.entry("__name__").and_then(|n| n.as_str());
        Some((func, name))
    }

    /// A view of Flask is made with what as_view() is given after the name.
    #[allow(clippy::type_complexity)]
    fn flask_view(
        &self,
        view: &Val,
        method: &str,
    ) -> Option<(Val, Rc<Class>, String, Option<Rc<Func>>)> {
        let (owner, class, action, func) = self.view_part(view, method)?;
        let mut given = Given {
            args: view.entry("%args").map(|a| a.items()).unwrap_or_default(),
            named: view
                .entry("%given")
                .map(|g| g.entries())
                .unwrap_or_default(),
        };
        given.named.retain(|(n, _)| n != "name");
        let owner = if given.args.len() > 1 || !given.named.is_empty() {
            given.args.drain(..1.min(given.args.len()));
            self.apart(|| self.instance(&class, given, None))
        } else {
            owner
        };
        let only = self.verbs_of(&class).is_empty();
        let func = func.or_else(|| class.find_method("dispatch_request").filter(|_| only));
        Some((owner, class, action, func))
    }

    /// add_resource(Plate, "/plates", resource_class_kwargs={"store": store})
    #[allow(clippy::type_complexity)]
    fn restful_view(
        &self,
        options: Option<&Val>,
        view: &Val,
        method: &str,
        family: &str,
    ) -> Option<(Val, Rc<Class>, String, Option<Rc<Func>>)> {
        let (owner, class, action, func) = self.view_part(view, method)?;
        let of = |key: &str| {
            options
                .and_then(|o| o.entry(key))
                .filter(|v| !v.is_nothing())
        };
        let args = of("resource_class_args")
            .map(|a| a.items())
            .unwrap_or_default();
        let named = of("resource_class_kwargs")
            .map(|n| n.entries())
            .unwrap_or_default();
        if args.is_empty() && named.is_empty() {
            return Some((owner, class, action, func));
        }
        // Flask-RESTX gives its API before them.
        let mut given = Given {
            args: Vec::new(),
            named,
        };
        if family == "restx" {
            given.args.push(Val::opaque(None));
        }
        given.args.extend(args);
        let owner = self.apart(|| self.instance(&class, given, None));
        Some((owner, class, action, func))
    }

    /// A method of a class of views, or what its library does for it.
    #[allow(clippy::too_many_arguments)]
    fn view_op(
        &self,
        options: Option<&Val>,
        view: &Val,
        method: &str,
        family: &'static str,
        form: &Form,
        way: &mut Way,
        info: &mut Info,
    ) -> Record {
        let part = match view.entry("%object") {
            Some(object) => self.class_of(&object).map(|class| {
                let suffix = options
                    .and_then(|o| o.entry("suffix"))
                    .and_then(|s| s.as_str())
                    .map(|s| format!("_{s}"))
                    .unwrap_or_default();
                let low = method.to_lowercase();
                let name = if family == "falcon" {
                    format!("on_{low}{suffix}")
                } else {
                    low
                };
                let func = class.find_method(&name);
                (object, class, name, func)
            }),
            None if family == "falcon" => {
                view.entry("%view")
                    .and_then(|c| self.class_of(&c))
                    .map(|class| {
                        let name = format!("on_{}", method.to_lowercase());
                        let func = class.find_method(&name);
                        (self.stand_in(&class), class, name, func)
                    })
            }
            None if matches!(family, "flask" | "apiflask" | "smorest") => {
                self.flask_view(view, method)
            }
            None if matches!(family, "restful" | "restx") => {
                self.restful_view(options, view, method, family)
            }
            None => self.view_part(view, method),
        };
        let Some((owner, class, action, func)) = part else {
            return self.enter(way, Record::default(), info, || false);
        };
        {
            let mut shared = self.shared.borrow_mut();
            shared.insert("local:%action".to_owned(), Val::str(&action));
            shared.insert("local:%owner".to_owned(), owner.clone());
        }
        // ANY goes to dispatch, which chooses by itself.
        let func = func.or_else(|| {
            (method == "ANY")
                .then(|| {
                    class
                        .find_method("dispatch")
                        .or_else(|| class.find_method("dispatch_request"))
                })
                .flatten()
        });
        match &func {
            Some(func) => self.name_handler(func, info),
            None => info.handler = format!("{}.{action}", class.name),
        }
        if info.summary.is_none() && info.description.is_none() {
            if let Some(text) = docstring(&class.nd) {
                take_doc(&text, info);
            }
        }
        if family == "sanic" {
            self.sanic_errors(options, None);
        }
        self.route_options(options, family, way, info);
        if family == "tornado" {
            self.tornado_made(&owner, &class, options);
        }
        self.pass_class(&class, &owner, method, func.as_ref(), way);
        if family == "drf" {
            self.drf_login(&owner, Some(&class), func.as_ref(), method, way);
        }
        let declared = self.recorded(|| {
            if let Some(func) = &func {
                self.read_marks(func, Some((&class, action.as_str())), way, info);
            } else {
                self.read_class_marks(&class, &action, info);
            }
        });
        let known = func.is_some()
            || self.library_verbs(&class).iter().any(|(m, _)| m == method)
            || matches!(
                action.as_str(),
                "list" | "create" | "retrieve" | "update" | "partial_update" | "destroy"
            );
        let request = Val::http(Http::Request(self.request_family()));
        let status = info.status;
        self.enter(way, declared, info, || {
            if !known {
                return false;
            }
            let mut given = Given::default();
            match family {
                "flask" | "restful" | "restx" | "smorest" | "apiflask" | "aiohttp" | "tornado" => {}
                "falcon" => {
                    given.args.push(request);
                    given.args.push(Val::http(Http::Response("falcon")));
                }
                _ => given.args.push(request),
            }
            if family == "tornado" {
                self.tornado_headers(&owner, &class);
            }
            let done = match &func {
                Some(func) => {
                    let mut path = self.with_defaults(options, form);
                    if family == "tornado" {
                        // Groups without a name come by position.
                        let params = self.params_of(&func.nd);
                        if !path
                            .iter()
                            .all(|(n, _)| params.iter().any(|p| p.name == *n))
                        {
                            given.args.extend(path.drain(..).map(|(_, v)| v));
                        }
                    }
                    given.named = self.fitting(func, path);
                    let Val::Func(func) = bound(func, &owner) else {
                        return false;
                    };
                    self.extra_given(&func, &mut given);
                    self.call_func(&func, given, None, None)
                }
                None => self.call_method(&owner, &action, given, None),
            };
            self.returned(&done, status);
            true
        })
    }

    /// Views that come with Django and its libraries.
    fn library_op(
        &self,
        view: &Val,
        method: &str,
        way: &mut Way,
        info: &mut Info,
    ) -> Option<Record> {
        let name = self.library_view(view)?;
        info.handler.clone_from(&name);
        let object = |fields: &[&str]| {
            crate::model::object_schema(
                fields
                    .iter()
                    .map(|f| ((*f).to_owned(), string_schema()))
                    .collect(),
                fields.iter().map(|f| (*f).to_owned()).collect(),
            )
        };
        let mut record = Record::default();
        let (takes, gives): (&[&str], &[&str]) = match name.as_str() {
            "obtain_auth_token" => (&["username", "password"], &["token"]),
            "TokenObtainPairView" => (&["username", "password"], &["access", "refresh"]),
            "TokenObtainSlidingView" => (&["username", "password"], &["token"]),
            "TokenRefreshView" => (&["refresh"], &["access"]),
            "TokenRefreshSlidingView" => (&["token"], &["token"]),
            "TokenVerifyView" => (&["token"], &[]),
            "TokenBlacklistView" => (&["refresh"], &[]),
            _ if name.starts_with("Spectacular") || name.contains("schema_view") => {
                record.reply(Some(200), None, None);
                return Some(self.enter(way, record, info, || true));
            }
            _ => {
                let page = matches!(method, "GET" | "HEAD");
                return Some(self.enter(way, record, info, || {
                    if name == "RedirectView" || !page {
                        let lasting = super::types::named(view, "permanent")
                            .and_then(|p| p.as_bool())
                            == Some(true);
                        self.note(|r| {
                            r.form_whole = !page && name != "RedirectView";
                            r.reply(Some(if lasting { 301 } else { 302 }), None, None);
                        });
                    } else {
                        self.note(|r| {
                            r.reply(
                                Some(200),
                                Some("text/html".to_owned()),
                                Some(string_schema()),
                            )
                        });
                    }
                    true
                }));
            }
        };
        record.body("application/json", object(takes));
        Some(self.enter(way, record, info, || {
            self.note(|r| {
                r.reply(
                    Some(200),
                    Some("application/json".to_owned()),
                    Some(object(gives)),
                )
            });
            true
        }))
    }

    /// Settings given with the route itself.
    fn route_options(&self, options: Option<&Val>, family: &str, way: &mut Way, info: &mut Info) {
        let Some(options) = options else { return };
        if family == "bottle" {
            // apply=[auth_basic(check)]
            for dec in options
                .entry("apply")
                .map(|a| a.items())
                .unwrap_or_default()
            {
                self.bottle_plugin(&dec, Some(options), way);
            }
        }
        if matches!(family, "generic" | "smorest" | "restx") {
            for key in ["tags", "summary", "description", "deprecated"] {
                if let Some(val) = options.entry(key) {
                    info.say(key, &val);
                }
            }
        }
    }

    // ----- FastAPI -----

    /// Options of every layer from the application down to the route.
    pub fn layers(flat: &Flat) -> Vec<Val> {
        let mut out = Vec::new();
        for (i, router) in flat.chain.iter().enumerate() {
            if i > 0 {
                if let Some(options) = flat.mounts.get(i - 1).and_then(|m| m.options.clone()) {
                    out.push(options);
                }
            }
            if let Some(options) = router.data.borrow().options.clone() {
                out.push(options);
            }
            if router.data.borrow().detached {
                // A mounted application has settings of its own.
                let own = out.pop();
                out.clear();
                out.extend(own);
            }
        }
        out.extend(flat.route.options.clone());
        out
    }

    fn fastapi_op(
        &self,
        flat: &Flat,
        handler: &Val,
        form: &Form,
        way: &mut Way,
        info: &mut Info,
    ) -> Record {
        let layers = Self::layers(flat);
        let route = layers.last().cloned().unwrap_or(Val::Nothing);
        let mut declared = Declared::default();
        let mut func = match handler {
            Val::Func(func) => Some(Rc::clone(func)),
            Val::Inst(inst) => {
                inst.class
                    .find_method("__call__")
                    .and_then(|f| match bound(&f, handler) {
                        Val::Func(func) => Some(func),
                        _ => None,
                    })
            }
            _ => None,
        };
        if let Some(found) = &func {
            self.name_handler(found, info);
        }
        for layer in &layers {
            for key in ["tags", "deprecated"] {
                if let Some(val) = layer.entry(key) {
                    info.say(key, &val);
                }
            }
        }
        for key in ["summary", "description", "operation_id"] {
            if let Some(val) = route.entry(key) {
                info.say(key, &val);
            }
        }
        let mut given = Given::default();
        let start = self.recorded(|| {
            for layer in &layers {
                for dep in layer
                    .entry("dependencies")
                    .map(|d| d.items())
                    .unwrap_or_default()
                {
                    let target = dep
                        .as_call()
                        .and_then(|(_, args, _)| args.first().cloned())
                        .or_else(|| named(&dep, "dependency"));
                    if let Some(target) = target {
                        self.depend(&target, &form.path, &mut declared, way, info);
                    }
                }
            }
            if let Some(func) = &func {
                given = self.fastapi_given(func, &form.path, &mut declared, way, info);
            }
            self.declared_body(&mut declared);
        });
        if let Some(func) = &func {
            self.pass_decorators(func, None, way);
        }
        self.fastapi_answers(&layers, &route, func.as_ref(), info);
        if declared.checked {
            // An application may answer these in its own way.
            let own = self.sub_record(|| {
                let what = Val::call(
                    Val::ext("fastapi", &["exceptions", "RequestValidationError"]),
                    Vec::new(),
                    Vec::new(),
                    None,
                );
                if self.handler_for(&what).is_some() {
                    self.raised(&what);
                }
            });
            match own.replies.first() {
                Some(reply) if !info.replies.iter().any(|r| r.status == reply.status) => {
                    info.replies.push(reply.clone());
                }
                Some(_) => {}
                None => {
                    if !info.replies.iter().any(|r| r.status == Some(422)) {
                        info.replies.push(self.validation_reply());
                    }
                }
            }
        }
        let status = info.status;
        let func = func.take();
        self.enter(way, start, info, || {
            let Some(func) = func else { return false };
            let done = self.call_func(&func, given, None, None);
            self.returned(&done, status);
            true
        })
    }

    /// The answers a FastAPI route declares.
    fn fastapi_answers(
        &self,
        layers: &[Val],
        route: &Val,
        func: Option<&Rc<Func>>,
        info: &mut Info,
    ) {
        if let Some(status) = route.entry("status_code").and_then(|s| s.as_int()) {
            info.status = status;
        }
        let scope = match func {
            Some(func) => Rc::clone(&func.scope),
            None => Rc::clone(&self.module_at(0).scope),
        };
        let class = layers
            .iter()
            .rev()
            .find_map(|l| {
                l.entry("response_class")
                    .or_else(|| l.entry("default_response_class"))
            })
            .and_then(|c| match &c {
                Val::Class(class) => {
                    let media = class.find_fixed("media_type").and_then(|m| m.as_str());
                    if let Some(media) = media {
                        return Some((String::new(), Some(media)));
                    }
                    class
                        .outside_bases()
                        .first()
                        .map(|(_, n)| (super::types::last(n).to_owned(), None))
                }
                other => other
                    .ext_name()
                    .map(|(_, n)| (super::types::last(&n).to_owned(), None)),
            });
        let mime = match class.as_ref().map(|(n, m)| (n.as_str(), m.clone())) {
            Some((_, Some(media))) => Some(media),
            Some(("HTMLResponse", _)) => Some("text/html".to_owned()),
            Some(("PlainTextResponse", _)) => Some("text/plain".to_owned()),
            Some(("RedirectResponse", _)) => {
                if route.entry("status_code").is_none() {
                    info.status = 307;
                }
                Some(String::new())
            }
            Some(("StreamingResponse" | "FileResponse" | "Response", _)) => Some(String::new()),
            _ => None,
        };
        // The declared model, or the annotation of the return value.
        let model = match route.entry("response_model") {
            Some(Val::Null) => None,
            Some(model) => Some(self.meant(&model, &scope)),
            None => func
                .and_then(|f| f.nd.field("return_type"))
                .map(|t| self.eval(&t, &scope))
                .map(|t| self.meant(&t, &scope)),
        };
        let schema = model
            .filter(|m| !m.is_nothing() && !self.is_response(m))
            .map(|m| self.as_sent(|| self.type_schema(&m, &scope)))
            .filter(|s| !is_unknown_schema(s));
        let empty = matches!(info.status, 204 | 205 | 304);
        match (&mime, schema) {
            (Some(mime), _) if !mime.is_empty() => {
                let text = mime.starts_with("text/");
                let schema = if text {
                    string_schema()
                } else {
                    unknown_schema()
                };
                info.reply(Some(info.status), Some(mime), Some(schema));
            }
            (Some(_), _) => {}
            (None, Some(schema)) => {
                info.model = Some(schema.clone());
                info.reply(Some(info.status), Some("application/json"), Some(schema));
            }
            (None, None) if empty => info.reply(Some(info.status), None, None),
            (None, None) => {}
        }
        // The nearest layer says it last.
        for layer in layers.iter().rev() {
            let Some(table) = layer.entry("responses") else {
                continue;
            };
            for (key, val) in table.entries() {
                let status = key.parse::<i64>().ok();
                if status == Some(info.status)
                    && info.replies.iter().any(|r| r.status == status)
                    && val.entry("model").is_none()
                {
                    continue;
                }
                let model = val.entry("model").filter(|m| !m.is_nothing());
                let mut schema = model.map(|m| self.as_sent(|| self.type_schema(&m, &scope)));
                let mut mime = "application/json".to_owned();
                let content = val.entry("content").filter(|_| schema.is_none());
                if let Some(content) = content {
                    if let Some((kind, entry)) = content.entries().first() {
                        mime.clone_from(kind);
                        schema = entry.entry("schema").and_then(|s| s.to_json()).or_else(|| {
                            Some(if kind.starts_with("text/") {
                                string_schema()
                            } else {
                                unknown_schema()
                            })
                        });
                    }
                }
                info.reply(status, Some(&mime), schema);
            }
        }
    }

    /// Whether a type is an answer of its own rather than data.
    pub fn is_response(&self, ty: &Val) -> bool {
        self.deeper(false, || self.is_response_in(ty))
    }

    fn is_response_in(&self, ty: &Val) -> bool {
        let of = |pkg: &str, name: &str| {
            matches!(
                pkg,
                "fastapi" | "starlette" | "litestar" | "sse_starlette" | "django"
            ) && super::types::last(name).ends_with("Response")
        };
        match ty {
            Val::Class(class) => class.outside_bases().iter().any(|(p, n)| of(p, n)),
            _ => {
                if let Some((base, args)) = super::types::generic_of(ty) {
                    let word = base.ext_name().map(|(_, n)| n).unwrap_or_default();
                    return super::types::last(&word) == "Union"
                        && args.iter().any(|a| self.is_response(a));
                }
                ty.ext_name().is_some_and(|(p, n)| of(p, &n))
            }
        }
    }

    // ----- Putting an operation together -----

    fn assemble(
        &self,
        method: &str,
        family: &str,
        forms: &[Form],
        record: Record,
        way: &Way,
        info: Info,
    ) -> Vec<Op> {
        let mut auth = way.finish();
        if let Some(stated) = &info.security {
            // The documentation fills in what the code did not show.
            if matches!(auth, Auth::None | Auth::Unknown) && !matches!(stated, Auth::Unknown) {
                auth = stated.clone();
            }
        }
        let mut replies = info.replies.clone();
        // Two media types of one status are both kept.
        let told = replies.len();
        for reply in &record.replies {
            let stated = replies.iter_mut().take(told).find(|r| {
                r.status == reply.status
                    || r.status.is_none() && reply.status.is_none_or(|s| s >= 400)
            });
            match stated {
                Some(known) => {
                    let open = known.unknown || known.schema.is_none() && known.status != Some(204);
                    if open && !reply.unknown && reply.schema.is_some() {
                        known.schema.clone_from(&reply.schema);
                        known.unknown = false;
                        if known.mime.is_none() {
                            known.mime.clone_from(&reply.mime);
                        }
                    }
                }
                None => replies.push(reply.clone()),
            }
        }
        let replies = merge_replies(replies);
        let request = body_of(method, &record);
        let stated = matches!(family, "fastapi" | "litestar" | "ninja");
        let mut out = Vec::new();
        for form in forms {
            let mut params: Vec<Param> = Vec::new();
            let mut texts: Vec<(String, Option<String>)> = Vec::new();
            for param in record.params() {
                let in_path = form.path.contains(&format!("{{{}}}", param.name));
                let common = param.place == Place::Header
                    && !stated
                    && COMMON_HEADERS.contains(&param.name.to_ascii_lowercase().as_str());
                if param.place == Place::Path && !in_path || common {
                    continue;
                }
                // param() of Flask-RESTX does not tell that a name is in the path.
                if family == "restx" && in_path && param.place == Place::Query {
                    if param.description.is_some() {
                        texts.push((param.name, param.description));
                    }
                    continue;
                }
                params.push(param);
            }
            for (name, schema) in &form.types {
                match params
                    .iter_mut()
                    .find(|p| p.place == Place::Path && p.name == *name)
                {
                    Some(known) => {
                        // Django Ninja goes by the type the function states.
                        if known.schema == string_schema() && family != "ninja"
                            || is_unknown_schema(&known.schema)
                        {
                            known.schema = schema.clone();
                        }
                    }
                    None => params.push(path_param(name.clone(), schema.clone())),
                }
            }
            for name in names_of(&form.path) {
                if !params
                    .iter()
                    .any(|p| p.place == Place::Path && p.name == name)
                {
                    params.push(path_param(name, string_schema()));
                }
            }
            for (name, text) in texts {
                if let Some(known) = params
                    .iter_mut()
                    .find(|p| p.place == Place::Path && p.name == name)
                {
                    known.description = text;
                }
            }
            params.sort_by_key(|p| p.place);
            let mut notes = info.notes.clone();
            for remark in &record.remarks {
                if !notes.contains(remark) {
                    notes.push(remark.clone());
                }
            }
            out.push(Op {
                method: method.to_owned(),
                path: op_path(&form.path),
                host: None,
                patterns: form.patterns.iter().cloned().collect(),
                file: info.file.clone(),
                line: info.line,
                framework: info.framework.clone(),
                handler: info.handler.clone(),
                operation_id: info.operation_id.clone(),
                tags: info.tags.clone(),
                summary: info.summary.clone(),
                description: info.description.clone(),
                deprecated: info.deprecated,
                params,
                request: request.clone(),
                replies: replies.clone(),
                auth: auth.clone(),
                notes,
            });
        }
        out
    }

    /// Describe a route that no framework registered.
    pub fn table_op(&self, router: &Rc<Router>) -> Vec<Op> {
        let mut ops = self.routes_of(router);
        for op in &mut ops {
            op.notes.push(
                "Read from a table of routes; a prefix it is used with is not known.".to_owned(),
            );
        }
        ops
    }
}

fn path_param(name: String, mut schema: Value) -> Param {
    // It is always there, whatever the function would take without it.
    if let Some(map) = schema.as_object_mut() {
        map.shift_remove("nullable");
    }
    Param {
        place: Place::Path,
        name,
        schema,
        required: true,
        description: None,
    }
}

fn body_of(method: &str, record: &Record) -> Request {
    let request = record.request();
    if !matches!(method, "GET" | "HEAD" | "OPTIONS" | "TRACE") {
        return request;
    }
    // A body on these is only taken when the code declares one.
    match request {
        Request::Bodies { ref bodies, .. }
            if bodies.iter().any(|b| !is_unknown_schema(&b.schema))
                && !record.bodies.is_empty() =>
        {
            request
        }
        _ => Request::None,
    }
}

/// The version of a Sanic route goes in front of everything.
fn sanic_paths(flat: &Flat, path: &str) -> Vec<String> {
    let mut layers: Vec<Val> = Vec::new();
    for (i, router) in flat.chain.iter().enumerate() {
        if i > 0 {
            layers.extend(flat.mounts.get(i - 1).and_then(|m| m.options.clone()));
        }
        layers.extend(router.data.borrow().options.clone());
    }
    layers.extend(flat.route.options.clone());
    let nearest = |key: &str| {
        layers
            .iter()
            .rev()
            .find_map(|l| l.entry(key).filter(|v| !v.is_nothing()))
    };
    let strict = nearest("strict_slashes").and_then(|s| s.as_bool()) == Some(true);
    let bare = if strict {
        path
    } else {
        path.trim_end_matches('/')
    };
    let whole = if bare.starts_with('/') {
        bare.to_owned()
    } else {
        format!("/{bare}")
    };
    let Some(versions) = nearest("version") else {
        return vec![whole];
    };
    let prefix = nearest("version_prefix")
        .and_then(|p| p.as_str())
        .unwrap_or_else(|| "/v".to_owned());
    versions
        .items()
        .iter()
        .filter_map(Val::display)
        .map(|v| {
            let number = v.trim_start_matches(['/', 'v']);
            format!("/{}{number}{whole}", prefix.trim_start_matches('/'))
        })
        .collect()
}

/// Summary and description from a docstring.
pub(super) fn take_doc(doc: &str, info: &mut Info) {
    // What follows a form feed or a line of dashes is not prose.
    let doc = doc.split('\u{c}').next().unwrap_or(doc);
    let mut lines = Vec::new();
    for line in doc.lines() {
        let line = line.trim();
        if line == "---"
            || line.starts_with(":param")
            || line.starts_with(":return")
            || line.starts_with("Args:")
        {
            break;
        }
        lines.push(line);
    }
    let text = lines.join("\n").trim().to_owned();
    if text.is_empty() {
        return;
    }
    let (first, rest) = match text.split_once('\n') {
        Some((first, rest)) => (first.trim().to_owned(), rest.trim().to_owned()),
        None => (text, String::new()),
    };
    if info.summary.is_none() && first.chars().count() <= 160 {
        info.summary = Some(first);
        if info.description.is_none() && !rest.is_empty() {
            info.description = Some(rest);
        }
    } else if info.description.is_none() {
        info.description = Some(first);
    }
}

/// The value of an option that was really given.
pub(super) fn set_option(layers: &[Val], key: &str) -> Option<Val> {
    layers.iter().rev().find_map(|l| {
        l.entry(key)
            .filter(|v| !is_unset(v) || matches!(v, Val::Null))
    })
}

/// The answer for a list when the model is that of one item, which may be
/// inside an envelope.
pub(super) fn each_of(model: &Value) -> Value {
    if model.get("type") == Some(&json!("array")) {
        return model.clone();
    }
    let props = model.get("properties").and_then(Value::as_object);
    if let (Some(props), None) = (props.filter(|p| p.len() == 1), model.get("required")) {
        let inner = props
            .iter()
            .next()
            .filter(|(_, v)| v.get("properties").is_some() || v.get("$ref").is_some());
        if let Some((name, one)) = inner {
            return json!({"type": "object", "properties": {name: {"type": "array", "items": one}}});
        }
    }
    json!({"type": "array", "items": model})
}
