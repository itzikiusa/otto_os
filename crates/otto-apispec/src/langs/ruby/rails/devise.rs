//! `devise_for :users`: the routes Devise adds for the modules of a model.

use super::super::parse::{ask, dotted, labelled, plain};
use super::super::routes::{labels, text, texts, under};
use super::super::schema::camel;
use super::{Ctx, Rails, To};
use crate::langs::tokens::out::Locals;
use crate::langs::tokens::syn::{walk_all, Arg, E, X};

/// Labels with their values: `omniauth_providers: [..]`.
type Options = Vec<(String, X)>;

/// Modules with the controller each one brings, in the order of the routes.
const MODULES: &[(&str, &str)] = &[
    ("database_authenticatable", "sessions"),
    ("omniauthable", "omniauth_callbacks"),
    ("recoverable", "passwords"),
    ("registerable", "registrations"),
    ("confirmable", "confirmations"),
    ("lockable", "unlocks"),
];

/// What one `devise_for` says.
struct Told<'a> {
    x: &'a X,
    args: &'a [Arg],
    ctx: &'a Ctx,
    /// The path of the model: `/users`.
    at: String,
    /// Other words for `sign_in` and the like.
    names: Vec<(String, String)>,
}

impl Told<'_> {
    fn word<'w>(&'w self, name: &'w str) -> &'w str {
        let own = self
            .names
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, w)| w.as_str());
        own.unwrap_or(if name == "registration" { "" } else { name })
    }
}

/// A label of a hash as text.
fn label(k: &X) -> Option<&str> {
    match &k.e {
        E::Str(name) => Some(name),
        _ => None,
    }
}

impl Rails<'_> {
    pub(super) fn devise(&mut self, x: &X, args: &[Arg], ctx: &Ctx) {
        let r = self.r;
        let said = |name: &str| labelled(args, name).and_then(|x| text(r, x, &ctx.l));
        for name in plain(args)
            .filter(|x| !matches!(x.e, E::Map(_)))
            .flat_map(|x| texts(r, x, &ctx.l))
        {
            let class = said("class_name").unwrap_or_else(|| camel(&r.singular(&name)));
            let class = class.replace("::", ".");
            let Some((modules, given)) = self.modules(class.trim_start_matches('.')) else {
                self.out.look(
                    ctx.l.file,
                    x,
                    "The Devise modules of this model were not found.",
                );
                continue;
            };
            let mut inner = ctx.clone();
            self.options(args, &mut inner);
            let front = said("path_prefix").unwrap_or_else(|| ctx.path.clone());
            let own = said("path").unwrap_or_else(|| name.clone());
            let told = Told {
                x,
                args,
                at: under(&front, &own),
                names: std::mem::take(&mut inner.names),
                ctx: &inner,
            };
            for (module, controller) in MODULES {
                if modules.iter().any(|m| m == module) && self.wanted(&told, controller) {
                    self.part(&told, controller, &given);
                }
            }
        }
    }

    /// The modules a model names in `devise :recoverable, ..`, with the options.
    fn modules(&self, class: &str) -> Option<(Vec<String>, Options)> {
        let r = self.r;
        let found = r.class(class, "")?;
        let mut names = Vec::new();
        let mut options = Vec::new();
        let l = Locals::default();
        let mut bodies: Vec<&[X]> = r.parts(&found.name).map(|c| &c.body[..]).collect();
        // Modules and parents of the program may hold the line.
        let mut near: Vec<String> = found.parent.iter().cloned().collect();
        for x in bodies.iter().flat_map(|b| b.iter()) {
            if let Some((None, "include", args)) = ask(x) {
                near.extend(plain(args).filter_map(|x| x.path()));
            }
        }
        for name in &near {
            if let Some(c) = r.class(name, &found.name).filter(|c| c.name != found.name) {
                bodies.push(&c.body);
            }
        }
        for body in bodies {
            walk_all(body, &mut |x| {
                if let Some((None, "devise", args)) = ask(x) {
                    names.extend(plain(args).flat_map(|x| texts(r, x, &l)));
                    options.extend(labels(args).map(|(k, v)| (k.to_owned(), X::clone(v))));
                }
            });
        }
        (!names.is_empty()).then_some((names, options))
    }

    /// Whether `only` and `skip` leave the routes of a controller.
    fn wanted(&self, told: &Told<'_>, controller: &str) -> bool {
        let r = self.r;
        let one = r.singular(controller);
        let names = |name: &str| {
            let x = labelled(told.args, name)?;
            Some(
                texts(r, x, &told.ctx.l)
                    .iter()
                    .map(|n| r.singular(n))
                    .collect::<Vec<_>>(),
            )
        };
        match (names("only"), names("skip")) {
            (Some(only), _) => only.contains(&one),
            (_, Some(skip)) => !skip.contains(&one) && !skip.iter().any(|s| s == "all"),
            _ => true,
        }
    }

    /// The last `config.name = ..` of the program.
    fn setting(&self, name: &str) -> Option<X> {
        let mut out = None;
        let top: Vec<X> = self.r.p.top.iter().map(|(_, x)| X::clone(x)).collect();
        walk_all(&top, &mut |x| {
            if let E::Assign(to, v) = &x.e {
                let own = dotted(to)
                    .is_some_and(|p| p.rsplit_once('.').is_some_and(|(_, last)| last == name));
                if own {
                    out = Some(X::clone(v));
                }
            }
        });
        out
    }

    /// Methods an option or a setting names.
    fn methods(&self, x: Option<&X>, setting: &str, usual: &[&str]) -> Vec<String> {
        let x = x.cloned().or_else(|| self.setting(setting));
        let named = x
            .map(|x| texts(self.r, &x, &Locals::default()))
            .unwrap_or_default();
        if named.is_empty() {
            return usual.iter().map(|m| (*m).to_owned()).collect();
        }
        named.iter().map(|m| m.to_uppercase()).collect()
    }

    /// Who may sign in from elsewhere: named by the model or by the settings.
    fn providers(&self, given: &[(String, X)]) -> Vec<String> {
        let l = Locals::default();
        if let Some((_, x)) = given.iter().find(|(k, _)| k == "omniauth_providers") {
            return texts(self.r, x, &l);
        }
        let mut out = Vec::new();
        let top: Vec<X> = self.r.p.top.iter().map(|(_, x)| X::clone(x)).collect();
        walk_all(&top, &mut |x| {
            if let Some((Some(_), "omniauth", args)) = ask(x) {
                out.extend(plain(args).next().and_then(|x| text(self.r, x, &l)));
            }
        });
        out
    }

    fn part(&mut self, told: &Told<'_>, controller: &str, given: &[(String, X)]) {
        let r = self.r;
        let own = labelled(told.args, "controllers").and_then(|x| match &x.e {
            E::Map(all) => {
                let (_, v) = all.iter().find(|(k, _)| label(k) == Some(controller))?;
                text(r, v, &told.ctx.l)
            }
            _ => None,
        });
        let module = labelled(told.args, "module").and_then(|x| text(r, x, &told.ctx.l));
        let module = module.unwrap_or_else(|| match told.ctx.module.as_str() {
            "" => "devise".to_owned(),
            around => around.to_owned(),
        });
        // Its place does not depend on the modules around.
        let class = own.unwrap_or_else(|| format!("{module}/{controller}"));
        let class = format!("/{}", class.trim_start_matches('/'));
        let mut add = |methods: &[&str], path: &str, action: &str| {
            let methods = methods.iter().map(|m| (*m).to_owned()).collect();
            self.add(
                told.x,
                methods,
                path,
                To::Action(class.clone(), action.to_owned()),
                told.ctx,
            );
        };
        let below = |name: &str| under(&told.at, told.word(name));
        match controller {
            "sessions" => {
                add(&["GET"], &below("sign_in"), "new");
                add(&["POST"], &below("sign_in"), "create");
                let via = self.methods(
                    labelled(told.args, "sign_out_via"),
                    "sign_out_via",
                    &["DELETE"],
                );
                let to = To::Action(class, "destroy".to_owned());
                self.add(told.x, via, &below("sign_out"), to, told.ctx);
            }
            "passwords" => {
                let at = below("password");
                add(&["GET"], &under(&at, "new"), "new");
                add(&["GET"], &under(&at, "edit"), "edit");
                add(&["PATCH", "PUT"], &at, "update");
                add(&["POST"], &at, "create");
            }
            "registrations" => {
                let at = below("registration");
                add(&["GET"], &under(&at, told.word("cancel")), "cancel");
                add(&["GET"], &under(&at, told.word("sign_up")), "new");
                add(&["GET"], &under(&at, told.word("edit")), "edit");
                add(&["PATCH", "PUT"], &at, "update");
                add(&["DELETE"], &at, "destroy");
                add(&["POST"], &at, "create");
            }
            "confirmations" | "unlocks" => {
                if controller == "unlocks" {
                    let own = given
                        .iter()
                        .find(|(k, _)| k == "unlock_strategy")
                        .map(|(_, x)| X::clone(x));
                    let how = own.or_else(|| self.setting("unlock_strategy"));
                    let how = how.and_then(|x| text(r, &x, &Locals::default()));
                    // Only a link in a message needs routes.
                    if how.is_some_and(|how| how != "email" && how != "both") {
                        return;
                    }
                }
                let at = below(if controller == "unlocks" {
                    "unlock"
                } else {
                    "confirmation"
                });
                let mut add = |method: &str, path: &str, action: &str| {
                    let to = To::Action(class.clone(), action.to_owned());
                    self.add(told.x, vec![method.to_owned()], path, to, told.ctx);
                };
                add("GET", &under(&at, "new"), "new");
                add("GET", &at, "show");
                add("POST", &at, "create");
            }
            _ => self.elsewhere(told, &class, given),
        }
    }

    /// Signing in with an account of another service.
    fn elsewhere(&mut self, told: &Told<'_>, class: &str, given: &[(String, X)]) {
        let all = self.providers(given);
        if all.is_empty() {
            self.out.look(
                told.ctx.l.file,
                told.x,
                "The services people can sign in with were not found.",
            );
        }
        let front = self
            .setting("omniauth_path_prefix")
            .and_then(|x| text(self.r, &x, &Locals::default()));
        let front = front.unwrap_or_else(|| under(&told.at, "auth"));
        let via = self.methods(None, "allowed_request_methods", &["POST"]);
        for one in all {
            let at = under(&front, &one);
            let to = To::Action(class.to_owned(), "passthru".to_owned());
            self.add(told.x, via.clone(), &at, to, told.ctx);
            let to = To::Action(class.to_owned(), one);
            let both = vec!["GET".to_owned(), "POST".to_owned()];
            self.add(told.x, both, &under(&at, "callback"), to, told.ctx);
        }
    }
}
