//! Settings of a Nest application: the ConfigService of @nestjs/config, what
//! its modules load, and the values that modules provide. A prefix of all
//! routes is mostly one of them.

use std::rc::Rc;

use super::interp::Js;
use crate::ast::Nd;
use crate::langs::script::value::{Class, Sym, SymKind, Val};

const PACKAGE: &str = "@nestjs/config";

/// The one ConfigService of the application.
pub(super) fn service() -> Val {
    Val::ext(PACKAGE, &["%service"])
}

/// Whether a value is the class ConfigService of the library.
pub(super) fn is_service_class(val: &Val) -> bool {
    val.ext_name()
        .is_some_and(|(pkg, name)| pkg == PACKAGE && name == "ConfigService")
}

/// API_PREFIX: the name of a setting of the environment.
fn is_env_name(key: &str) -> bool {
    !key.is_empty()
        && key
            .chars()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
}

fn below(val: &Val, path: &str) -> Option<Val> {
    if let Some(whole) = val.entry(path) {
        return Some(whole);
    }
    path.split('.')
        .try_fold(val.clone(), |at, key| at.entry(key))
}

impl Js {
    /// Something a module loads its settings from.
    fn keep_settings(&self, val: Val) {
        let mut shared = self.shared.borrow_mut();
        let list = shared
            .entry("nest:settings".to_owned())
            .or_insert_with(|| Val::list(Vec::new()));
        if let Val::List(items) = list {
            if items.borrow().len() < 200 {
                items.borrow_mut().push(val);
            }
        }
    }

    /// Calls on the library itself: registerAs and the settings module.
    pub(super) fn nest_config_call(
        &self,
        pkg: &str,
        name: &str,
        args: &[Val],
        at: Option<&Nd>,
    ) -> Option<Val> {
        if pkg != PACKAGE {
            return None;
        }
        match name {
            "registerAs" => {
                let space = args.first()?.as_str()?;
                let made = self.settled_call(args.get(1)?, Vec::new());
                let key = Val::str(format!("CONFIGURATION({space})"));
                self.bind_value(&key, "value", made.clone());
                self.keep_settings(Val::map(vec![(space, made.clone())]));
                Some(Val::map(vec![
                    ("%called".to_owned(), made),
                    ("KEY".to_owned(), key),
                ]))
            }
            "ConfigModule.forRoot" | "ConfigModule.forFeature" | "ConfigModule.forFeatureAsync" => {
                if self.following() {
                    return None;
                }
                let options = args.first()?;
                if options.is_callable() {
                    let made = self.settled_call(options, Vec::new());
                    self.keep_settings(made);
                }
                for load in options.entry("load").map(|l| l.items()).unwrap_or_default() {
                    // Those of registerAs have told their name already.
                    if load.is_callable() {
                        let made = self.settled_call(&load, Vec::new());
                        self.keep_settings(made);
                    }
                }
                let environment = Val::ext("%global", &["process", "env"]);
                if let Some(check @ Val::Func(_)) = options.entry("validate") {
                    let made = self.settled_call(&check, vec![environment.clone()]);
                    self.keep_settings(made);
                }
                let schema = options
                    .entry("validationSchema")
                    .and_then(|s| self.built_schema(&s));
                if let Some((schema, _)) = schema {
                    let made = self.checked(&environment, schema);
                    self.keep_settings(made);
                }
                None
            }
            _ => match name.strip_prefix("%service.")? {
                "get" | "getOrThrow" => self.setting(args, at),
                _ => None,
            },
        }
    }

    /// config.get('app.prefix', 'api')
    pub(super) fn setting(&self, args: &[Val], at: Option<&Nd>) -> Option<Val> {
        let key = args.first()?.as_str()?;
        let all = self
            .shared
            .borrow()
            .get("nest:settings")
            .map(|l| l.items())
            .unwrap_or_default();
        let mut outside = None;
        for one in all.iter().rev() {
            let Some(val) = below(one, &key).filter(|v| !v.is_nothing()) else {
                continue;
            };
            if matches!(val.as_sym().map(|s| &s.kind), Some(SymKind::Env(_))) {
                outside = Some(val);
                continue;
            }
            return Some(val);
        }
        let default = args
            .get(1)
            .filter(|v| !v.is_nothing() && v.entry("infer").is_none());
        let variable = || {
            Val::Sym(Rc::new(Sym {
                kind: SymKind::Env(key.clone()),
                at: at.cloned(),
                ty: None,
            }))
        };
        if let Some(default) = default {
            self.default_taken(&outside.unwrap_or_else(variable), default);
            return Some(default.clone());
        }
        if is_env_name(&key) {
            return Some(self.example_value(&key, at).unwrap_or_else(variable));
        }
        outside
    }

    /// Go through the modules of an application once, so that their settings
    /// and the values they provide are known before one of them is asked for.
    pub(super) fn nest_settings(&self, root: &Val) {
        let key = format!("nest:known:{}", root.address());
        if self
            .shared
            .borrow_mut()
            .insert(key, Val::Bool(true))
            .is_some()
        {
            return;
        }
        let mut queue = vec![root.clone()];
        let mut seen: Vec<usize> = Vec::new();
        while let Some(one) = queue.pop() {
            let (Some(class), given) = self.module_made(&one) else {
                continue;
            };
            let id = Val::Class(Rc::clone(&class)).address();
            if seen.contains(&id) && !matches!(given, Val::Map(_)) || seen.len() > 5_000 {
                continue;
            }
            seen.push(id);
            for meta in self.module_meta(&class, &given) {
                for row in meta
                    .entry("providers")
                    .map(|p| p.items())
                    .unwrap_or_default()
                {
                    self.keep_provider(&row);
                }
                queue.extend(super::routers::flat(&[meta
                    .entry("imports")
                    .unwrap_or(Val::Nothing)]));
            }
        }
    }

    /// { provide: KEY, useValue | useClass | useFactory | useExisting }
    fn keep_provider(&self, row: &Val) {
        let Some(key) = row.entry("provide").filter(|k| !k.is_nothing()) else {
            return;
        };
        for (word, how) in [
            ("useValue", "value"),
            ("useClass", "class"),
            ("useFactory", "function"),
            ("useExisting", "same"),
        ] {
            if let Some(val) = row.entry(word).filter(|v| !v.is_nothing()) {
                let itself = how == "class" && val.address() == key.address();
                if !itself {
                    self.bind_value(&key, how, val);
                }
                return;
            }
        }
    }

    /// app.get(KEY): what the container of the application has for a key.
    pub(super) fn nest_given(&self, key: &Val) -> Option<Val> {
        if is_service_class(key) {
            return Some(service());
        }
        self.given_for(key)
    }

    /// Whether a type names the ConfigService of the library.
    pub(super) fn names_service(&self, ty: &str, class: &Rc<Class>) -> bool {
        let word = ty
            .trim_start_matches(':')
            .split('<')
            .next()
            .unwrap_or("")
            .trim();
        !word.is_empty()
            && self
                .name_in(word, &class.scope)
                .is_some_and(|v| is_service_class(&v))
    }
}
