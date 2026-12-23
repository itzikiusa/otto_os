//! Frameworks whose routes stand in files with a fixed name and form: the route
//! files of Strapi, config/routes.js of Sails and the aliases of moleculer-web.

use super::interp::Js;
use super::ops::Direct;
use super::project::EXTENSIONS;
use super::routers::verb;
use crate::langs::script::value::Val;
use crate::model::Op;

/// What Strapi makes for a collection: the method, and whether an id follows.
const COLLECTION: &[(&str, &str, bool)] = &[
    ("find", "GET", false),
    ("findOne", "GET", true),
    ("create", "POST", false),
    ("update", "PUT", true),
    ("delete", "DELETE", true),
];
/// The same for a type there is only one entry of.
const SINGLE: &[(&str, &str, bool)] = &[
    ("find", "GET", false),
    ("update", "PUT", false),
    ("delete", "DELETE", false),
];

/// REST ships of moleculer-web stands for these.
const REST: &[(&str, bool)] = &[
    ("GET", false),
    ("GET", true),
    ("POST", false),
    ("PUT", true),
    ("PATCH", true),
    ("DELETE", true),
];

impl Js {
    /// The operations of the files that one of these frameworks reads.
    pub fn conventions(&self) -> Vec<Op> {
        let mut files: Vec<String> = self.project.sources.texts.keys().cloned().collect();
        files.retain(|rel| {
            rel.rsplit_once('.')
                .is_some_and(|(_, ext)| EXTENSIONS.contains(&ext))
        });
        files.sort();
        let mut out = Vec::new();
        for rel in &files {
            let uses = |name: &str| self.project.depends_on(rel, name);
            let below = |part: &str| rel.starts_with(part) || rel.contains(&format!("/{part}"));
            if below("src/api/") && rel.contains("/routes/") && uses("@strapi/strapi") {
                out.extend(self.strapi_file(rel));
            } else if below("config/routes.") && uses("sails") {
                out.extend(self.sails_file(rel));
            } else if rel.contains(".service.") && uses("moleculer-web") {
                out.extend(self.gateway_file(rel));
            }
        }
        out
    }

    /// The value a file exports, as module.exports or as default.
    fn exported(&self, rel: &str) -> Option<Val> {
        let module = self.load(rel)?;
        let whole = module.whole.borrow().clone();
        whole
            .or_else(|| self.export_of(module.id, "default"))
            .or_else(|| Some(Val::Map(std::rc::Rc::clone(&module.exports))))
    }

    fn by_convention(
        &self,
        method: &str,
        path: &str,
        handler: Val,
        before: Vec<Val>,
        place: (String, u32),
    ) -> Vec<Op> {
        match self.forms_of("generic", &place.0, path) {
            Ok(forms) => self.direct(Direct {
                framework: "express",
                label: "generic",
                method,
                file: place.0,
                line: place.1,
                forms: &forms,
                handler,
                before,
                options: None,
                notes: Vec::new(),
            }),
            Err(reason) => {
                self.look_at(&place.0, place.1, &format!("{method} {path}"), &reason);
                Vec::new()
            }
        }
    }

    /// The line of a file that holds a text.
    fn line_with(&self, rel: &str, text: &str) -> u32 {
        let whole = self.project.sources.text(rel).unwrap_or_default();
        let at = whole.lines().position(|l| l.contains(text)).unwrap_or(0);
        u32::try_from(at + 1).unwrap_or(1)
    }

    // ----- Strapi -----

    fn strapi_file(&self, rel: &str) -> Vec<Op> {
        let Some(all) = self.exported(rel) else {
            return Vec::new();
        };
        let home = rel.find("src/api/").map_or("", |at| &rel[..at]);
        let prefix = ["js", "ts"]
            .iter()
            .filter_map(|ext| self.exported(&format!("{home}config/api.{ext}")))
            .find_map(|config| config.entry("rest")?.entry("prefix")?.as_str())
            .unwrap_or_else(|| "/api".to_owned());
        let prefix = format!("/{}", prefix.trim_matches('/'));
        let mut out = Vec::new();
        if let Some((of, args, _)) = all.as_call() {
            if of
                .ext_name()
                .is_some_and(|(_, name)| name.ends_with("createCoreRouter"))
            {
                out.extend(self.strapi_core(rel, home, &prefix, args));
                return out;
            }
        }
        for route in all.entry("routes").map(|r| r.items()).unwrap_or_default() {
            let path = route.entry("path").and_then(|p| p.as_str());
            let method = route
                .entry("method")
                .and_then(|m| m.as_str())
                .and_then(|m| verb(&m));
            let place = route.place().unwrap_or((rel.to_owned(), 1));
            let (Some(path), Some(method)) = (path, method) else {
                self.look_at(
                    &place.0,
                    place.1,
                    "routes",
                    "The path or the method of this route could not be read.",
                );
                continue;
            };
            let handler = route.entry("handler").unwrap_or(Val::Nothing);
            out.extend(self.by_convention(
                &method,
                &format!("{prefix}{path}"),
                handler,
                Vec::new(),
                place,
            ));
        }
        out
    }

    /// createCoreRouter('api::ship.ship', { only, except, prefix })
    fn strapi_core(&self, rel: &str, home: &str, prefix: &str, args: &[Val]) -> Vec<Op> {
        let id = args.first().and_then(Val::as_str).unwrap_or_default();
        let parts = id.strip_prefix("api::").and_then(|id| id.split_once('.'));
        let schema = parts.and_then(|(api, name)| {
            let file = format!("{home}src/api/{api}/content-types/{name}/schema.json");
            serde_json::from_str::<serde_json::Value>(self.project.sources.text(&file)?).ok()
        });
        let line = self.line_with(rel, "createCoreRouter");
        let Some(schema) = schema else {
            self.look_at(
                rel,
                line,
                &id,
                "The content type of this router was not found, so its paths are not known.",
            );
            return Vec::new();
        };
        let single = schema["kind"] == "singleType";
        let named = &schema["info"][if single { "singularName" } else { "pluralName" }];
        let Some(name) = named.as_str() else {
            self.look_at(
                rel,
                line,
                &id,
                "The content type of this router has no name for its paths.",
            );
            return Vec::new();
        };
        let options = args.get(1);
        let list = |key: &str| {
            let words = options.and_then(|o| o.entry(key)).map(|l| l.items());
            words.map(|l| l.iter().filter_map(Val::as_str).collect::<Vec<_>>())
        };
        let (only, except) = (list("only"), list("except").unwrap_or_default());
        let own = options
            .and_then(|o| o.entry("prefix"))
            .and_then(|p| p.as_str())
            .unwrap_or_default();
        let mut out = Vec::new();
        for (action, method, with_id) in if single { SINGLE } else { COLLECTION } {
            let word = (*action).to_owned();
            if only.as_ref().is_some_and(|o| !o.contains(&word)) || except.contains(&word) {
                continue;
            }
            let tail = if *with_id { "/:id" } else { "" };
            let path = format!("{prefix}{own}/{name}{tail}");
            out.extend(self.by_convention(
                method,
                &path,
                Val::opaque(None),
                Vec::new(),
                (rel.to_owned(), line),
            ));
        }
        out
    }

    // ----- Sails -----

    /// module.exports.routes = { 'GET /ships': 'ShipController.list' }
    fn sails_file(&self, rel: &str) -> Vec<Op> {
        let table = self.exported(rel).map(|all| self.get(&all, "routes", None));
        let mut out = Vec::new();
        for (key, target) in table.map(|t| t.entries()).unwrap_or_default() {
            let line = self.line_with(rel, &key);
            let (method, path) = match key.split_once(' ') {
                Some((method, path)) => (verb(method), path.trim()),
                None => (Some("ANY".to_owned()), key.as_str()),
            };
            let Some(method) = method.filter(|_| path.starts_with('/')) else {
                self.look_at(
                    rel,
                    line,
                    &key,
                    "The address of this route could not be read.",
                );
                continue;
            };
            let methods = if method == "ANY" {
                vec!["GET", "POST", "PUT", "PATCH", "DELETE"]
            } else {
                vec![method.as_str()]
            };
            let handler = if target.is_callable() {
                target
            } else {
                Val::opaque(None)
            };
            for method in methods {
                out.extend(self.by_convention(
                    method,
                    path,
                    handler.clone(),
                    Vec::new(),
                    (rel.to_owned(), line),
                ));
            }
        }
        out
    }

    // ----- moleculer-web -----

    /// The routes and aliases in the settings of an API gateway.
    fn gateway_file(&self, rel: &str) -> Vec<Op> {
        let Some(settings) = self.exported(rel).and_then(|all| all.entry("settings")) else {
            return Vec::new();
        };
        let base = settings
            .entry("path")
            .and_then(|p| p.as_str())
            .unwrap_or_default();
        let mut out = Vec::new();
        for route in settings
            .entry("routes")
            .map(|r| r.items())
            .unwrap_or_default()
        {
            let own = route
                .entry("path")
                .and_then(|p| p.as_str())
                .unwrap_or_default();
            let base = format!("{}/{}", base.trim_end_matches('/'), own.trim_matches('/'));
            let base = base.trim_end_matches('/');
            if matches!(route.entry("autoAliases"), Some(Val::Bool(true))) {
                let line = self.line_with(rel, "autoAliases");
                self.look_at(
                    rel,
                    line,
                    "autoAliases",
                    "The routes stand in the actions of the other services.",
                );
            }
            for (key, target) in route
                .entry("aliases")
                .map(|a| a.entries())
                .unwrap_or_default()
            {
                let place = (rel.to_owned(), self.line_with(rel, &key));
                let (word, path) = key.split_once(' ').unwrap_or(("", key.as_str()));
                let full = format!("{base}/{}", path.trim().trim_start_matches('/'));
                let full = full.trim_end_matches('/');
                let handler = target
                    .items()
                    .into_iter()
                    .rev()
                    .find(Val::is_callable)
                    .unwrap_or(Val::opaque(None));
                let mut wanted: Vec<(String, String)> = Vec::new();
                if word.eq_ignore_ascii_case("REST") {
                    for (method, with_id) in REST {
                        let tail = if *with_id { "/:id" } else { "" };
                        wanted.push(((*method).to_owned(), format!("{full}{tail}")));
                    }
                } else if let Some(method) = verb(word) {
                    wanted.push((method, full.to_owned()));
                } else {
                    for method in ["GET", "POST", "PUT", "PATCH", "DELETE"] {
                        wanted.push((method.to_owned(), full.to_owned()));
                    }
                }
                for (method, path) in wanted {
                    out.extend(self.by_convention(
                        &method,
                        &path,
                        handler.clone(),
                        Vec::new(),
                        place.clone(),
                    ));
                }
            }
        }
        out
    }
}
